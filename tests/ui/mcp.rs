use crate::support::{
    MemoryCredentials, TestApp,
    mcp::Client,
    trino_protocol::{Reply, Server, done},
};
use gpui_kit::TestAppContext;
use qrow::{
    model::{Profile, Workspace},
    storage::Credentials,
    ui::OpenSettings,
};
use serde_json::json;

#[gpui_kit::test]
fn mcp_exposes_only_granted_connections_and_revokes_pages(cx: &mut TestAppContext) {
    let server = Server::new(
        false,
        vec![
            done(),
            Reply::page(json!({
                "id":"q1","columns":[{"name":"n","type":"integer"}],
                "data":(0..101).map(|n|[n]).collect::<Vec<_>>(),"stats":{"state":"FINISHED"}
            })),
        ],
    );
    let mut profile = server.profile.clone();
    profile.assistant_notes = "Test warehouse".into();
    let hidden = Profile {
        name: "Hidden".into(),
        ..Profile::default()
    };
    let hidden_id = hidden.id;
    let id = profile.id;
    let credentials = MemoryCredentials::default();
    credentials.set_password(id, "").unwrap();
    let app = TestApp::launch_with(
        cx,
        Workspace {
            profiles: vec![profile, hidden],
            ..Workspace::default()
        },
        credentials,
    );
    assert!(!app.data_dir().join("mcp.json").exists());
    let mut client = Client::enable(&app, cx, id);
    let tools = client.request(&app, cx, "tools/list", json!({}));
    let tools = tools["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 9);
    assert!(
        tools
            .iter()
            .all(|t| t["inputSchema"]["additionalProperties"] == false
                && !t.to_string().contains("tab-edit"))
    );
    let listed = client
        .tool(&app, cx, "list_connections", json!({}))
        .unwrap();
    assert_eq!(
        listed["connections"],
        json!([{"connection_id":id,"name":"Protocol test","dialect":"trino","notes":"Test warehouse","dbt":false,"read_only":true}])
    );
    for name in ["catalog_list_schemas", "dbt_search", "run_query"] {
        let error = client
            .tool(
                &app,
                cx,
                name,
                json!({"connection_id":hidden_id,"sql":"SELECT 1"}),
            )
            .unwrap_err();
        assert_eq!(error, "Connection not available.");
    }
    assert!(
        client
            .tool(
                &app,
                cx,
                "run_query",
                json!({"connection_id":id,"sql":"DELETE FROM t"})
            )
            .is_err()
    );
    assert_eq!(app.credentials.reads(), 0);
    assert!(server.requests().is_empty());
    let first = client
        .tool(
            &app,
            cx,
            "run_query",
            json!({"connection_id":id,"sql":"SELECT n FROM t"}),
        )
        .unwrap();
    assert_eq!(first["next_offset"], 100);
    let args = json!({"connection_id":id,"result_id":first["result_id"],"offset":100});
    let mut other = Client::connect(&app, cx);
    assert!(other.tool(&app, cx, "read_results", args.clone()).is_err());
    let last = client.tool(&app, cx, "read_results", args.clone()).unwrap();
    assert_eq!(last["rows"], json!([["100"]]));
    assert!(last["next_offset"].is_null());
    assert_eq!(server.requests().len(), 2);
    app.dispatch(cx, OpenSettings);
    app.wait_for(cx, "settings-content");
    app.settings_page(cx, "MCP");
    app.click(cx, format!("mcp-{id}"));
    assert_eq!(
        client
            .tool(&app, cx, "list_connections", json!({}))
            .unwrap()["connections"],
        json!([])
    );
    app.click(cx, format!("mcp-{id}"));
    assert!(client.tool(&app, cx, "read_results", args).is_err());
    app.click(cx, "enable-mcp");
    assert!(!app.data_dir().join("mcp.json").exists());
}

#[gpui_kit::test]
fn switching_workspaces_stops_mcp(cx: &mut TestAppContext) {
    let app = TestApp::launch_store(
        cx,
        tempfile::tempdir().unwrap(),
        MemoryCredentials::default(),
    );
    app.dispatch(cx, OpenSettings);
    app.wait_for(cx, "settings-content");
    app.settings_page(cx, "MCP");
    app.click(cx, "enable-mcp");
    app.click(cx, "mcp-claude");
    let config: serde_json::Value =
        serde_json::from_str(&cx.read_from_clipboard().unwrap().text().unwrap()).unwrap();
    let endpoint = std::path::Path::new(config["mcpServers"]["qrow"]["args"][1].as_str().unwrap());
    assert!(endpoint.exists());
    app.press(cx, "escape");
    app.dispatch(cx, qrow::ui::NewWorkspace);
    app.wait_for(cx, "workspace-name-input");
    app.fill(cx, "workspace-name-input", "Private");
    app.click(cx, "submit-workspace-name");
    app.wait_until(
        cx,
        "MCP shutdown",
        std::time::Duration::from_secs(5),
        |_, _| !endpoint.exists(),
    );
}

#[gpui_kit::test]
fn cancellation_stops_a_stalled_mcp_session(cx: &mut TestAppContext) {
    use std::{io::Read, net::TcpListener, time::Duration};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let profile = Profile {
        name: "Stalled Trino".into(),
        database_type: qrow::model::DatabaseType::Trino,
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
        tls: false,
        username: "synthetic".into(),
        ..Profile::default()
    };
    let id = profile.id;
    let credentials = MemoryCredentials::default();
    credentials.set_password(id, "").unwrap();
    let app = TestApp::launch_with(
        cx,
        Workspace {
            profiles: vec![profile],
            ..Workspace::default()
        },
        credentials,
    );
    let mut client = Client::enable(&app, cx, id);
    client.send(json!({"jsonrpc":"2.0","method":"tools/call","id":"pending","params":{"name":"run_query","arguments":{"connection_id":id,"sql":"SELECT 1"}}}));
    let mut stream = None;
    app.wait_until(cx, "Trino connection", Duration::from_secs(5), |_, _| {
        stream = listener.accept().ok().map(|pair| pair.0);
        stream.is_some()
    });
    app.dispatch(cx, qrow::ui::Quit);
    app.wait_for(cx, "keep-working");
    app.click(cx, "keep-working");
    let mut stream = stream.unwrap();
    stream.set_nonblocking(true).unwrap();
    client.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"pending"}}));
    app.wait_until(cx, "cancelled transport", Duration::from_secs(5), |_, _| {
        matches!(stream.read(&mut [0; 2048]), Ok(0))
    });
    assert!(app.activity(cx, id).contains("MCP: Query cancelled."));
}
