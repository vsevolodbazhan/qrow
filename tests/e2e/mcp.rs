use crate::support::{
    TestApp,
    fixture::{Kyuubi, PASSWORD},
    mcp::Client,
};
use gpui_kit::TestAppContext;
use serde_json::json;

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run e2e/mcp"]
fn external_query_uses_saved_credentials_and_leaves_the_editor_alone(cx: &mut TestAppContext) {
    let (workspace, credentials) = Kyuubi::get().workspace("SELECT 'unchanged'", PASSWORD);
    let id = workspace.profiles[0].id;
    let app = TestApp::launch_with(cx, workspace, credentials);
    crate::support::mcp::enable_access(&app, cx, id);
    let app = app.relaunch(cx);
    let mut client = Client::connect(&app, cx);
    let result = client
        .tool(
            &app,
            cx,
            "run_query",
            json!({"connection_id":id,"sql":"SELECT 42 AS answer"}),
        )
        .unwrap();
    assert_eq!(result["rows"], json!([["42"]]));
    let error = client
        .tool(
            &app,
            cx,
            "run_query",
            json!({"connection_id":id,"sql":"SELECT missing FROM VALUES (1) AS t(present)"}),
        )
        .unwrap_err();
    assert!(error.contains("missing"), "{error}");
    assert!(error.contains("present"), "{error}");
    assert!(!error.contains("\tat "), "{error}");
    assert_eq!(app.saved().tabs[0].sql, "SELECT 'unchanged'");
    let log = app.activity(cx, id);
    assert!(
        log.contains("MCP (test): Submitted query\n  SELECT 42 AS answer")
            && log.contains("MCP (test): Query completed: 1 row ("),
        "{log}"
    );
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run e2e/mcp"]
fn mcp_opens_oidc_once_and_runs_pending_sql_over_tls(cx: &mut TestAppContext) {
    use crate::support::{MemoryCredentials, SignIns, oidc::FixtureProvider};
    use qrow::model::{Authentication, Workspace};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let fixture = FixtureProvider::get();
    let sign_in = fixture.sign_in("Fixture");
    let mut profile = Kyuubi::get().profile("Analytics");
    profile.port = fixture.tls_port;
    profile.tls = true;
    profile.authentication = Authentication::Oidc {
        sign_in: sign_in.id,
    };
    let id = profile.id;
    let opens = Arc::new(AtomicUsize::new(0));
    let count = opens.clone();
    let browser = fixture.browser("alice", &[]);
    let app = TestApp::launch_with_sign_ins(
        cx,
        Workspace {
            profiles: vec![profile],
            sign_ins: vec![sign_in],
            ..Workspace::default()
        },
        MemoryCredentials::default(),
        SignIns::new(
            fixture.trust.clone(),
            Some(Arc::new(move |url| {
                count.fetch_add(1, Ordering::SeqCst);
                browser(url)
            })),
        ),
    );
    let mut client = Client::enable(&app, cx, id);
    for _ in 0..2 {
        let result = client
            .tool(
                &app,
                cx,
                "run_query",
                json!({"connection_id":id,"sql":"SELECT current_user() AS account"}),
            )
            .unwrap();
        assert_eq!(result["rows"], json!([["qrow"]]));
        assert_eq!(opens.load(Ordering::SeqCst), 1);
    }
    assert_eq!(app.credentials.reads(), 0);
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run e2e/mcp"]
fn mcp_reopens_pending_oidc_after_timeout_over_tls(cx: &mut TestAppContext) {
    use crate::support::{MemoryCredentials, SignIns, oidc::FixtureProvider};
    use qrow::model::{Authentication, Workspace};
    use std::sync::{Arc, Mutex};
    let fixture = FixtureProvider::get();
    let sign_in = fixture.sign_in("Fixture");
    let mut profile = Kyuubi::get().profile("Analytics");
    profile.port = fixture.tls_port;
    profile.tls = true;
    profile.authentication = Authentication::Oidc {
        sign_in: sign_in.id,
    };
    let id = profile.id;
    let opened = Arc::new(Mutex::new(Vec::<String>::new()));
    let urls = opened.clone();
    let finish = fixture.browser("alice", &[]);
    let app = TestApp::launch_with_sign_ins(
        cx,
        Workspace {
            profiles: vec![profile],
            sign_ins: vec![sign_in],
            ..Workspace::default()
        },
        MemoryCredentials::default(),
        SignIns::new(
            fixture.trust.clone(),
            Some(Arc::new(move |url| {
                let count = {
                    let mut urls = urls.lock().unwrap();
                    urls.push(url.to_owned());
                    urls.len()
                };
                if count == 2 { finish(url) } else { Ok(()) }
            })),
        ),
    );
    let mut client = Client::enable(&app, cx, id);
    let error = client
        .tool(
            &app,
            cx,
            "run_query",
            json!({
                "connection_id": id,
                "sql": "SELECT current_user() AS account",
                "timeout_seconds": 1
            }),
        )
        .unwrap_err();
    assert!(error.contains("browser sign-in"), "{error}");
    assert_eq!(opened.lock().unwrap().len(), 1);

    let result = client
        .tool(
            &app,
            cx,
            "run_query",
            json!({"connection_id": id, "sql": "SELECT current_user() AS account"}),
        )
        .unwrap();
    assert_eq!(result["rows"], json!([["qrow"]]));
    let urls = opened.lock().unwrap();
    assert_eq!(urls.len(), 2);
    assert_eq!(urls[0], urls[1]);
}
