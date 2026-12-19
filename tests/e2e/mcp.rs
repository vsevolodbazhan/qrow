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
    let mut client = Client::enable(&app, cx, id);
    let result = client
        .tool(
            &app,
            cx,
            "run_query",
            json!({"connection_id":id,"sql":"SELECT 42 AS answer"}),
        )
        .unwrap();
    assert_eq!(result["rows"], json!([["42"]]));
    assert_eq!(app.saved().tabs[0].sql, "SELECT 'unchanged'");
    let log = app.activity(cx, id);
    assert!(
        log.contains("MCP: Submitted query\n  SELECT 42 AS answer")
            && log.contains("MCP: Query completed: 1 row ("),
        "{log}"
    );
}
