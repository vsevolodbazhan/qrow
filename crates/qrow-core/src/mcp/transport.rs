//! The stdio process only copies bytes. The running application owns the
//! socket, request queue and every database capability.
use super::{Wake, clients::ClientInfo, protocol};
use crate::{storage, sync::LockExt};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::Shutdown,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};
use uuid::Uuid;

const MAX_MESSAGE: u64 = 256 * 1024;
const MAX_CLIENTS: usize = 8;

/// The tool error while Qrow does not serve MCP requests.
const NOT_READY: &str = "Qrow MCP is off. Open Qrow and turn on Enable MCP in Settings → MCP, then call the tool again.";
/// The tool error for a call that was in progress when Qrow stopped MCP.
const STOPPED: &str =
    "Qrow stopped MCP before it replied. Turn on MCP in Qrow, then call the tool again.";

/// What the stdio process knows about its link to the window.
struct Link {
    /// The socket to the window and the number of the connection.
    upstream: Option<(u64, UnixStream)>,
    connections: u64,
    /// The forwarded requests without a reply, by ID: the reply to send if
    /// the window stops first, and the number of requests with the ID.
    pending: HashMap<String, (Value, usize)>,
    /// The client's `initialize` request, replayed under a new ID.
    initialize: Option<Value>,
    initialized: bool,
    replay_id: Value,
}

impl Link {
    /// Records a reply from the window. Returns whether the client waits for it.
    fn settle(&mut self, id: &Value) -> bool {
        let key = id.to_string();
        let Some((_, count)) = self.pending.get_mut(&key) else {
            return false;
        };
        *count -= 1;
        if *count == 0 {
            self.pending.remove(&key);
        }
        true
    }

    /// Forgets connection `number` if it is the current one. Returns the
    /// replies for the requests that it did not answer.
    fn stop(&mut self, number: u64) -> Vec<Value> {
        if !self.upstream.as_ref().is_some_and(|(n, _)| *n == number) {
            return Vec::new();
        }
        self.upstream = None;
        self.pending
            .drain()
            .flat_map(|(_, (reply, count))| std::iter::repeat_n(reply, count))
            .collect()
    }
}

type Output = Arc<Mutex<Box<dyn Write + Send>>>;

fn write_line(output: &Output, line: &[u8]) {
    let mut output = output.lock_unpoisoned();
    let _ = output.write_all(line);
    if !line.ends_with(b"\n") {
        let _ = output.write_all(b"\n");
    }
    let _ = output.flush();
}

fn write_value(output: &Output, value: &Value) {
    write_line(output, value.to_string().as_bytes());
}

/// The stdio entry point. It keeps the client connected while the window
/// does not serve MCP, answers from the same protocol state, and connects
/// at the next message after the window starts MCP.
pub fn bridge(endpoint: Option<std::ffi::OsString>) -> anyhow::Result<()> {
    run_bridge(io::stdin().lock(), Box::new(io::stdout()), move || {
        super::bridge_endpoint(endpoint.clone())
    })?;
    Ok(())
}

fn run_bridge(
    mut input: impl BufRead,
    output: Box<dyn Write + Send>,
    endpoint: impl Fn() -> PathBuf,
) -> io::Result<()> {
    let output: Output = Arc::new(Mutex::new(output));
    let link = Arc::new(Mutex::new(Link {
        upstream: None,
        connections: 0,
        pending: HashMap::new(),
        initialize: None,
        initialized: false,
        replay_id: json!(format!("qrow-bridge-{}", Uuid::new_v4())),
    }));
    // The local session follows the same messages as the window's session,
    // so it can answer for the window while MCP is off.
    let (local_out, local_replies) = mpsc::sync_channel(64);
    let local = Client::new(Uuid::nil(), local_out);
    let mut session = protocol::Session::default();
    let mut reader = None;
    let mut line = Vec::new();
    'messages: loop {
        line.clear();
        if input
            .by_ref()
            .take(MAX_MESSAGE + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        if line.len() as u64 > MAX_MESSAGE {
            if !line.ends_with(b"\n") {
                input.skip_until(b'\n')?;
            }
            write_value(
                &output,
                &protocol::error(Value::Null, -32600, "Request too large"),
            );
            continue;
        }
        if !line.ends_with(b"\n") {
            line.push(b'\n');
        }
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            write_value(
                &output,
                &protocol::error(Value::Null, -32700, "Parse error"),
            );
            continue;
        };
        let id = message.get("id").cloned();
        let was_new = matches!(session, protocol::Session::New);
        let forwarded = session.receive(&local, message.clone());
        let replies: Vec<Value> = local_replies.try_iter().collect();
        // Record the handshake after this message, so that a new connection
        // does not replay the message that it is about to forward.
        let initialize =
            (was_new && matches!(session, protocol::Session::Initializing)).then_some(message);
        let initialized = forwarded
            .as_ref()
            .is_some_and(|m| m["method"] == "notifications/initialized");
        let remember = || {
            let mut link = link.lock_unpoisoned();
            if initialize.is_some() {
                link.initialize.clone_from(&initialize);
            }
            link.initialized |= initialized;
        };
        let call = forwarded
            .and_then(|m| m.get("id").cloned())
            .filter(|_| id.is_some());
        // The reply that the window would send, or the error if it stops.
        let fallback = match &call {
            Some(id) => Some(protocol::reply(id.clone(), Err(STOPPED.into()))),
            None => id
                .filter(|id| !id.is_null())
                .and_then(|id| replies.iter().find(|r| r["id"] == id).cloned()),
        };
        let key = fallback.as_ref().map(|reply| reply["id"].to_string());
        // A second attempt reaches a window that restarted MCP.
        for _ in 0..2 {
            let Some((number, socket)) = connect(&link, &endpoint, &output, &mut reader) else {
                break;
            };
            if let (Some(key), Some(fallback)) = (&key, &fallback) {
                let mut link = link.lock_unpoisoned();
                link.pending
                    .entry(key.clone())
                    .or_insert_with(|| (fallback.clone(), 0))
                    .1 += 1;
            }
            if (&socket).write_all(&line).is_ok() {
                remember();
                continue 'messages;
            }
            let (answered, lost) = {
                let mut link = link.lock_unpoisoned();
                // The reader answers the pending requests if the window
                // closed the connection first.
                let answered = fallback
                    .as_ref()
                    .is_some_and(|reply| !link.settle(&reply["id"]));
                (answered, link.stop(number))
            };
            let _ = socket.shutdown(Shutdown::Both);
            for reply in lost {
                write_value(&output, &reply);
            }
            if answered {
                remember();
                continue 'messages;
            }
        }
        remember();
        for reply in replies {
            write_value(&output, &reply);
        }
        if let Some(id) = call {
            write_value(&output, &protocol::reply(id, Err(NOT_READY.into())));
        }
    }
    let upstream = link
        .lock_unpoisoned()
        .upstream
        .as_ref()
        .map(|(_, s)| s.try_clone());
    if let Some(Ok(socket)) = upstream {
        let _ = socket.shutdown(Shutdown::Write);
        if let Some(reader) = reader.take() {
            let _ = reader.join();
        }
    }
    Ok(())
}

/// The socket to the window and its number, connecting if the window serves
/// MCP now. A new connection first replays the client's handshake.
fn connect(
    link: &Arc<Mutex<Link>>,
    endpoint: &impl Fn() -> PathBuf,
    output: &Output,
    reader: &mut Option<thread::JoinHandle<()>>,
) -> Option<(u64, UnixStream)> {
    let mut state = link.lock_unpoisoned();
    if let Some((number, socket)) = &state.upstream {
        return Some((*number, socket.try_clone().ok()?));
    }
    let socket = fs::read(endpoint())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<PathBuf>(&bytes).ok())
        .and_then(|path| UnixStream::connect(path).ok())?;
    let mut replay = Vec::new();
    if let Some(initialize) = &state.initialize {
        let mut initialize = initialize.clone();
        initialize["id"] = state.replay_id.clone();
        replay.push(initialize);
        if state.initialized {
            replay.push(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        }
    }
    for message in replay {
        writeln!(&socket, "{message}").ok()?;
    }
    let upstream = socket.try_clone().ok()?;
    state.connections += 1;
    let number = state.connections;
    state.upstream = Some((number, socket.try_clone().ok()?));
    drop(state);
    let (link, output) = (link.clone(), output.clone());
    *reader = Some(thread::spawn(move || {
        read_window(number, upstream, &link, &output)
    }));
    Some((number, socket))
}

/// Copies the window's messages to the client until the window stops MCP.
/// Drops the reply to the replayed `initialize` and replies that the bridge
/// already answered.
fn read_window(number: u64, socket: UnixStream, link: &Mutex<Link>, output: &Output) {
    let mut reader = BufReader::new(socket);
    let mut line = Vec::new();
    while matches!(reader.read_until(b'\n', &mut line), Ok(1..)) {
        let reply_id = serde_json::from_slice::<Value>(&line)
            .ok()
            .filter(|message| message.get("method").is_none())
            .and_then(|message| message.get("id").cloned())
            .filter(|id| !id.is_null());
        if reply_id.is_none_or(|id| link.lock_unpoisoned().settle(&id)) {
            write_line(output, &line);
        }
        line.clear();
    }
    let lost = link.lock_unpoisoned().stop(number);
    for reply in lost {
        write_value(output, &reply);
    }
}

#[derive(Clone)]
pub(super) struct Client {
    pub id: Uuid,
    connected: Arc<AtomicBool>,
    out: mpsc::SyncSender<Value>,
    info: Arc<OnceLock<ClientInfo>>,
}

impl Client {
    pub(super) fn new(id: Uuid, out: mpsc::SyncSender<Value>) -> Self {
        Self {
            id,
            connected: Arc::new(AtomicBool::new(true)),
            out,
            info: Arc::default(),
        }
    }

    /// What the client reported in `initialize`, if it sent a name.
    pub fn info(&self) -> Option<&ClientInfo> {
        self.info.get()
    }

    pub(super) fn set_info(&self, info: ClientInfo) {
        let _ = self.info.set(info);
    }

    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    pub fn send(&self, value: Value) {
        if self.out.try_send(value).is_err() {
            self.connected.store(false, Ordering::Release);
        }
    }
}

pub(super) struct Server {
    pub inbox: mpsc::Receiver<(Client, Value)>,
    sockets: Arc<Mutex<HashMap<Uuid, UnixStream>>>,
    endpoint: PathBuf,
    dir: tempfile::TempDir,
    stop: Arc<AtomicBool>,
}

impl Server {
    pub fn start(endpoint: PathBuf, wake: Wake) -> anyhow::Result<Self> {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        // Workspace paths frequently exceed the Unix socket path limit.
        let dir = builder.prefix("qrow-").tempdir()?;
        let path = dir.path().join("mcp");
        let listener = UnixListener::bind(&path)?;

        let (tx, inbox) = mpsc::sync_channel(32);
        let sockets = Arc::new(Mutex::new(HashMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let clients = sockets.clone();
        let stopped = stop.clone();
        thread::Builder::new()
            .name("qrow-mcp".into())
            .spawn(move || {
                while !stopped.load(Ordering::Acquire) {
                    let Ok((socket, _)) = listener.accept() else {
                        thread::park_timeout(Duration::from_millis(100));
                        continue;
                    };
                    let mut live = clients.lock_unpoisoned();
                    if live.len() >= MAX_CLIENTS || stopped.load(Ordering::Acquire) {
                        continue;
                    }
                    let Ok(control) = socket.try_clone() else {
                        continue;
                    };
                    let id = Uuid::new_v4();
                    live.insert(id, control);
                    let clients = clients.clone();
                    let tx = tx.clone();
                    let wake = wake.clone();
                    thread::spawn(move || {
                        let _ = serve(id, socket, tx, &wake);
                        clients.lock_unpoisoned().remove(&id);
                        wake();
                    });
                }
            })?;
        let server = Self {
            inbox,
            sockets,
            endpoint,
            dir,
            stop,
        };
        if let Some(parent) = server.endpoint.parent() {
            fs::create_dir_all(parent)?;
        }
        storage::write_atomically(&server.endpoint, &serde_json::to_vec(&path)?)?;
        Ok(server)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wake a blocked accept without polling while the server is idle.
        let _ = UnixStream::connect(self.dir.path().join("mcp"));
        for socket in self.sockets.lock_unpoisoned().values() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        // Another Qrow process can own the endpoint now. Leave its file.
        let own = fs::read(&self.endpoint)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<PathBuf>(&bytes).ok())
            .is_some_and(|socket| socket == self.dir.path().join("mcp"));
        if own {
            let _ = fs::remove_file(&self.endpoint);
        }
    }
}

fn serve(
    id: Uuid,
    socket: UnixStream,
    tx: mpsc::SyncSender<(Client, Value)>,
    wake: &Wake,
) -> io::Result<()> {
    let mut writer = socket.try_clone()?;
    writer.set_write_timeout(Some(Duration::from_secs(5)))?;
    let (out, replies) = mpsc::sync_channel::<Value>(64);
    let client = Client::new(id, out);
    let alive = client.connected.clone();
    thread::spawn(move || {
        while let Ok(message) = replies.recv() {
            let mut line = message.to_string();
            line.push('\n');
            if !alive.load(Ordering::Acquire) || writer.write_all(line.as_bytes()).is_err() {
                break;
            }
        }
        let _ = writer.shutdown(Shutdown::Both);
    });
    let mut reader = BufReader::new(socket);
    let mut line = Vec::new();
    let mut protocol = protocol::Session::default();
    while client.connected() {
        line.clear();
        if !matches!(reader.by_ref().take(MAX_MESSAGE + 1).read_until(b'\n', &mut line), Ok(1..) if line.ends_with(b"\n") && line.len() as u64 <= MAX_MESSAGE)
        {
            break;
        }
        let request = match serde_json::from_slice(&line) {
            Ok(value) => value,
            Err(_) => {
                client.send(protocol::error(Value::Null, -32700, "Parse error"));
                continue;
            }
        };
        if let Some(request) = protocol.receive(&client, request) {
            // Only this socket's reader waits on a full inbox. Dropping the
            // server releases blocked readers, including cancellation requests.
            if tx.send((client.clone(), request)).is_err() {
                break;
            }
            wake();
        }
    }
    client.connected.store(false, Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{NOT_READY, STOPPED, Server, protocol, run_bridge};
    use serde_json::{Value, json};
    use std::{
        io::{BufRead, BufReader, Write},
        sync::{Arc, mpsc},
        time::Duration,
    };

    /// A client process on one side of the bridge and the window's server on
    /// the other.
    struct Harness {
        input: std::io::PipeWriter,
        replies: mpsc::Receiver<Value>,
        endpoint: std::path::PathBuf,
        _dir: tempfile::TempDir,
    }

    impl Harness {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let endpoint = dir.path().join("mcp.json");
            let (stdin, input) = std::io::pipe().unwrap();
            let (stdout, output) = std::io::pipe().unwrap();
            let path = endpoint.clone();
            std::thread::spawn(move || {
                run_bridge(BufReader::new(stdin), Box::new(output), move || {
                    path.clone()
                })
            });
            let (tx, replies) = mpsc::channel();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let _ = tx.send(serde_json::from_str(&line.unwrap()).unwrap());
                }
            });
            Self {
                input,
                replies,
                endpoint,
                _dir: dir,
            }
        }

        fn send(&mut self, value: Value) {
            writeln!(self.input, "{value}").unwrap();
        }

        fn receive(&self) -> Value {
            self.replies.recv_timeout(Duration::from_secs(5)).unwrap()
        }

        fn call(&mut self, id: u64) -> Value {
            self.send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"list_connections","arguments":{}}}));
            let reply = self.receive();
            assert_eq!(reply["id"], id, "{reply}");
            reply
        }

        fn start(&self) -> Server {
            Server::start(self.endpoint.clone(), Arc::new(|| {})).unwrap()
        }
    }

    fn tool_error(reply: &Value) -> Option<&str> {
        (reply["result"]["isError"] == true)
            .then(|| reply["result"]["content"][0]["text"].as_str())
            .flatten()
    }

    fn next(server: &Server) -> (super::Client, Value) {
        server.inbox.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    #[test]
    fn bridge_answers_until_mcp_starts_and_reconnects_after_it_stops() {
        let mut bridge = Harness::new();
        bridge.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}));
        let init = bridge.receive();
        assert_eq!(init["result"]["serverInfo"]["name"], "qrow");
        bridge.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        bridge.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
        let tools = bridge.receive();
        assert!(
            tools["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "run_query")
        );
        assert_eq!(tool_error(&bridge.call(3)), Some(NOT_READY));

        // The window learns of the client from the replayed handshake and
        // never sees its reply to the replayed `initialize`.
        let server = bridge.start();
        bridge.send(json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_connections","arguments":{}}}));
        let (client, ready) = next(&server);
        assert_eq!(ready["method"], "notifications/initialized");
        assert_eq!(client.info().unwrap().name, "test");
        let (client, call) = next(&server);
        assert_eq!(call["id"], 4);
        client.send(protocol::reply(json!(4), Ok(json!({"connections":[]}))));
        let reply = bridge.receive();
        assert_eq!(reply["id"], 4, "{reply}");
        assert_eq!(tool_error(&reply), None);

        drop(server);
        assert_eq!(tool_error(&bridge.call(5)), Some(NOT_READY));
        let server = bridge.start();
        bridge.send(json!({"jsonrpc":"2.0","id":6,"method":"ping"}));
        assert_eq!(next(&server).1["method"], "notifications/initialized");
        assert_eq!(
            bridge.receive(),
            json!({"jsonrpc":"2.0","id":6,"result":{}})
        );
    }

    #[test]
    fn bridge_answers_calls_in_progress_when_mcp_stops() {
        let mut bridge = Harness::new();
        let server = bridge.start();
        bridge.send(json!({"jsonrpc":"2.0","id":"init","method":"initialize","params":{"protocolVersion":"2025-06-18"}}));
        let init = bridge.receive();
        assert_eq!(init["id"], "init");
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18", "{init}");
        bridge.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        next(&server);
        bridge.send(json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"run_query","arguments":{}}}));
        let (_client, call) = next(&server);
        assert_eq!(call["id"], 7);
        drop(server);
        let reply = bridge.receive();
        assert_eq!(reply["id"], 7, "{reply}");
        assert_eq!(tool_error(&reply), Some(STOPPED));
    }

    #[test]
    fn bridge_forwards_every_reply_to_a_repeated_request_id() {
        let mut bridge = Harness::new();
        let server = bridge.start();
        bridge.send(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}));
        assert_eq!(bridge.receive()["result"]["protocolVersion"], "2025-06-18");
        bridge.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        next(&server);
        let call = json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"list_connections","arguments":{}}});
        bridge.send(call.clone());
        bridge.send(call);
        let (client, _) = next(&server);
        next(&server);
        client.send(protocol::error(json!(9), -32600, "Duplicate request ID"));
        client.send(protocol::reply(json!(9), Ok(json!({"connections":[]}))));
        assert_eq!(bridge.receive()["error"]["message"], "Duplicate request ID");
        assert_eq!(tool_error(&bridge.receive()), None);
    }

    #[test]
    fn bridge_rejects_bad_lines_without_closing() {
        let mut bridge = Harness::new();
        writeln!(bridge.input, "not json").unwrap();
        assert_eq!(bridge.receive()["error"]["code"], -32700);
        writeln!(
            bridge.input,
            "{}",
            "x".repeat(super::MAX_MESSAGE as usize + 10)
        )
        .unwrap();
        assert_eq!(bridge.receive()["error"]["message"], "Request too large");
        bridge.send(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}));
        assert_eq!(bridge.receive()["error"]["message"], "Initialize first");
    }

    #[test]
    fn stopping_keeps_an_endpoint_that_another_server_took() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("mcp.json");
        let wake: super::Wake = Arc::new(|| {});
        let first = Server::start(endpoint.clone(), wake.clone()).unwrap();
        let second = Server::start(endpoint.clone(), wake).unwrap();
        drop(first);
        assert!(endpoint.is_file());
        drop(second);
        assert!(!endpoint.exists());
    }
}
