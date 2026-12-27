use crate::support::{
    MemoryCredentials, TestApp,
    mcp::{Client, enable_access},
    trino_protocol::{Reply, Server, done},
};
use gpui_kit::TestAppContext;
use qrow::{
    model::{Profile, Workspace},
    storage::Credentials,
    ui::OpenSettings,
};
use serde_json::{Value, json};

/// Vertex AI rejects a tool when a parameter schema has no single type.
fn assert_schema_types(schema: &Value, path: &str) {
    assert!(schema["type"].is_string(), "{path} has no type: {schema}");
    if let Some(properties) = schema["properties"].as_object() {
        for (name, property) in properties {
            assert_schema_types(property, &format!("{path}.{name}"));
        }
    }
    if let Some(items) = schema.get("items") {
        assert_schema_types(items, &format!("{path}[]"));
    }
}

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
    assert_eq!(tools.len(), 12);
    assert!(tools.iter().all(|t| {
        t["inputSchema"]["additionalProperties"] == false
            && t["annotations"]["readOnlyHint"] == (t["name"] != "tab_open")
            && t["annotations"]["destructiveHint"] == false
            && !t.to_string().contains("tab-edit")
    }));
    for tool in tools {
        assert_schema_types(&tool["inputSchema"], tool["name"].as_str().unwrap());
    }
    let query_run = tools.iter().find(|t| t["name"] == "query_run").unwrap();
    assert_eq!(query_run["annotations"]["openWorldHint"], true);
    assert_eq!(query_run["annotations"]["idempotentHint"], false);
    let connection_list = tools
        .iter()
        .find(|t| t["name"] == "connection_list")
        .unwrap();
    assert_eq!(connection_list["annotations"]["openWorldHint"], false);
    assert_eq!(connection_list["annotations"]["idempotentHint"], true);
    let listed = client.tool(&app, cx, "connection_list", json!({})).unwrap();
    assert_eq!(
        listed["connections"],
        json!([{"connection_id":id,"name":"Protocol test","dialect":"trino","notes":"Test warehouse","dbt":false,"read_only":true}])
    );
    for name in ["catalog_list_schemas", "dbt_search_models", "query_run"] {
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
                "query_run",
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
            "query_run",
            json!({"connection_id":id,"sql":"SELECT n FROM t"}),
        )
        .unwrap();
    assert_eq!(first["next_offset"], 100);
    let args = json!({"connection_id":id,"result_id":first["result_id"],"offset":100});
    let mut other = Client::connect(&app, cx);
    assert!(
        other
            .tool(&app, cx, "query_read_results", args.clone())
            .is_err()
    );
    let last = client
        .tool(&app, cx, "query_read_results", args.clone())
        .unwrap();
    assert_eq!(last["rows"], json!([["100"]]));
    assert!(last["next_offset"].is_null());
    assert_eq!(server.requests().len(), 2);
    app.dispatch(cx, OpenSettings);
    app.wait_for(cx, "settings-content");
    app.settings_page(cx, "MCP");
    app.click(cx, format!("mcp-{id}"));
    assert_eq!(
        client.tool(&app, cx, "connection_list", json!({})).unwrap()["connections"],
        json!([])
    );
    app.click(cx, format!("mcp-{id}"));
    assert!(client.tool(&app, cx, "query_read_results", args).is_err());
    app.click(cx, "enable-mcp");
    assert!(!app.data_dir().join("mcp.json").exists());
}

#[gpui_kit::test]
fn settings_lists_connected_clients_and_activity_names_them(cx: &mut TestAppContext) {
    let server = Server::new(false, vec![done()]);
    let id = server.profile.id;
    let credentials = MemoryCredentials::default();
    credentials.set_password(id, "").unwrap();
    let app = TestApp::launch_with(
        cx,
        Workspace {
            profiles: vec![server.profile.clone()],
            ..Workspace::default()
        },
        credentials,
    );
    let mut first = Client::enable(&app, cx, id);
    // The window reads the ready notice before this call.
    first.tool(&app, cx, "connection_list", json!({})).unwrap();
    drop(first);
    let named = json!({"name":"qa-agent","title":"QA \u{7}Agent","version":"3.1"});
    first = Client::connect_as(&app, cx, named.clone());
    let second = Client::connect_as(&app, cx, named);
    let anonymous = Client::connect_as(&app, cx, json!({"version":"1"}));
    app.dispatch(cx, OpenSettings);
    app.wait_for(cx, "settings-content");
    app.settings_page(cx, "MCP");
    let label = |app: &TestApp, cx: &mut TestAppContext, text: &str| {
        let text = text.to_owned();
        app.wait_until(
            cx,
            &text.clone(),
            std::time::Duration::from_secs(10),
            move |w, _| crate::support::labelled(w, &text).is_some(),
        );
    };
    label(&app, cx, "QA Agent, 2 sessions");
    label(&app, cx, "test, Today");
    drop(second);
    label(&app, cx, "QA Agent, Connected");
    drop(anonymous);
    app.press(cx, "escape");
    app.wait_gone(cx, "settings-content");
    first
        .tool(
            &app,
            cx,
            "query_run",
            json!({"connection_id":id,"sql":"DELETE FROM t"}),
        )
        .unwrap_err();
    assert!(
        app.activity(cx, id)
            .contains("MCP (QA Agent): Blocked a query by the read-only rule"),
        "{}",
        app.activity(cx, id)
    );
    drop(first);
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(app.data_dir().join("mcp-clients.json")).unwrap())
            .unwrap();
    let mut clients: Vec<_> = saved["clients"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["name"].as_str().unwrap(), c["title"].as_str()))
        .collect();
    clients.sort();
    assert_eq!(clients, [("qa-agent", Some("QA Agent")), ("test", None)]);
    // The list stays after MCP is off and after a restart.
    let app = app.relaunch(cx);
    app.dispatch(cx, OpenSettings);
    app.wait_for(cx, "settings-content");
    app.settings_page(cx, "MCP");
    label(&app, cx, "QA Agent, Today");
}

#[gpui_kit::test]
fn mcp_restores_only_selected_connections_and_remembers_revocation(cx: &mut TestAppContext) {
    let profile = Profile::default();
    let id = profile.id;
    let app = TestApp::launch(
        cx,
        Workspace {
            profiles: vec![profile, Profile::default()],
            ..Workspace::default()
        },
    );
    enable_access(&app, cx, id);
    let app = app.relaunch(cx);
    let listed = Client::connect(&app, cx)
        .tool(&app, cx, "connection_list", json!({}))
        .unwrap();
    assert_eq!(listed["connections"].as_array().unwrap().len(), 1);
    assert_eq!(listed["connections"][0]["connection_id"], json!(id));
    app.dispatch(cx, OpenSettings);
    app.wait_for(cx, "settings-content");
    app.settings_page(cx, "MCP");
    app.click(cx, format!("mcp-{id}"));
    app.press(cx, "escape");
    let app = app.relaunch(cx);
    let listed = Client::connect(&app, cx)
        .tool(&app, cx, "connection_list", json!({}))
        .unwrap();
    assert_eq!(listed["connections"], json!([]));
    app.dispatch(cx, OpenSettings);
    app.wait_for(cx, "settings-content");
    app.settings_page(cx, "MCP");
    app.click(cx, format!("mcp-{id}"));
    app.click(cx, "enable-mcp");
    app.press(cx, "escape");
    let app = app.relaunch(cx);
    assert!(!app.data_dir().join("mcp.json").exists());
}

#[gpui_kit::test]
fn mcp_restores_only_unchanged_grants_on_workspace_return(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let workspace = Workspace {
        version: qrow::model::WORKSPACE_VERSION,
        profiles: vec![
            Profile::default(),
            Profile {
                name: "Second".into(),
                ..Profile::default()
            },
        ],
        ..Workspace::default()
    };
    let first = workspace.profiles[0].id;
    let second = workspace.profiles[1].id;
    std::fs::write(
        dir.path().join("workspace.json"),
        serde_json::to_vec(&workspace).unwrap(),
    )
    .unwrap();
    let app = TestApp::launch_store(cx, dir, MemoryCredentials::default());
    let registry: serde_json::Value = serde_json::from_slice(
        &std::fs::read(qrow::storage::registry_path(app.data_dir())).unwrap(),
    )
    .unwrap();
    let original = serde_json::from_value(registry["active_workspace"].clone()).unwrap();
    app.dispatch(cx, OpenSettings);
    app.wait_for(cx, "settings-content");
    app.settings_page(cx, "MCP");
    app.click(cx, "enable-mcp");
    app.click(cx, format!("mcp-{first}"));
    app.click(cx, format!("mcp-{second}"));
    app.press(cx, "escape");
    app.dispatch(cx, qrow::ui::NewWorkspace);
    app.wait_for(cx, "workspace-name-input");
    app.fill(cx, "workspace-name-input", "Other");
    app.click(cx, "submit-workspace-name");
    let endpoint = app.data_dir().join("mcp.json");
    app.wait_until(cx, "MCP off", std::time::Duration::from_secs(5), |_, _| {
        !endpoint.exists()
    });

    // Simulate an edit from another computer while the workspace is closed.
    let mut saved = app.saved();
    saved.profiles[1].host = "changed.invalid".into();
    std::fs::write(app.workspace_path(), serde_json::to_vec(&saved).unwrap()).unwrap();
    app.dispatch(cx, qrow::ui::SwitchToWorkspace(original));
    app.wait_until(
        cx,
        "MCP restored",
        std::time::Duration::from_secs(5),
        |_, _| endpoint.exists(),
    );
    let listed = Client::connect(&app, cx)
        .tool(&app, cx, "connection_list", json!({}))
        .unwrap();
    assert_eq!(listed["connections"].as_array().unwrap().len(), 1);
    assert_eq!(listed["connections"][0]["connection_id"], json!(first));
}

#[gpui_kit::test]
fn mcp_history_returns_after_a_restart_until_it_is_cleared(cx: &mut TestAppContext) {
    let profile = Profile::default();
    let id = profile.id;
    let app = TestApp::launch(
        cx,
        Workspace {
            profiles: vec![profile],
            ..Workspace::default()
        },
    );
    let mut client = Client::enable(&app, cx, id);
    let blocked = json!({"connection_id":id,"sql":"DELETE FROM orders"});
    client.tool(&app, cx, "query_run", blocked).unwrap_err();
    drop(client);

    // Move the entry to an earlier day, as after a restart on the next day.
    let path = std::fs::read_dir(app.data_dir().join("workspaces"))
        .ok()
        .and_then(|mut entries| entries.next())
        .map_or(app.data_dir().to_path_buf(), |entry| entry.unwrap().path())
        .join("mcp-audit.jsonl");
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let time = record["time"].as_u64().unwrap() - 2 * 24 * 60 * 60 * 1000;
    record["time"] = json!(time);
    std::fs::write(&path, format!("{record}\n")).unwrap();
    let day = qrow::logs::date_label(
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(time),
    );

    let app = app.relaunch(cx);
    let mut client = Client::connect(&app, cx);
    let blocked = json!({"connection_id":id,"sql":"DELETE FROM customers"});
    client.tool(&app, cx, "query_run", blocked).unwrap_err();
    app.context_menu(cx, crate::support::connection_row(id));
    app.choose(cx, "popup-menu", "Show activity");
    app.wait_for(cx, "activity");
    let copied = app.copy_activity(cx);
    let earlier = copied.find("DELETE FROM orders").expect(&copied);
    assert!(earlier < copied.find("DELETE FROM customers").expect(&copied));
    assert!(copied.starts_with(&format!("[{day} ")), "{copied}");
    // Each day has one date above its first entry.
    let today = qrow::logs::date_label(std::time::SystemTime::now());
    app.update(cx, |window, _| {
        for day in [&day, &today] {
            assert!(crate::support::labelled(window, day).is_some(), "{day}");
        }
    });

    app.click(cx, "activity-clear");
    app.settle(cx);
    assert_eq!(std::fs::read(&path).unwrap(), b"");
    drop(client);
    let app = app.relaunch(cx);
    assert!(!app.activity(cx, id).contains("DELETE"));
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
    app.click(cx, "mcp-copy-prompt");
    crate::support::mcp::assert_prompt(&app, &cx.read_from_clipboard().unwrap().text().unwrap());
    let endpoint = app.data_dir().join("mcp.json");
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
    // The same client configuration works in the new workspace.
    app.dispatch(cx, OpenSettings);
    app.wait_for(cx, "settings-content");
    app.settings_page(cx, "MCP");
    app.click(cx, "enable-mcp");
    assert!(endpoint.exists());
    app.press(cx, "escape");
    let mut client = Client::connect(&app, cx);
    assert_eq!(
        client.tool(&app, cx, "connection_list", json!({})).unwrap()["connections"],
        json!([])
    );
    // A configuration from an older version names a workspace's endpoint file.
    let mut legacy = Client::connect_with(&app, cx, &["/missing/workspaces/old/mcp.json"]);
    assert!(legacy.tool(&app, cx, "connection_list", json!({})).is_ok());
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
    assert_eq!(
        app.update(cx, |window, _| crate::support::label(
            window,
            "toggle-activity"
        )),
        Some("Activity".into())
    );
    client.send(json!({"jsonrpc":"2.0","method":"tools/call","id":"pending","params":{"name":"query_run","arguments":{"connection_id":id,"sql":"SELECT 1"}}}));
    let mut stream = None;
    app.wait_until(cx, "Trino connection", Duration::from_secs(5), |_, _| {
        stream = listener.accept().ok().map(|pair| pair.0);
        stream.is_some()
    });
    app.settle(cx);
    assert_eq!(
        app.update(cx, |window, _| crate::support::label(
            window,
            "toggle-activity"
        )),
        Some("Activity, in use".into())
    );
    assert!(
        app.update(cx, |window, _| crate::support::label(
            window,
            format!("connection-status-{id}")
        ))
        .is_some_and(|text| text.contains(", running"))
    );
    app.dispatch(cx, qrow::ui::Quit);
    app.wait_for(cx, "keep-working");
    app.click(cx, "keep-working");
    let mut stream = stream.unwrap();
    stream.set_nonblocking(true).unwrap();
    client.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"pending"}}));
    app.wait_until(cx, "cancelled transport", Duration::from_secs(5), |_, _| {
        matches!(stream.read(&mut [0; 2048]), Ok(0))
    });
    app.settle(cx);
    assert_eq!(
        app.update(cx, |window, _| crate::support::label(
            window,
            "toggle-activity"
        )),
        Some("Activity".into())
    );
    assert!(
        app.activity(cx, id)
            .contains("MCP (test): Query cancelled (")
    );
}

#[gpui_kit::test]
fn mcp_keeps_both_clients_connected_during_a_burst(cx: &mut TestAppContext) {
    let profile = Profile::default();
    let id = profile.id;
    let app = TestApp::launch_with(
        cx,
        Workspace {
            profiles: vec![profile],
            ..Workspace::default()
        },
        MemoryCredentials::default(),
    );
    let mut first = Client::enable(&app, cx, id);
    let mut second = Client::connect(&app, cx);
    // Do not pump the window while sending more calls than fit in the inbox.
    for n in 0..48 {
        first.send(json!({"jsonrpc":"2.0","id":n,"method":"tools/call","params":{"name":"connection_list"}}));
    }
    let listed = second
        .tool(&app, cx, "connection_list", json!(null))
        .unwrap();
    assert_eq!(listed["connections"][0]["connection_id"], json!(id));
    for n in 0..48 {
        let reply = first.receive(&app, cx);
        assert_eq!(reply["id"], n);
        assert_eq!(reply["result"]["isError"], false);
    }
    let invalid = first.request(
        &app,
        cx,
        "tools/call",
        json!({"name":"connection_list","arguments":[]}),
    );
    assert_eq!(invalid["error"]["code"], -32602);
    assert_eq!(
        first.request(&app, cx, "ping", json!({}))["result"],
        json!({})
    );
}

#[gpui_kit::test]
fn mcp_trino_external_signs_in_reuses_and_renews(cx: &mut TestAppContext) {
    use crate::support::{SignIns, trino_protocol::trust};
    use qrow::model::{Authentication, SavedTab};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let challenge = || {
        Reply {
        status:401, body:String::new(),
        headers: "WWW-Authenticate: Bearer x_redirect_server=\"{origin}/browser\", x_token_server=\"{origin}/token\"\r\n".into()
    }
    };
    let mut server = Server::new(
        true,
        vec![
            challenge(),
            Reply::page(json!({"token":"synthetic"})),
            Reply {
                status: 204,
                body: String::new(),
                headers: String::new(),
            },
            done(),
            done(), // initial MCP sign-in
            done(),
            done(), // MCP reuses token
            challenge(),
            Reply::page(json!({"token":"replacement"})),
            Reply {
                status: 204,
                body: String::new(),
                headers: String::new(),
            },
            done(),
            done(),
        ],
    );
    server.profile.authentication = Authentication::TrinoExternal;
    let id = server.profile.id;
    let mut tab = SavedTab::new(1, Some(id));
    tab.sql = "SELECT 1".into();
    let opens = Arc::new(AtomicUsize::new(0));
    let browser = opens.clone();
    let app = TestApp::launch_with_sign_ins(
        cx,
        Workspace {
            profiles: vec![server.profile.clone()],
            tabs: vec![tab],
            ..Workspace::default()
        },
        MemoryCredentials::default(),
        SignIns::new(
            trust(),
            Some(Arc::new(move |_| {
                browser.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })),
        ),
    );
    let mut client = Client::enable(&app, cx, id);
    let args = json!({"connection_id":id,"sql":"SELECT 1"});
    assert!(
        client
            .tool(
                &app,
                cx,
                "query_run",
                json!({"connection_id":id,"sql":"DELETE FROM t"})
            )
            .is_err()
    );
    assert_eq!(opens.load(Ordering::SeqCst), 0);
    assert!(server.requests().is_empty());
    for expected in [1, 1, 2] {
        assert_eq!(
            client.tool(&app, cx, "query_run", args.clone()).unwrap()["rows"],
            json!([["1"]])
        );
        assert_eq!(opens.load(Ordering::SeqCst), expected);
    }
}

#[gpui_kit::test]
fn a_client_opens_a_tab_that_waits_for_the_user(cx: &mut TestAppContext) {
    use crate::support::{assistant::editor_text, labelled};

    let server = Server::new(false, vec![]);
    let id = server.profile.id;
    let credentials = MemoryCredentials::default();
    credentials.set_password(id, "").unwrap();
    let app = TestApp::launch_with(
        cx,
        Workspace {
            profiles: vec![server.profile.clone()],
            ..Workspace::default()
        },
        credentials,
    );
    let mut client = Client::enable(&app, cx, id);
    app.type_sql(cx, "SELECT mine");
    let before = app.saved().tabs.len();
    let sql = "UPDATE orders\nSET total = 0";
    for _ in 0..2 {
        client
            .tool(
                &app,
                cx,
                "tab_open",
                json!({"connection_id":id,"sql":sql,"title":"Reset\u{7} totals"}),
            )
            .unwrap();
    }
    app.wait_for(cx, "mcp-tab-opened");
    app.wait_until(
        cx,
        "both tabs saved",
        std::time::Duration::from_secs(5),
        |_, _| app.saved().tabs.len() == before + 2,
    );
    // The selected tab and its text stay, and the second title is unique.
    assert_eq!(
        app.update(cx, |window, _| editor_text(window)).as_deref(),
        Some("SELECT mine")
    );
    let tabs = app.saved().tabs;
    assert_eq!(tabs[before].title, "Reset totals");
    assert_ne!(tabs[before + 1].title, tabs[before].title);
    assert!(tabs[before..].iter().all(|tab| tab.sql == sql));
    app.update(cx, |window, _| {
        assert!(labelled(window, "test opened a query tab").is_some());
    });
    app.click(cx, "show-mcp-tab");
    app.wait_until(
        cx,
        "the tab of the client",
        std::time::Duration::from_secs(5),
        |window, _| editor_text(window).as_deref() == Some(sql),
    );
    app.wait_gone(cx, "mcp-tab-opened");
    let activity = app.activity(cx, id);
    assert!(
        activity.contains("MCP (test): Opened a query tab"),
        "{activity}"
    );
    assert!(server.requests().is_empty(), "Qrow must not run the SQL");
}

#[gpui_kit::test]
fn mcp_activity_shows_expandable_sql_copy_open_in_tab_and_metrics(cx: &mut TestAppContext) {
    use crate::support::{connection_row, elements};
    use gpui_kit::{Bounds, ElementId, Pixels, Window, px};

    let bounds_of_id = |window: &Window, id: ElementId| -> Bounds<Pixels> {
        elements(window)
            .into_iter()
            .find(|element| element.path().last() == Some(&id))
            .unwrap_or_else(|| panic!("missing element {id:?}"))
            .bounds()
    };

    let server = Server::new(
        false,
        vec![
            done(),
            Reply::page(json!({
                "id": "q1",
                "columns": [{"name": "n", "type": "integer"}],
                "data": (0..101).map(|n| [n]).collect::<Vec<_>>(),
                "stats": {"state": "FINISHED"}
            })),
            done(),
            Reply::page(json!({
                "id": "q2",
                "columns": [{"name": "n", "type": "integer"}],
                "data": [[1]],
                "stats": {"state": "FINISHED"}
            })),
        ],
    );
    let profile = server.profile.clone();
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

    let blocked_sql = "DELETE FROM orders WHERE id = 1";
    assert!(
        client
            .tool(
                &app,
                cx,
                "query_run",
                json!({"connection_id": id, "sql": blocked_sql}),
            )
            .is_err()
    );
    // An oversized or NUL-containing rejected statement must not attach SQL to Activity.
    assert!(
        client
            .tool(
                &app,
                cx,
                "query_run",
                json!({"connection_id": id, "sql": "SELECT \0secret"}),
            )
            .is_err()
    );

    let long_sql = format!(
        "SELECT '{}' AS value\n-- line 2\n-- line 3\n-- line 4\n-- line 5\n-- line 6",
        "長い列名".repeat(40)
    );
    let reply = client
        .tool(
            &app,
            cx,
            "query_run",
            json!({"connection_id": id, "sql": long_sql}),
        )
        .unwrap();
    assert_eq!(reply["downloaded_rows"], 101);

    let single_line_sql = format!("SELECT '{}' AS minified", "a".repeat(800));
    assert_eq!(
        client
            .tool(
                &app,
                cx,
                "query_run",
                json!({"connection_id": id, "sql": single_line_sql}),
            )
            .unwrap()["downloaded_rows"],
        1
    );

    app.context_menu(cx, connection_row(id));
    app.choose(cx, "popup-menu", "Show activity");
    app.wait_for(cx, "activity");

    let copied_all = app.copy_activity(cx);
    assert!(
        copied_all
            .contains("MCP (test): Blocked a query by the read-only rule\n  DELETE FROM orders")
    );
    assert!(!copied_all.contains("secret"));
    assert!(copied_all.contains("MCP (test): Submitted query\n  SELECT '"));
    assert!(copied_all.contains("MCP (test): Query completed: 101 rows ("));
    assert!(copied_all.contains("MCP (test): Query completed: 1 row ("));

    // Find the blocked entry and both collapsible submitted queries.
    let (blocked_id, submitted_id, single_line_id) = app.update(cx, |window, _| {
        let all = elements(window);
        let copy_ids: Vec<u64> = (1_u64..32)
            .filter(|&n| {
                let target: ElementId = ("activity-copy-query", n).into();
                all.iter()
                    .any(|element| element.path().last() == Some(&target))
            })
            .collect();
        let expand_ids: Vec<u64> = (1_u64..32)
            .filter(|&n| {
                let target: ElementId = ("activity-expand", n).into();
                all.iter()
                    .any(|element| element.path().last() == Some(&target))
            })
            .collect();
        assert_eq!(copy_ids.len(), 3, "blocked + 2 submitted queries");
        assert_eq!(
            expand_ids.len(),
            2,
            "both multi-line and long single-line queries must collapse"
        );
        // Blocked entry must not offer Open query in new tab.
        let blocked_open: ElementId = ("activity-open-tab", copy_ids[0]).into();
        assert!(
            !all.iter()
                .any(|element| element.path().last() == Some(&blocked_open)),
            "blocked query must not have Open query in new tab"
        );
        (copy_ids[0], expand_ids[0], expand_ids[1])
    });

    app.click(cx, ("activity-copy-query", blocked_id));
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(blocked_sql.to_owned())
    );
    app.click(cx, ("activity-expand", single_line_id));
    app.settle(cx);
    app.click(cx, ("activity-expand", single_line_id));
    app.settle(cx);

    let check_bounds = |app: &TestApp, cx: &mut TestAppContext| {
        app.update(cx, |window, _| {
            let entry_id: ElementId = ("activity-entry", submitted_id).into();
            let entry = bounds_of_id(window, entry_id.clone());
            let all = elements(window);
            let block = all
                .iter()
                .find(|element| {
                    element.path().contains(&entry_id)
                        && element.path().last() == Some(&"sql".into())
                })
                .expect("sql block")
                .bounds();
            let text = all
                .iter()
                .find(|element| {
                    element.path().contains(&entry_id)
                        && element.path().last() == Some(&"sql-text".into())
                })
                .expect("sql-text")
                .bounds();
            let copy = bounds_of_id(window, ("activity-copy-query", submitted_id).into());
            let open = bounds_of_id(window, ("activity-open-tab", submitted_id).into());
            let expand = bounds_of_id(window, ("activity-expand", submitted_id).into());
            assert!(copy.left() >= block.left() && expand.right() <= block.right());
            assert!(copy.top() >= block.top() && copy.bottom() <= block.bottom());
            assert!(copy.right() <= open.left() && open.right() <= expand.left());
            assert!(
                text.right() <= copy.left(),
                "SQL must leave a separate button lane"
            );
            assert!(
                block.right() <= entry.right() && entry.right() <= window.viewport_size().width
            );
        });
    };

    for width in [1280., 900.] {
        cx.simulate_window_resize(app.window, gpui_kit::size(px(width), px(820.)));
        app.settle(cx);
        check_bounds(&app, cx);

        app.click(cx, ("activity-copy-query", submitted_id));
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some(long_sql.clone())
        );

        let collapsed_height = app.update(cx, |window, _| {
            bounds_of_id(window, ("activity-entry", submitted_id).into())
                .size
                .height
        });
        app.click(cx, ("activity-expand", submitted_id));
        app.settle(cx);
        let expanded_height = app.update(cx, |window, _| {
            bounds_of_id(window, ("activity-entry", submitted_id).into())
                .size
                .height
        });
        assert!(
            expanded_height > collapsed_height,
            "expanding long SQL must grow the row: {collapsed_height:?} -> {expanded_height:?}"
        );
        check_bounds(&app, cx);

        app.click(cx, ("activity-expand", submitted_id));
        app.settle(cx);
    }

    let tabs_before = app.saved().tabs.len();
    app.click(cx, ("activity-open-tab", submitted_id));
    app.wait_gone(cx, "activity");
    app.wait_until(
        cx,
        "new tab saved with MCP SQL",
        std::time::Duration::from_secs(5),
        |_, _| {
            let saved = app.saved();
            saved.tabs.len() == tabs_before + 1
                && saved
                    .tabs
                    .last()
                    .is_some_and(|tab| tab.profile == Some(id) && tab.sql == long_sql)
        },
    );
}

#[gpui_kit::test]
fn a_client_started_before_mcp_connects_when_mcp_turns_on(cx: &mut TestAppContext) {
    let profile = Profile::default();
    let id = profile.id;
    let app = TestApp::launch_with(
        cx,
        Workspace {
            profiles: vec![profile],
            ..Workspace::default()
        },
        MemoryCredentials::default(),
    );
    let not_ready = |result: Result<serde_json::Value, String>| {
        result.is_err_and(|error| error.contains("turn on Enable MCP"))
    };
    let mut client = Client::connect_as(&app, cx, json!({"name":"early-agent","version":"1"}));
    assert!(not_ready(client.tool(
        &app,
        cx,
        "connection_list",
        json!({})
    )));
    enable_access(&app, cx, id);
    let listed = client.tool(&app, cx, "connection_list", json!({})).unwrap();
    assert_eq!(listed["connections"][0]["connection_id"], json!(id));
    // The window names the client from the replayed handshake.
    app.dispatch(cx, OpenSettings);
    app.wait_for(cx, "settings-content");
    app.settings_page(cx, "MCP");
    app.wait_until(
        cx,
        "early-agent row",
        std::time::Duration::from_secs(10),
        |w, _| crate::support::labelled(w, "early-agent, Connected").is_some(),
    );
    // Turning MCP off and on keeps the same client process.
    app.click(cx, "enable-mcp");
    app.press(cx, "escape");
    app.wait_gone(cx, "settings-content");
    assert!(not_ready(client.tool(
        &app,
        cx,
        "connection_list",
        json!({})
    )));
    enable_access(&app, cx, id);
    let listed = client.tool(&app, cx, "connection_list", json!({})).unwrap();
    assert_eq!(listed["connections"][0]["connection_id"], json!(id));
}

#[gpui_kit::test]
fn a_catalog_call_reads_missing_data_but_never_opens_the_browser(cx: &mut TestAppContext) {
    use crate::support::{SignIns, offline_profile, trino_protocol::trust};
    use qrow::model::{Authentication, DatabaseType};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let unreachable = Profile {
        host: "127.0.0.1".into(),
        port: std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port(),
        ..offline_profile("Unreachable")
    };
    let external = Profile {
        database_type: DatabaseType::Trino,
        tls: true,
        authentication: Authentication::TrinoExternal,
        ..offline_profile("External")
    };
    let (id, external_id) = (unreachable.id, external.id);
    let credentials = MemoryCredentials::default();
    credentials.set_password(id, "synthetic-password").unwrap();
    let opens = Arc::new(AtomicUsize::new(0));
    let count = opens.clone();
    let app = TestApp::launch_with_sign_ins(
        cx,
        Workspace {
            profiles: vec![unreachable, external],
            ..Workspace::default()
        },
        credentials,
        SignIns::new(
            trust(),
            Some(Arc::new(move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })),
        ),
    );
    enable_access(&app, cx, id);
    app.dispatch(cx, OpenSettings);
    app.wait_for(cx, "settings-content");
    app.settings_page(cx, "MCP");
    app.click(cx, format!("mcp-{external_id}"));
    app.press(cx, "escape");
    app.wait_gone(cx, "settings-content");
    let mut client = Client::connect(&app, cx);
    let error = client
        .tool(
            &app,
            cx,
            "catalog_list_schemas",
            json!({"connection_id":id}),
        )
        .unwrap_err();
    assert_eq!(
        error,
        "Qrow could not read this from the database. Query the system catalog with query_run, or ask the user to check the connection in Qrow."
    );
    assert_eq!(app.credentials.reads(), 1);
    let error = client
        .tool(
            &app,
            cx,
            "catalog_list_schemas",
            json!({"connection_id":external_id}),
        )
        .unwrap_err();
    assert!(error.contains("needs a browser sign-in"), "{error}");
    assert_eq!(opens.load(Ordering::SeqCst), 0);
}
