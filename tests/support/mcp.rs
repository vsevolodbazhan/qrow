//! Exercise the application executable's stdio entry point and the real window.
use super::TestApp;
use gpui_kit::TestAppContext;
use qrow::ui::OpenSettings;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};
use uuid::Uuid;

/// Checks the copied setup prompt. The window runs inside the test binary,
/// so only the shape of the command is known. Test windows use a custom data
/// directory, so the arguments name its endpoint file.
pub fn assert_prompt(app: &TestApp, prompt: &str) {
    let (command, args) = prompt
        .strip_prefix("Add this MCP server:\n\nname: qrow\ncommand: ")
        .and_then(|rest| rest.strip_suffix('\n'))
        .and_then(|rest| rest.split_once("\nargs: "))
        .unwrap_or_else(|| panic!("{prompt}"));
    let command: String = serde_json::from_str(command).unwrap();
    assert!(std::path::Path::new(&command).is_absolute(), "{prompt}");
    let args: Value = serde_json::from_str(args).unwrap();
    assert_eq!(args, json!(["mcp", app.data_dir().join("mcp.json")]));
}

/// Turns on MCP and the connection `id` in Settings, and checks the prompt.
pub fn enable_access(app: &TestApp, cx: &mut TestAppContext, id: Uuid) {
    app.dispatch(cx, OpenSettings);
    app.wait_for(cx, "settings-content");
    app.settings_page(cx, "MCP");
    app.click(cx, "enable-mcp");
    app.click(cx, format!("mcp-{id}"));
    app.click(cx, "mcp-copy-prompt");
    assert_prompt(app, &cx.read_from_clipboard().unwrap().text().unwrap());
    app.press(cx, "escape");
    app.wait_gone(cx, "settings-content");
}

pub struct Client {
    child: Child,
    replies: mpsc::Receiver<Value>,
    next: u64,
}

impl Client {
    pub fn enable(app: &TestApp, cx: &mut TestAppContext, id: Uuid) -> Self {
        enable_access(app, cx, id);
        Self::connect(app, cx)
    }

    /// Starts `qrow mcp` without an endpoint argument, as the copied prompt
    /// does, in the app's data directory.
    pub fn connect(app: &TestApp, cx: &mut TestAppContext) -> Self {
        Self::connect_with(app, cx, &[])
    }

    pub fn connect_with(app: &TestApp, cx: &mut TestAppContext, args: &[&str]) -> Self {
        Self::spawn(app, cx, args, json!({"name":"test","version":"1"}))
    }

    /// Connects as a client that reports `client_info` in `initialize`.
    pub fn connect_as(app: &TestApp, cx: &mut TestAppContext, client_info: Value) -> Self {
        Self::spawn(app, cx, &[], client_info)
    }

    fn spawn(app: &TestApp, cx: &mut TestAppContext, args: &[&str], client_info: Value) -> Self {
        // A prepared nextest archive can run on a different machine.
        let executable = std::env::var_os("NEXTEST_BIN_EXE_qrow")
            .or_else(|| option_env!("CARGO_BIN_EXE_qrow").map(Into::into))
            .expect("MCP tests require the qrow executable");
        let mut child = Command::new(executable)
            .arg("mcp")
            .args(args)
            .env("QROW_DATA_DIR", app.data_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx
                    .send(serde_json::from_str(&line.unwrap()).unwrap())
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut client = Self {
            child,
            replies,
            next: 0,
        };
        let init = client.request(
            app,
            cx,
            "initialize",
            json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":client_info}),
        );
        assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
        assert!(
            init["result"]["instructions"]
                .as_str()
                .is_some_and(|text| text.contains("list_connections") && text.contains("run_query"))
        );
        let server_info = &init["result"]["serverInfo"];
        assert_eq!(server_info["name"], "qrow");
        assert_eq!(server_info["title"], "Qrow");
        assert_eq!(server_info["websiteUrl"], "https://qrow.dev");
        let icons = server_info["icons"].as_array().unwrap();
        assert_eq!(icons[0]["sizes"], json!(["64x64"]));
        assert_eq!(icons[1]["sizes"], json!(["256x256"]));
        for icon in icons {
            assert_eq!(icon["mimeType"], "image/png");
            assert!(
                icon["src"]
                    .as_str()
                    .is_some_and(|src| src.starts_with("data:image/png;base64,"))
            );
        }
        // Some clients drop a first inline icon larger than 24 KiB.
        assert!(icons[0]["src"].as_str().unwrap().len() <= 32 * 1024);
        client.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        client
    }

    pub fn send(&mut self, value: Value) {
        writeln!(self.child.stdin.as_mut().unwrap(), "{value}").unwrap();
    }

    pub fn request(
        &mut self,
        app: &TestApp,
        cx: &mut TestAppContext,
        method: &str,
        params: Value,
    ) -> Value {
        self.next += 1;
        self.send(json!({"jsonrpc":"2.0","method":method,"id":self.next,"params":params}));
        let value = self.receive(app, cx);
        assert_eq!(value["id"], self.next, "{value}");
        value
    }

    pub fn receive(&self, app: &TestApp, cx: &mut TestAppContext) -> Value {
        let mut reply = None;
        app.wait_until(cx, "MCP reply", Duration::from_secs(60), |_, _| match self
            .replies
            .try_recv()
        {
            Ok(value) => {
                reply = Some(value);
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(_) => panic!("MCP bridge closed"),
        });
        reply.unwrap()
    }

    pub fn tool(
        &mut self,
        app: &TestApp,
        cx: &mut TestAppContext,
        name: &str,
        args: Value,
    ) -> Result<Value, String> {
        let response = self.request(app, cx, "tools/call", json!({"name":name,"arguments":args}));
        let result = &response["result"];
        let text = result["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{response}"));
        if result["isError"] == true {
            Err(text.into())
        } else {
            Ok(serde_json::from_str(text).unwrap())
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
