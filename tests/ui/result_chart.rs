//! Lightweight result charts: one-click auto-detection, switching between
//! Line, Bar, Scatter, and Histogram, independent state per pinned result tab,
//! and graceful empty states.
use crate::support::trino_protocol::{Reply, Server, done};
use crate::support::*;
use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt;
use qrow::{
    model::{SavedTab, Workspace},
    storage::Credentials,
};
use serde_json::json;
use std::time::Duration;

fn demo(cx: &mut TestAppContext) -> TestApp {
    let app = TestApp::launch_demo(cx);
    app.wait_until(
        cx,
        "the demo result",
        Duration::from_secs(10),
        |window, _| cell(window, 0, 1).is_some(),
    );
    app
}

#[gpui_kit::test]
fn result_chart_toggles_and_switches_across_all_four_chart_types(cx: &mut TestAppContext) {
    let app = demo(cx);

    // Initially in table view with pagination visible.
    app.update(cx, |window, _| {
        assert_eq!(label(window, "toggle-chart").as_deref(), Some("Show chart"));
        assert!(window.try_find("page-label").is_some());
        assert!(window.try_find("result-chart-view").is_none());
    });

    // One click opens Chart view; demo has temporal updated_at + numeric columns -> Line.
    app.click(cx, "toggle-chart");
    app.wait_for(cx, "result-chart-view");
    app.update(cx, |window, _| {
        assert_eq!(label(window, "toggle-chart").as_deref(), Some("Show table"));
        assert!(window.try_find("page-label").is_none());
        assert!(window.try_find("result-chart-line").is_some());
        assert!(
            label(window, "result-chart-summary")
                .unwrap_or_default()
                .contains("2,250 rows")
        );
    });
    // Inspect cell is disabled while Chart view is active.
    app.click(cx, "inspect-cell");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert!(window.try_find("cell-inspector").is_none());
    });

    // Switch to Bar chart.
    app.click(cx, "chart-kind-bar");
    app.wait_for(cx, "result-chart-bar");

    // Switch to Scatter plot.
    app.click(cx, "chart-kind-scatter");
    app.wait_for(cx, "result-chart-scatter");

    // Switch to Histogram and verify bin picker is shown.
    app.click(cx, "chart-kind-histogram");
    app.wait_for(cx, "result-chart-histogram");
    app.update(cx, |window, _| {
        assert!(window.try_find("chart-bins-select").is_some());
    });

    // Toggle back to Table view.
    app.click(cx, "toggle-chart");
    app.wait_gone(cx, "result-chart-view");
    app.update(cx, |window, _| {
        assert_eq!(label(window, "toggle-chart").as_deref(), Some("Show chart"));
        assert!(window.try_find("page-label").is_some());
    });
}

#[gpui_kit::test]
fn pinned_result_tabs_keep_independent_chart_state(cx: &mut TestAppContext) {
    let app = demo(cx);

    // Open Histogram on Result 1 and pin it.
    app.click(cx, "toggle-chart");
    app.wait_for(cx, "result-chart-view");
    app.click(cx, "chart-kind-histogram");
    app.wait_for(cx, "result-chart-histogram");
    app.click(cx, "pin-result");
    app.settle(cx);

    // Run again to open Result 2 in table view.
    app.click(cx, "run");
    app.wait_for(cx, "result-tab-2");
    app.update(cx, |window, _| {
        assert!(window.try_find("result-chart-view").is_none());
    });

    // Switching back to pinned Result 1 restores its Histogram chart.
    app.click(cx, "result-tab-1");
    app.wait_for(cx, "result-chart-histogram");
}

#[gpui_kit::test]
fn result_chart_handles_categorical_only_results_and_empty_chart_states(cx: &mut TestAppContext) {
    let server = Server::new(
        false,
        vec![
            done(),
            Reply::page(json!({
                "id": "q-cat",
                "columns": [{ "name": "status", "type": "varchar" }],
                "data": [["ok"], ["ok"], ["err"]],
                "stats": { "state": "FINISHED" }
            })),
        ],
    );
    let credentials = MemoryCredentials::default();
    credentials.set_password(server.profile.id, "").unwrap();
    let workspace = Workspace {
        profiles: vec![server.profile.clone()],
        tabs: vec![SavedTab {
            sql: "SELECT status FROM jobs".into(),
            ..SavedTab::new(1, Some(server.profile.id))
        }],
        ..Workspace::default()
    };
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_until(
        cx,
        "categorical rows",
        Duration::from_secs(10),
        |window, _| cell(window, 0, 1).is_some(),
    );

    // Categorical-only result defaults to Bar chart (Row count).
    app.click(cx, "toggle-chart");
    app.wait_for(cx, "result-chart-bar");

    // Scatter and Histogram show clear empty states when no numeric columns exist.
    app.click(cx, "chart-kind-scatter");
    app.wait_for(cx, "result-chart-empty");

    app.click(cx, "chart-kind-histogram");
    app.wait_for(cx, "result-chart-empty");

    // Switching back to Bar restores the chart.
    app.click(cx, "chart-kind-bar");
    app.wait_for(cx, "result-chart-bar");
}
