//! The stdio process only copies bytes. The live window owns the socket,
//! request queue and every database capability.
use super::*;
use crate::sync::LockExt;
use clients::ClientInfo;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::Shutdown,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

const MAX_MESSAGE: u64 = 256 * 1024;
const MAX_CLIENTS: usize = 8;

// Keep each direction live while the other end waits for a reply. Linux
// io::copy can buffer socket-to-pipe data until more input or EOF.
fn forward(mut reader: impl Read, mut writer: impl Write) -> io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                writer.write_all(&buffer[..n])?;
                writer.flush()?;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

pub fn bridge(endpoint: &Path) -> anyhow::Result<()> {
    let socket: PathBuf = serde_json::from_slice(&fs::read(endpoint)?)?;
    let mut output = UnixStream::connect(socket)?;
    let mut input = output.try_clone()?;
    thread::spawn(move || {
        let _ = forward(io::stdin().lock(), &mut input);
        let _ = input.shutdown(Shutdown::Write);
    });
    forward(&mut output, io::stdout().lock())?;
    Ok(())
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
    pub fn start(endpoint: PathBuf, wake: async_channel::Sender<()>) -> anyhow::Result<Self> {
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
                        let _ = wake.try_send(());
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
    wake: &async_channel::Sender<()>,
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
            let _ = wake.try_send(());
        }
    }
    client.connected.store(false, Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Server;

    #[test]
    fn stopping_keeps_an_endpoint_that_another_server_took() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("mcp.json");
        let (wake, _) = async_channel::bounded(1);
        let first = Server::start(endpoint.clone(), wake.clone()).unwrap();
        let second = Server::start(endpoint.clone(), wake).unwrap();
        drop(first);
        assert!(endpoint.is_file());
        drop(second);
        assert!(!endpoint.exists());
    }
}
