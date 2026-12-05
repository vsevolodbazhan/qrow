//! Cell Value Inspector drawer: opening from toolbar, double-click, and context
//! menu, JSON and nested formatting, Raw/Formatted and Wrap toggles, copy,
//! row navigation, live selection sync, and Escape dismissal.
use crate::support::trino_protocol::{Reply, Server, done};
use crate::support::*;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    ClipboardItem, InputEvent as _, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    TestAppContext,
};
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

fn click_cell(app: &TestApp, cx: &mut TestAppContext, row: usize, column: usize) {
    app.update(cx, |window, cx| {
        let element = find_in(window, ("row", row), ("cell", column))
            .unwrap_or_else(|| panic!("No cell at row {row}, column {column}"));
        pointer_click(window, &element, MouseButton::Left, cx);
    });
    app.settle(cx);
}

fn double_click_cell(app: &TestApp, cx: &mut TestAppContext, row: usize, column: usize) {
    app.update(cx, |window, cx| {
        let element = find_in(window, ("row", row), ("cell", column))
            .unwrap_or_else(|| panic!("No cell at row {row}, column {column}"));
        let position = element.bounds().center();
        for click_count in [1, 2] {
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count,
                }
                .to_platform_input(),
                cx,
            );
        }
    });
    app.settle(cx);
}

fn copied(cx: &mut TestAppContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|item| item.text())
}

#[gpui_kit::test]
fn cell_inspector_opens_from_toolbar_syncs_selection_and_steps_rows(cx: &mut TestAppContext) {
    let app = demo(cx);

    // Before selecting a cell, clicking Inspect cell does not open the drawer.
    app.click(cx, "inspect-cell");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert!(window.try_find("cell-inspector").is_none());
    });

    // Select row 1, col 1 (route = "BKK → SIN") and open via toolbar button.
    click_cell(&app, cx, 0, 1);
    app.click(cx, "inspect-cell");
    app.wait_for(cx, "cell-inspector");

    app.update(cx, |window, _| {
        assert!(window.try_find("cell-inspector-content").is_some());
        assert_eq!(
            label(window, "cell-inspector-format").as_deref(),
            Some("Text")
        );
    });

    // Previous row on row 1 stays on row 1.
    app.click(cx, "cell-inspector-prev-row");
    app.settle(cx);
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    assert_eq!(copied(cx).as_deref(), Some("BKK → SIN"));

    // Clicking a NULL cell (row 0, col 2 = carrier) live-updates the open drawer.
    click_cell(&app, cx, 0, 2);
    app.wait_for(cx, "cell-inspector-null");
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "cell-inspector-format").as_deref(),
            Some("NULL")
        );
    });
    // Copy is disabled for NULL cells, leaving clipboard unchanged.
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    assert_eq!(copied(cx).as_deref(), Some("unchanged"));

    // Stepping to next row updates the inspector to row 2 ("British Airways").
    app.click(cx, "cell-inspector-next-row");
    app.wait_for(cx, "cell-inspector-content");
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    assert_eq!(copied(cx).as_deref(), Some("British Airways"));

    // Escape closes the sheet.
    app.press(cx, "escape");
    app.wait_gone(cx, "cell-inspector");
}

#[gpui_kit::test]
fn cell_inspector_opens_from_double_click_and_context_menu(cx: &mut TestAppContext) {
    let app = demo(cx);

    // Double-click opens the drawer directly.
    double_click_cell(&app, cx, 1, 1);
    app.wait_for(cx, "cell-inspector");
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    assert_eq!(copied(cx).as_deref(), Some("LHR → JFK"));

    app.press(cx, "escape");
    app.wait_gone(cx, "cell-inspector");

    // Right-click context menu opens it via "Inspect cell…".
    app.update(cx, |window, cx| {
        let element = find_in(window, ("row", 2usize), ("cell", 1usize)).unwrap();
        pointer_click(window, &element, MouseButton::Right, cx);
    });
    app.wait_for(cx, "popup-menu");
    app.choose(cx, "popup-menu", "Inspect cell…");
    app.wait_for(cx, "cell-inspector");
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    assert_eq!(copied(cx).as_deref(), Some("HEL → ARN"));
}

#[gpui_kit::test]
fn cell_inspector_formats_json_nested_and_empty_cells(cx: &mut TestAppContext) {
    let raw_json = r#"{"b":2,"a":[1,3]}"#;
    let raw_struct = "{id=42, tags=[alpha, beta]}";
    let server = Server::new(
        false,
        vec![
            done(),
            Reply::page(json!({
                "id": "q-inspect",
                "columns": [
                    { "name": "payload", "type": "json" },
                    { "name": "nested", "type": "varchar" },
                    { "name": "note", "type": "varchar" }
                ],
                "data": [
                    [raw_json, raw_struct, "Привет мир\nline 2"],
                    [null, "", "plain"]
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
            sql: "SELECT payload, nested, note FROM events".into(),
            ..SavedTab::new(1, Some(server.profile.id))
        }],
        ..Workspace::default()
    };
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_until(cx, "query rows", Duration::from_secs(10), |window, _| {
        cell(window, 0, 1).is_some()
    });

    // Inspect JSON cell -> pretty-printed by default, Formatted/Raw toggles work.
    double_click_cell(&app, cx, 0, 1);
    app.wait_for(cx, "cell-inspector");
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "cell-inspector-format").as_deref(),
            Some("JSON")
        );
        assert!(window.try_find("cell-inspector-mode-formatted").is_some());
        assert!(window.try_find("cell-inspector-mode-raw").is_some());
        assert_eq!(
            label(window, "cell-inspector-wrap").as_deref(),
            Some("Wrap lines")
        );
    });
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    let formatted_copy = copied(cx).unwrap();
    assert!(
        formatted_copy.contains('\n'),
        "expected pretty JSON: {formatted_copy}"
    );
    assert!(formatted_copy.contains("\"b\": 2"));

    // Switch to Raw mode and verify Copy copies raw compact JSON.
    app.click(cx, "cell-inspector-mode-raw");
    app.settle(cx);
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    assert_eq!(copied(cx).as_deref(), Some(raw_json));

    // Toggle line wrap.
    app.click(cx, "cell-inspector-wrap");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "cell-inspector-wrap").as_deref(),
            Some("Disable line wrap")
        );
    });

    // Click Spark-style nested cell -> formatted as Nested.
    click_cell(&app, cx, 0, 2);
    app.settle(cx);
    app.click(cx, "cell-inspector-mode-formatted");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "cell-inspector-format").as_deref(),
            Some("Nested")
        );
    });
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    assert_eq!(
        copied(cx).as_deref(),
        Some("{\n  id = 42,\n  tags = [\n    alpha,\n    beta\n  ]\n}")
    );

    // Click empty string cell (row 1, col 2) -> empty string state.
    click_cell(&app, cx, 1, 2);
    app.wait_for(cx, "cell-inspector-empty-string");
}
