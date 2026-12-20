//! Lightweight result charts: one-click auto-detection, switching between
//! Line, Bar, Scatter, and Histogram, independent state per pinned result tab,
//! and graceful empty states.
use crate::support::trino_protocol::{Reply, Server, done};
use crate::support::*;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{TestAppContext, px, size};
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
        // Each count of the chart scope is its own tag, as in the Result toolbar.
        assert_eq!(label(window, "chart-rows").as_deref(), Some("2,250 rows"));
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

#[gpui_kit::test]
fn result_chart_preserves_settings_on_rerun_and_detects_iso_temporal_strings(
    cx: &mut TestAppContext,
) {
    let server = Server::new(
        false,
        vec![
            done(),
            // Run 1: ISO date strings + numeric column -> should auto-detect Line.
            Reply::page(json!({
                "id": "q-rerun-1",
                "columns": [
                    { "name": "day", "type": "varchar" },
                    { "name": "fare", "type": "double" }
                ],
                "data": [
                    ["2026-01-01", 100.0],
                    ["2026-01-02", 200.0],
                    ["2026-01-03", 300.0]
                ],
                "stats": { "state": "FINISHED" }
            })),
            // Run 2 (same schema): must preserve user's Histogram + 30 bins choice.
            Reply::page(json!({
                "id": "q-rerun-2",
                "columns": [
                    { "name": "day", "type": "varchar" },
                    { "name": "fare", "type": "double" }
                ],
                "data": [
                    ["2026-01-01", 120.0],
                    ["2026-01-02", 240.0],
                    ["2026-01-03", 360.0],
                    ["2026-01-04", 480.0]
                ],
                "stats": { "state": "FINISHED" }
            })),
            // Run 3 (different schema with ISO date strings): Event::Columns arrives
            // before rows; once rows arrive, auto-detection must pick Line.
            Reply::page(json!({
                "id": "q-rerun-3",
                "columns": [
                    { "name": "event_day", "type": "varchar" },
                    { "name": "metric", "type": "double" }
                ],
                "data": [
                    ["2026-02-01", 10.0],
                    ["2026-02-02", 20.0]
                ],
                "stats": { "state": "FINISHED" }
            })),
        ],
    );
    let credentials = MemoryCredentials::default();
    credentials.set_password(server.profile.id, "").unwrap();
    let workspace = Workspace {
        profiles: vec![server.profile.clone()],
        tabs: vec![SavedTab {
            sql: "SELECT day, fare FROM trips".into(),
            ..SavedTab::new(1, Some(server.profile.id))
        }],
        ..Workspace::default()
    };
    let app = TestApp::launch_with(cx, workspace, credentials);

    // Run 1 -> open chart -> ISO date string column auto-detects Line.
    app.click(cx, "run");
    app.wait_until(cx, "run 1 rows", Duration::from_secs(10), |window, _| {
        cell(window, 0, 1).is_some()
    });
    app.click(cx, "toggle-chart");
    app.wait_for(cx, "result-chart-line");

    // Customize to Histogram with 30 bins.
    app.click(cx, "chart-kind-histogram");
    app.wait_for(cx, "result-chart-histogram");
    app.select(cx, "chart-bins-select", "30 bins");
    app.wait_until(
        cx,
        "30 bins summary",
        Duration::from_secs(5),
        |window, _| label(window, "chart-bins").as_deref() == Some("30 bins"),
    );

    // Run 2 (same schema): Histogram and 30 bins must survive clear() -> Columns -> Rows.
    app.click(cx, "run");
    app.wait_until(
        cx,
        "run 2 histogram preserved",
        Duration::from_secs(10),
        |window, _| {
            window.try_find("result-chart-histogram").is_some()
                && label(window, "chart-values").as_deref() == Some("4 values")
                && label(window, "chart-bins").as_deref() == Some("30 bins")
        },
    );

    // Run 3 (new schema with ISO date strings): auto-detection runs once rows arrive -> Line.
    app.click(cx, "run");
    app.wait_for(cx, "result-chart-line");
}

fn select_prefixed(app: &TestApp, cx: &mut TestAppContext, id: &str, query: &str, expected: &str) {
    app.update(cx, |window, cx| {
        window.within(id.to_owned()).click("input", cx);
    });
    app.settle(cx);
    app.update(cx, |window, cx| window.input(query, cx));
    app.settle(cx);
    app.press(cx, "enter");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert_eq!(
            value(window, id.to_owned()).as_deref(),
            Some(expected),
            "expected {id} to show {expected:?}"
        );
    });
}

#[gpui_kit::test]
fn result_chart_handles_duplicate_column_names_row_count_and_narrow_overflow(
    cx: &mut TestAppContext,
) {
    let server = Server::new(
        false,
        vec![
            done(),
            Reply::page(json!({
                "id": "q-dup-1",
                "columns": [
                    { "name": "grp", "type": "varchar" },
                    { "name": "grp", "type": "varchar" },
                    { "name": "Row count", "type": "double" }
                ],
                "data": [
                    ["east", "alpha", 10.0],
                    ["west", "beta", 25.0]
                ],
                "stats": { "state": "FINISHED" }
            })),
            // Rerun with an unrelated column appended: must preserve `grp (#2)` selection.
            Reply::page(json!({
                "id": "q-dup-2",
                "columns": [
                    { "name": "grp", "type": "varchar" },
                    { "name": "grp", "type": "varchar" },
                    { "name": "Row count", "type": "double" },
                    { "name": "extra", "type": "varchar" }
                ],
                "data": [
                    ["east", "alpha", 10.0, "x"],
                    ["west", "beta", 25.0, "y"]
                ],
                "stats": { "state": "FINISHED" }
            })),
        ],
    );
    let credentials = MemoryCredentials::default();
    credentials.set_password(server.profile.id, "").unwrap();
    let workspace = Workspace {
        profiles: vec![server.profile.clone()],
        tabs: vec![SavedTab {
            sql: "SELECT grp, grp, row_count AS \"Row count\" FROM stats".into(),
            ..SavedTab::new(1, Some(server.profile.id))
        }],
        ..Workspace::default()
    };
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_until(
        cx,
        "duplicate schema rows",
        Duration::from_secs(10),
        |window, _| cell(window, 0, 1).is_some(),
    );

    app.click(cx, "toggle-chart");
    app.wait_for(cx, "result-chart-bar");

    // Duplicate column names are disambiguated in X picker and selectable independently.
    select_prefixed(&app, cx, "chart-x-select", "grp (#2)", "X: grp (#2)");
    // Synthetic "Row count" hides the aggregation picker; the SQL column named
    // "Row count" keeps it visible.
    select_prefixed(&app, cx, "chart-y-select", "Row count", "Y: Row count");
    app.wait_gone(cx, "chart-agg-select");
    select_prefixed(
        &app,
        cx,
        "chart-y-select",
        "Row count (column)",
        "Y: Row count (column)",
    );
    app.wait_for(cx, "chart-agg-select");
    app.update(cx, |window, _| {
        assert!(window.try_find("result-chart-bar").is_some());
    });

    // Rerun with an extra column appended: must preserve `grp (#2)` rather than
    // jumping back to the first `grp` column.
    app.click(cx, "run");
    app.wait_until(
        cx,
        "rerun preserves duplicate occurrence",
        Duration::from_secs(10),
        |window, _| {
            value(window, "chart-x-select".to_owned()).as_deref() == Some("X: grp (#2)")
                && window.try_find("result-chart-bar").is_some()
        },
    );

    // Narrow window (~300px center pane with sidebar open): chart controls switch
    // to overflow tier (`chart-kind-menu`) and keep X/Y/Agg + `chart-summary-info`
    // disclosure completely inside bounds.
    cx.simulate_window_resize(app.window, size(px(540.), px(650.)));
    app.settle(cx);
    app.update(cx, |window, _| {
        let bar = window.find("result-chart-controls").bounds();
        let kind_menu = window.find("chart-kind-menu").bounds();
        let x_sel = window.find("chart-x-select").bounds();
        let y_sel = window.find("chart-y-select").bounds();
        let agg_sel = window.find("chart-agg-select").bounds();
        let info = window.find("chart-summary-info").bounds();
        assert!(kind_menu.right() <= x_sel.left() + px(1.));
        assert!(x_sel.right() <= bar.right() + px(1.));
        assert!(y_sel.right() <= bar.right() + px(1.));
        assert!(agg_sel.right() <= bar.right() + px(1.));
        assert!(info.right() <= bar.right() + px(1.));
        assert!(window.try_find("result-chart-summary").is_none());
    });
    // Clicking the info button reveals the full summary disclosure in a popover.
    app.click(cx, "chart-summary-info");
    app.wait_for(cx, "chart-summary-popover-content");
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "chart-rows-detail").as_deref(),
            Some("Rows: 2")
        );
    });
    app.press(cx, "escape");
    app.settle(cx);

    // Switch back to table view at a very narrow width -> overflow menu exposes actions.
    app.click(cx, "toggle-chart");
    app.wait_gone(cx, "result-chart-view");
    cx.simulate_window_resize(app.window, size(px(400.), px(650.)));
    app.settle(cx);
    app.wait_for(cx, "result-more-actions");
    app.click(cx, "result-more-actions");
    app.wait_for(cx, "popup-menu");
    app.choose(cx, "popup-menu", "Show chart");
    app.wait_for(cx, "result-chart-view");
}

#[gpui_kit::test]
fn result_chart_rebuilds_after_same_shape_rerun_while_hidden_and_keeps_keyboard_tab_focus(
    cx: &mut TestAppContext,
) {
    let server = Server::new(
        false,
        vec![
            done(),
            // Run 1: two distinct values -> Histogram with 5 bins ("2 values" and "5 bins").
            Reply::page(json!({
                "id": "q-stale-1",
                "columns": [{ "name": "n", "type": "double" }],
                "data": [[10.0], [20.0]],
                "stats": { "state": "FINISHED" }
            })),
            // Run 2: SAME schema and SAME row count (2 rows), different constant values ->
            // Histogram must rebuild to 1 bin ("2 values" and "1 bin") when reopened.
            Reply::page(json!({
                "id": "q-stale-2",
                "columns": [{ "name": "n", "type": "double" }],
                "data": [[10.0], [10.0]],
                "stats": { "state": "FINISHED" }
            })),
            // Run 3 (after pinning Result 1): opens Result 2 in table view.
            Reply::page(json!({
                "id": "q-stale-3",
                "columns": [{ "name": "n", "type": "double" }],
                "data": [[42.0]],
                "stats": { "state": "FINISHED" }
            })),
        ],
    );
    let credentials = MemoryCredentials::default();
    credentials.set_password(server.profile.id, "").unwrap();
    let workspace = Workspace {
        profiles: vec![server.profile.clone()],
        tabs: vec![SavedTab {
            sql: "SELECT n FROM metrics".into(),
            ..SavedTab::new(1, Some(server.profile.id))
        }],
        ..Workspace::default()
    };
    let app = TestApp::launch_with(cx, workspace, credentials);

    // Run 1 -> open chart -> 2 values, 5 bins.
    app.click(cx, "run");
    app.wait_until(cx, "run 1 rows", Duration::from_secs(10), |window, _| {
        cell(window, 0, 1).is_some()
    });
    app.click(cx, "toggle-chart");
    app.wait_for(cx, "result-chart-histogram");
    app.update(cx, |window, _| {
        assert_eq!(label(window, "chart-values").as_deref(), Some("2 values"));
        assert_eq!(label(window, "chart-bins").as_deref(), Some("5 bins"));
    });

    // Hide chart, rerun with same schema and row count but different values,
    // then reopen chart -> must rebuild fresh dataset ("2 values" and "1 bin").
    app.click(cx, "toggle-chart");
    app.wait_gone(cx, "result-chart-view");
    app.click(cx, "run");
    app.wait_until(
        cx,
        "run 2 constant rows",
        Duration::from_secs(10),
        |window, _| cell(window, 1, 1).as_deref() == Some("10.0"),
    );
    app.click(cx, "toggle-chart");
    app.wait_for(cx, "result-chart-histogram");
    app.update(cx, |window, _| {
        assert_eq!(label(window, "chart-values").as_deref(), Some("2 values"));
        assert_eq!(label(window, "chart-bins").as_deref(), Some("1 bin"));
        // Chart mode hides the table page range and shows the loaded row count.
        assert!(window.try_find("result-range").is_none());
        assert_eq!(label(window, "result-loaded").as_deref(), Some("2 loaded"));
    });

    // Pin Result 1 (Chart open), run Result 2 (Table view), focus Result 2's
    // table, then step with NextResultTab -> Result 1's chart receives focus
    // directly, and toggling between Table and Chart preserves keyboard focus.
    app.click(cx, "pin-result");
    app.settle(cx);
    app.click(cx, "run");
    app.wait_for(cx, "result-tab-2");
    // Completion reselects Result 2 even if we have already switched to Result 1.
    app.wait_status(cx, "Complete");
    app.update(cx, |window, cx| {
        let cell_el = find_in(window, ("row", 0usize), ("cell", 1usize)).unwrap();
        pointer_click(window, &cell_el, gpui_kit::MouseButton::Left, cx);
    });
    app.settle(cx);
    app.dispatch(cx, qrow::ui::NextResultTab);
    app.wait_for(cx, "result-chart-view");
    app.update(cx, |window, _| {
        assert_eq!(window.find("result-chart-view").focused(), Some(true));
    });
    // Toggling from a focused Chart to Table and back to Chart preserves focus.
    app.dispatch(cx, qrow::ui::ToggleChart);
    app.wait_gone(cx, "result-chart-view");
    app.dispatch(cx, qrow::ui::ToggleChart);
    app.wait_for(cx, "result-chart-view");
    app.update(cx, |window, _| {
        assert_eq!(window.find("result-chart-view").focused(), Some(true));
    });
    app.dispatch(cx, qrow::ui::NextResultTab);
    app.wait_gone(cx, "result-chart-view");
}

#[gpui_kit::test]
fn chart_labels_follow_the_chart_font_size_setting(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.click(cx, "toggle-chart");
    app.wait_for(cx, "result-chart-y-axis");
    let width = |app: &TestApp, cx: &mut TestAppContext| {
        app.update(cx, |window, _| {
            f32::from(bounds_of(window, "result-chart-y-axis").size.width)
        })
    };
    let before = width(&app, cx);
    // The gutter is as wide as its labels: short labels such as "6.1M" leave
    // no empty band at the left of the chart.
    assert!(before > 10. && before < 32., "Y axis is {before} px wide");

    app.dispatch(cx, qrow::ui::OpenSettings);
    app.fill_labelled(cx, "Search...", "chart");
    app.wait_for(cx, "setting-chart-font-size");
    for size in 11..=14 {
        app.step(
            cx,
            "setting-chart-font-size",
            "increment",
            &size.to_string(),
        );
    }
    app.press(cx, "secondary-w");
    app.wait_gone(cx, "settings-content");

    // The open chart takes the new size: its Y-axis labels need more room.
    app.wait_until(
        cx,
        "a wider Y axis",
        Duration::from_secs(10),
        |window, _| f32::from(bounds_of(window, "result-chart-y-axis").size.width) > before,
    );
}

#[gpui_kit::test]
fn hovering_a_line_chart_marks_the_point_with_a_halo_only(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.click(cx, "toggle-chart");
    app.wait_for(cx, "result-chart-line");
    app.hover(cx, "result-chart-line");
    app.wait_for(cx, "chart-hover-halo");
    app.update(cx, |window, _| {
        assert!(window.try_find("chart-hover-dot").is_none());
        // The crosshair goes through the center of the halo.
        let halo = bounds_of(window, "chart-hover-halo");
        let line = bounds_of(window, "chart-cross-line-vertical");
        let center =
            |b: gpui_kit::Bounds<gpui_kit::Pixels>| f32::from(b.origin.x + b.size.width / 2.);
        assert!(
            (center(line) - center(halo)).abs() < 0.01,
            "crosshair {line:?} is not centered on the halo {halo:?}"
        );
    });
}
