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
            "query_run",
            json!({"connection_id":id,"sql":"SELECT 42 AS answer"}),
        )
        .unwrap();
    assert_eq!(result["rows"], json!([["42"]]));
    let error = client
        .tool(
            &app,
            cx,
            "query_run",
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
fn mcp_profiles_a_relation(cx: &mut TestAppContext) {
    let (mut workspace, credentials) = Kyuubi::get().workspace("SELECT 1", PASSWORD);
    let schema = format!("qrow_profile_{}", uuid::Uuid::new_v4().simple());
    workspace.profiles[0].catalog.include = vec![schema.clone()];
    workspace.profiles[0].catalog.refresh = qrow::model::CatalogRefresh::Manual;
    let id = workspace.profiles[0].id;
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.run_complete(cx, &format!("CREATE DATABASE {schema}"));
    // The executors do not share a disk with the driver, so a table is empty.
    app.run_complete(
        cx,
        &format!(
            "CREATE VIEW {schema}.flights AS SELECT id % 3 AS fare, \
             CAST(id AS STRING) AS code, id % 2 = 0 AS direct, map('a', id) AS extra, \
             CAST(id AS DECIMAL(10,2)) AS total, timestamp_seconds(id) AS at FROM range(1500)"
        ),
    );
    let mut client = Client::enable(&app, cx, id);
    let mut profile = |arguments: serde_json::Value| {
        client
            .tool(&app, cx, "catalog_profile_relation", arguments)
            .unwrap()
    };
    let sample = profile(json!({"connection_id":id,"schema":schema,"relation":"flights"}));
    assert_eq!(
        (&sample["rows"], &sample["complete"]),
        (&json!(1000), &json!(false))
    );
    let scan = profile(
        json!({"connection_id":id,"schema":schema,"relation":"flights",
        "columns":["fare", "code", "direct", "extra", "total", "at"],"full_scan":true}),
    );
    assert_eq!(
        (&scan["rows"], &scan["complete"]),
        (&json!(1500), &json!(true))
    );
    let columns = &scan["columns"];
    assert_eq!(
        (&columns[0]["distinct"], &columns[0]["max"]),
        (&json!(3), &json!("2"))
    );
    assert_eq!(
        (&columns[2]["distinct"], &columns[2]["min"]),
        (&json!(2), &json!(null))
    );
    assert_eq!(
        (&columns[3]["nulls"], &columns[3]["distinct"]),
        (&json!(0), &json!(null))
    );
    assert_eq!(columns[4]["max"], "1499.00");
    assert!(columns[5]["max"].is_string());
    app.run_complete(cx, &format!("DROP DATABASE {schema} CASCADE"));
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
                "query_run",
                json!({"connection_id":id,"sql":"SELECT current_user() AS account"}),
            )
            .unwrap();
        assert_eq!(result["rows"], json!([["qrow"]]));
        assert_eq!(opens.load(Ordering::SeqCst), 1);
    }
    assert_eq!(app.credentials.reads(), 0);
}
