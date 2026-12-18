//! Cell Value Inspector drawer: opening from toolbar, double-click, and context
//! menu, JSON and nested formatting, Raw/Formatted and Wrap toggles, copy,
//! row navigation, live selection sync, and Escape dismissal.
use crate::support::trino_protocol::{Reply, Server, done};
use crate::support::*;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    ClipboardItem, InputEvent as _, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, TestAppContext, Window, px,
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

    app.update(cx, |window, cx| {
        assert!(window.try_find("cell-inspector-content").is_some());
        assert!(
            gpui_kit::base::active_focus_trap(window, cx).is_none(),
            "non-modal Cell Value Inspector must not trap keyboard focus"
        );
        // Plain text has nothing to format, so there is no Formatted/Raw switch.
        assert!(window.try_find("cell-inspector-mode-formatted").is_none());
        assert_eq!(
            label(window, "cell-inspector-row-label").as_deref(),
            Some("Row 1 of 2,250")
        );
        assert_eq!(
            label(window, "cell-inspector-size").as_deref(),
            Some("11 B, 9 chars")
        );
        // A short value has no toolbar row: Copy is in the top-right corner
        // of the value, and Wrap is hidden because the line fits.
        let content = window.find("cell-inspector-content").bounds();
        let copy = window.find("cell-inspector-copy").bounds();
        assert!(content.contains(&copy.origin), "{copy:?} {content:?}");
        assert!(content.top() + gpui_kit::px(12.) > copy.top(), "{copy:?}");
        assert!(window.try_find("cell-inspector-wrap").is_none());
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
            label(window, "cell-inspector-null").as_deref(),
            Some("NULL. This cell has no value.")
        );
        // A NULL has nothing to copy, wrap, or measure.
        assert!(window.try_find("cell-inspector-actions").is_none());
        assert!(window.try_find("cell-inspector-copy").is_none());
        assert!(window.try_find("cell-inspector-footer").is_none());
    });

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
    let raw_json = r#"{"b":2,"a":[1,3],"note":"A long line that does not fit into the sheet, so the inspector shows the Wrap button next to Copy."}"#;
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
                    [null, "", "plain"],
                    ["plain text", "x", "y"]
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
    // Keep the nested cell visible beside the inspector when JSON reaches the width cap.
    cx.simulate_window_resize(app.window, gpui_kit::size(px(1600.), px(800.)));
    app.settle(cx);
    app.click(cx, "run");
    app.wait_until(cx, "query rows", Duration::from_secs(10), |window, _| {
        cell(window, 0, 1).is_some()
    });

    // Inspect JSON cell -> pretty-printed by default, Formatted/Raw toggles work.
    double_click_cell(&app, cx, 0, 1);
    app.wait_for(cx, "cell-inspector");
    app.update(cx, |window, _| {
        // The formatted view is named after the detected format.
        assert_eq!(
            label(window, "cell-inspector-mode-formatted").as_deref(),
            Some("JSON")
        );
        assert!(window.try_find("cell-inspector-mode-raw").is_some());
        // The tab with the icon has less space before its content than the
        // text-only tab, because the icon has ink space of its own.
        let lead = |window: &mut Window, tab: usize, content: &'static str| {
            let tab = window.within("cell-inspector-mode").find(tab).bounds();
            window.find(content).bounds().left() - tab.left()
        };
        // The JSON / Raw toggle is in the footer, next to the size tags.
        let footer = window.find("cell-inspector-footer").bounds();
        let toggle = window.find("cell-inspector-mode-formatted").bounds();
        assert!(footer.contains(&toggle.center()), "{toggle:?} {footer:?}");
        let icon_lead = lead(window, 0, "cell-inspector-mode-formatted-content");
        let text_lead = lead(window, 1, "cell-inspector-mode-raw");
        assert_eq!(text_lead - icon_lead, px(3.));
        // The labels have about the vertical space of the size tags.
        let raw_tab = window.within("cell-inspector-mode").find(1).bounds();
        let raw = window.find("cell-inspector-mode-raw").bounds();
        assert!(raw.top() - raw_tab.top() >= px(4.), "{raw:?} {raw_tab:?}");
        assert!(
            raw_tab.bottom() - raw.bottom() >= px(4.),
            "{raw:?} {raw_tab:?}"
        );
        // Lines wrap by default.
        assert_eq!(
            label(window, "cell-inspector-wrap").as_deref(),
            Some("Disable line wrap")
        );
    });
    // The footer keeps its height with and without the JSON / Raw toggle,
    // so the value area does not move when rows change. Row 3 holds plain
    // text in the same column.
    let footer_height =
        |window: &mut Window| window.find("cell-inspector-footer").bounds().size.height;
    let with_toggle = app.update(cx, |window, _| footer_height(window));
    app.click(cx, "cell-inspector-next-row");
    app.settle(cx);
    app.click(cx, "cell-inspector-next-row");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "cell-inspector-row-label").as_deref(),
            Some("Row 3 of 3")
        );
        assert!(window.try_find("cell-inspector-mode-formatted").is_none());
        assert_eq!(footer_height(window), with_toggle);
    });
    app.click(cx, "cell-inspector-prev-row");
    app.settle(cx);
    app.click(cx, "cell-inspector-prev-row");
    app.wait_for(cx, "cell-inspector-mode-formatted");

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

    // The mode tabs are in the Tab order, and Enter selects the focused one.
    // A pointer press did not focus the Raw tab.
    let mode_tab = |window: &mut Window, ix: usize| {
        window.within("cell-inspector-mode").find(ix).focused() == Some(true)
    };
    app.update(cx, |window, _| assert!(!mode_tab(window, 1)));
    let mut presses = 0;
    while !app.update(cx, |window, _| mode_tab(window, 0)) {
        presses += 1;
        assert!(presses <= 10, "Tab did not reach the formatted mode tab");
        app.press(cx, "tab");
        app.settle(cx);
    }
    // A keyboard click needs the key down and the key up.
    app.update(cx, |window, cx| {
        let keystroke = Keystroke::parse("enter").unwrap();
        window.dispatch_event(
            KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
    });
    app.settle(cx);
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    assert!(copied(cx).unwrap().contains("\"b\": 2"));
    app.click(cx, "cell-inspector-mode-raw");
    app.settle(cx);

    // Toggle line wrap.
    app.click(cx, "cell-inspector-wrap");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "cell-inspector-wrap").as_deref(),
            Some("Wrap lines")
        );
    });

    // Click Spark-style nested cell -> formatted as Nested.
    click_cell(&app, cx, 0, 2);
    app.settle(cx);
    app.click(cx, "cell-inspector-mode-formatted");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "cell-inspector-mode-formatted").as_deref(),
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

#[gpui_kit::test]
fn cell_inspector_allows_drag_selection_and_right_clicks_exact_cell_inside_selection(
    cx: &mut TestAppContext,
) {
    let app = demo(cx);

    // Open inspector on row 0, col 1.
    click_cell(&app, cx, 0, 1);
    app.click(cx, "inspect-cell");
    app.wait_for(cx, "cell-inspector");

    // Drag across (1, 1) -> (2, 2) while the non-modal inspector stays open,
    // advancing time past the 16ms drag-scroll timer tick so a modal check
    // would cancel the drag if broken.
    let (start_pos, end_pos) = app.update(cx, |window, _| {
        let start = find_in(window, ("row", 1usize), ("cell", 1usize))
            .unwrap()
            .bounds()
            .center();
        let end = find_in(window, ("row", 2usize), ("cell", 2usize))
            .unwrap()
            .bounds()
            .center();
        (start, end)
    });
    app.update(cx, |window, cx| {
        window.activate_window();
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Left,
                position: start_pos,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        assert!(
            window.captured_hitbox().is_some(),
            "result drag must capture pointer while non-modal inspector is open"
        );
        window.render_frame(cx);
    });
    // Advance past two 16ms timer ticks before moving pointer.
    cx.background_executor
        .advance_clock(Duration::from_millis(40));
    cx.run_until_parked();
    app.update(cx, |window, cx| {
        assert!(
            window.captured_hitbox().is_some(),
            "non-modal inspector must not cancel an active grid drag on timer ticks"
        );
        window.dispatch_event(
            MouseMoveEvent {
                position: end_pos,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            MouseUpEvent {
                button: MouseButton::Left,
                position: end_pos,
                modifiers: Modifiers::default(),
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    app.settle(cx);

    // Copy the dragged 2x2 range to verify drag selection succeeded.
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.press(cx, "secondary-c");
    app.settle(cx);
    let range_copy = copied(cx).unwrap();
    assert!(
        range_copy.contains("LHR → JFK") && range_copy.contains("HEL → ARN"),
        "expected 2x2 drag range while inspector is open, got: {range_copy:?}"
    );

    // Right-clicking (1, 1) inside the 2x2 selection (whose focus is (2, 2))
    // must inspect (1, 1) ("LHR → JFK"), not (2, 2).
    app.update(cx, |window, cx| {
        let element = find_in(window, ("row", 1usize), ("cell", 1usize)).unwrap();
        pointer_click(window, &element, MouseButton::Right, cx);
    });
    app.wait_for(cx, "popup-menu");
    app.choose(cx, "popup-menu", "Inspect cell…");
    app.settle(cx);
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    assert_eq!(copied(cx).as_deref(), Some("LHR → JFK"));
}

#[gpui_kit::test]
fn cell_inspector_handles_tree_escape_tab_switch_and_workspace_switch(cx: &mut TestAppContext) {
    let page = || {
        Reply::page(json!({
            "id": "q-lifecycle",
            "columns": [{ "name": "city", "type": "varchar" }],
            "data": [["Bangkok"], ["Helsinki"]],
            "stats": { "state": "FINISHED" }
        }))
    };
    let server = Server::new(false, vec![done(), page(), done(), page()]);
    let profile_id = server.profile.id;
    let credentials = MemoryCredentials::default();
    credentials.set_password(profile_id, "").unwrap();
    let workspace = Workspace {
        profiles: vec![server.profile.clone()],
        tabs: vec![
            SavedTab {
                sql: "SELECT city FROM hubs".into(),
                ..SavedTab::new(1, Some(profile_id))
            },
            SavedTab {
                sql: "SELECT city FROM hubs".into(),
                ..SavedTab::new(2, Some(profile_id))
            },
        ],
        ..Workspace::default()
    };
    let dir = tempfile::tempdir().unwrap();
    qrow::storage::WorkspaceFile::acquire(dir.path().join("workspace.json"))
        .unwrap()
        .save(&workspace)
        .unwrap();
    let app = TestApp::launch_store(cx, dir, credentials);
    app.click(cx, "run");
    app.wait_until(cx, "tab 1 rows", Duration::from_secs(10), |window, _| {
        cell(window, 0, 1).is_some()
    });

    // Inspect a cell, then focus the catalog tree and press Escape.
    double_click_cell(&app, cx, 0, 1);
    app.wait_for(cx, "cell-inspector");
    app.click(cx, connection_row(profile_id));
    app.settle(cx);
    app.press(cx, "escape");
    app.wait_gone(cx, "cell-inspector");

    // Re-open inspector, then switch to Query 2 (without selection) -> inspector
    // syncs to "Cell unavailable" rather than leaking tab 1's cell.
    double_click_cell(&app, cx, 0, 1);
    app.wait_for(cx, "cell-inspector");
    app.click_labelled(cx, "Query 2");
    app.wait_for(cx, "cell-inspector-empty");

    // Switch back to Query 1 (still has cell (0, 1) selected) -> restores value.
    app.click_labelled(cx, "Query 1");
    app.wait_for(cx, "cell-inspector-content");

    // Closing Query 1 updates the inspector to "Cell unavailable".
    app.press(cx, "secondary-w");
    app.wait_for(cx, "cell-inspector-empty");

    // Run a query on the remaining tab, inspect a cell, then switch workspace ->
    // inspector closes completely.
    app.click(cx, "run");
    app.wait_until(cx, "tab 2 rows", Duration::from_secs(10), |window, _| {
        cell(window, 0, 1).is_some()
    });
    double_click_cell(&app, cx, 0, 1);
    app.wait_for(cx, "cell-inspector-content");
    app.click(cx, connection_row(profile_id));
    app.settle(cx);
    app.dispatch(cx, qrow::ui::NewWorkspace);
    app.wait_for(cx, "workspace-name-input");
    app.fill(cx, "workspace-name-input", "Second");
    app.click(cx, "submit-workspace-name");
    app.wait_gone(cx, "cell-inspector");
}

#[gpui_kit::test]
fn cell_inspector_truncates_long_type_header_and_syncs_on_keyboard_result_tab_switch(
    cx: &mut TestAppContext,
) {
    let long_type = "STRUCT<id:BIGINT,user:STRUCT<first_name:STRING,last_name:STRING,email:STRING,preferences:MAP<STRING,ARRAY<STRING>>>,tags:ARRAY<STRING>,created_at:TIMESTAMP>";
    let server = Server::new(
        false,
        vec![
            done(),
            Reply::page(json!({
                "id": "q-long-type-1",
                "columns": [{ "name": "event_payload", "type": long_type }],
                "data": [["{id=1, tags=[a, b]}"]],
                "stats": { "state": "FINISHED" }
            })),
            Reply::page(json!({
                "id": "q-long-type-2",
                "columns": [{ "name": "other", "type": "varchar" }],
                "data": [["second-result"]],
                "stats": { "state": "FINISHED" }
            })),
        ],
    );
    let credentials = MemoryCredentials::default();
    credentials.set_password(server.profile.id, "").unwrap();
    let workspace = Workspace {
        profiles: vec![server.profile.clone()],
        tabs: vec![SavedTab {
            sql: "SELECT event_payload FROM events".into(),
            ..SavedTab::new(1, Some(server.profile.id))
        }],
        ..Workspace::default()
    };
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_until(cx, "result 1", Duration::from_secs(10), |window, _| {
        cell(window, 0, 1).is_some()
    });

    // Pin Result 1 before opening the right-side inspector sheet (which covers
    // the right side of the result toolbar), then inspect the long STRUCT<...>
    // column and verify the header stays inside the sheet.
    app.click(cx, "pin-result");
    app.settle(cx);
    double_click_cell(&app, cx, 0, 1);
    app.wait_for(cx, "cell-inspector");
    app.update(cx, |window, _| {
        let sheet = window.find("sheet-content").bounds();
        let title = window.find("cell-inspector-title").bounds();
        let dtype = window.find("cell-inspector-type").bounds();
        let row_lbl = window.find("cell-inspector-row-label").bounds();
        let next_btn = window.find("cell-inspector-next-row").bounds();
        let close_btn = window.within("sheet-content").find("close").bounds();
        assert!(title.size.width > gpui_kit::px(20.));
        assert!(dtype.right() <= row_lbl.left() + gpui_kit::px(1.));
        assert!(row_lbl.right() <= next_btn.left() + gpui_kit::px(1.));
        assert!(next_btn.right() <= close_btn.left() + gpui_kit::px(1.));
        assert!(close_btn.right() <= sheet.right() + gpui_kit::px(1.));
    });

    // The cut type shows in full in a tooltip, which stays in the window.
    app.hover(cx, "cell-inspector-type");
    cx.executor().advance_clock(Duration::from_millis(800));
    app.wait_for(cx, "tooltip");
    app.update(cx, |window, _| {
        let tooltip = window.find("tooltip").bounds();
        assert!(
            tooltip.right() <= window.viewport_size().width,
            "{tooltip:?}"
        );
        // The type wraps inside the tooltip instead of running past it.
        let text = window.find("tooltip-content").bounds();
        assert!(text.right() <= tooltip.right(), "{text:?} {tooltip:?}");
    });
    // The name fits, so it has no tooltip.
    app.hover(cx, "cell-inspector-title");
    cx.executor().advance_clock(Duration::from_millis(800));
    app.wait_gone(cx, "tooltip");

    // Run Result 2 (which has no selection yet), wait for its rows to land,
    // then step result tabs via keyboard action (NextResultTab) and verify the
    // inspector syncs.
    app.click(cx, "run");
    app.wait_for(cx, "result-tab-2");
    app.wait_until(cx, "result 2 rows", Duration::from_secs(10), |window, _| {
        cell(window, 0, 1).as_deref() == Some("second-result")
    });
    app.wait_for(cx, "cell-inspector-empty");

    // Step back to Result 1 via keyboard NextResultTab -> restores Result 1's selected cell.
    app.click(cx, connection_row(server.profile.id));
    app.settle(cx);
    app.dispatch(cx, qrow::ui::NextResultTab);
    app.wait_for(cx, "cell-inspector-content");
    // Step again to Result 2 -> returns to unavailable state.
    app.dispatch(cx, qrow::ui::NextResultTab);
    app.wait_for(cx, "cell-inspector-empty");
}

#[gpui_kit::test]
fn cell_inspector_handles_multi_page_stream_and_steps_into_appended_rows(cx: &mut TestAppContext) {
    // Two Trino pages stream into `Results` via `{origin}` `nextUri`; opening the
    // Cell Value Inspector on row 0 renders cleanly and steps into the appended rows.
    let long_single_line = format!("{}-END-5000", "x".repeat(5_000));
    let server = Server::new(
        false,
        vec![
            done(),
            Reply::page(json!({
                "id": "q-stream-1",
                "nextUri": "{origin}/v1/statement/next/1",
                "columns": [{ "name": "body", "type": "varchar" }],
                "data": [[format!("row-0\n{}", "line\n".repeat(40))]],
                "stats": { "state": "RUNNING" }
            })),
            Reply::page(json!({
                "id": "q-stream-1",
                "columns": [{ "name": "body", "type": "varchar" }],
                "data": [[long_single_line]],
                "stats": { "state": "FINISHED" }
            })),
        ],
    );
    let credentials = MemoryCredentials::default();
    credentials.set_password(server.profile.id, "").unwrap();
    let workspace = Workspace {
        profiles: vec![server.profile.clone()],
        tabs: vec![SavedTab {
            sql: "SELECT body FROM stream".into(),
            ..SavedTab::new(1, Some(server.profile.id))
        }],
        ..Workspace::default()
    };
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_until(cx, "streamed rows", Duration::from_secs(10), |window, _| {
        cell(window, 1, 1).is_some()
    });

    // Open inspector on row 0, verify accessible labels and content, then step
    // to row 1 from the second page (5,000+ chars on one line) and verify the
    // full accessible label is preserved without truncation.
    double_click_cell(&app, cx, 0, 1);
    app.wait_for(cx, "cell-inspector-content");
    app.update(cx, |window, _| {
        assert_eq!(window.find("cell-inspector-title").label(), Some("body"));
        assert!(
            window
                .find("cell-inspector-row-label")
                .label()
                .is_some_and(|label| label.starts_with("Row 1 of "))
        );
        assert_eq!(
            window.within("sheet-content").find("close").label(),
            Some("Close cell inspector")
        );
        assert!(
            window
                .find(("cell-inspector-row", 0usize))
                .label()
                .is_some_and(|text| text.starts_with("row-0\n"))
        );
    });
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    assert!(copied(cx).unwrap().starts_with("row-0\n"));

    app.click(cx, "cell-inspector-next-row");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert!(
            window
                .find("cell-inspector-row-label")
                .label()
                .is_some_and(|label| label.starts_with("Row 2 of "))
        );
        let row_el = window.find(("cell-inspector-row", 0usize));
        let row_text = row_el.label().unwrap();
        assert!(row_text.len() > 5_000);
        assert!(row_text.ends_with("-END-5000"));
    });
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    assert!(copied(cx).unwrap().ends_with("-END-5000"));

    // Close inspector, open a modal dialog, and verify InspectCell is ignored
    // while the dialog is open.
    app.click_labelled(cx, "Close cell inspector");
    app.wait_gone(cx, "cell-inspector");
    app.click(cx, "export-results");
    app.wait_for(cx, "export-save");
    app.dispatch(cx, qrow::ui::InspectCell);
    app.settle(cx);
    app.update(cx, |window, _| {
        assert!(window.try_find("cell-inspector").is_none());
    });
}

#[gpui_kit::test]
fn cell_inspector_steps_rows_with_arrow_keys_and_shows_the_keys(cx: &mut TestAppContext) {
    let app = demo(cx);
    click_cell(&app, cx, 0, 1);
    app.click(cx, "inspect-cell");
    app.wait_for(cx, "cell-inspector-footer");

    // The footer names the keys of Previous and Next Inspected Row, as the
    // Command Palette footer does.
    let keys = |keys: &str| Kbd::format(&Keystroke::parse(keys).unwrap());
    let row_keys = format!("{}, {}: Row", keys("up"), keys("down"));
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "cell-inspector-row-keys").as_deref(),
            Some(row_keys.as_str())
        );
        assert_eq!(
            label(window, "cell-inspector-close-keys").as_deref(),
            Some("Esc: Close")
        );
        // A short name such as `route` keeps its own width, so the type tag
        // follows it closely. The header once gave each name at least 48 px.
        let title = window.find("cell-inspector-title").bounds();
        assert!(title.size.width < gpui_kit::px(47.), "{title:?}");
        // Copy lines up under the close button of the header.
        let close = window.within("sheet-content").find("close").bounds();
        let copy = window.find("cell-inspector-copy").bounds();
        assert!(
            (copy.right() - close.right()).abs() < gpui_kit::px(0.5),
            "{copy:?} {close:?}"
        );
    });

    // The sheet has focus after it opens, so the arrow keys step rows there.
    app.press(cx, "down");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "cell-inspector-row-label").as_deref(),
            Some("Row 2 of 2,250")
        );
    });
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.click(cx, "cell-inspector-copy");
    app.settle(cx);
    assert_eq!(copied(cx).as_deref(), Some("LHR → JFK"));

    app.press(cx, "up");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "cell-inspector-row-label").as_deref(),
            Some("Row 1 of 2,250")
        );
    });
}

#[gpui_kit::test]
fn cell_inspector_shows_wrap_only_when_a_line_does_not_fit(cx: &mut TestAppContext) {
    // 80 characters fit into the widest sheet, but not into the narrowest.
    let line = "abcdefghij".repeat(8);
    let server = Server::new(
        false,
        vec![
            done(),
            Reply::page(json!({
                "id": "q-wrap",
                "columns": [{ "name": "line", "type": "varchar" }],
                "data": [[line]],
                "stats": { "state": "FINISHED" }
            })),
        ],
    );
    let credentials = MemoryCredentials::default();
    credentials.set_password(server.profile.id, "").unwrap();
    let workspace = Workspace {
        profiles: vec![server.profile.clone()],
        tabs: vec![SavedTab {
            sql: "SELECT line FROM events".into(),
            ..SavedTab::new(1, Some(server.profile.id))
        }],
        ..Workspace::default()
    };
    let app = TestApp::launch_with(cx, workspace, credentials);
    cx.simulate_window_resize(app.window, gpui_kit::size(px(1800.), px(800.)));
    app.click(cx, "run");
    app.wait_until(cx, "query rows", Duration::from_secs(10), |window, _| {
        cell(window, 0, 1).is_some()
    });
    double_click_cell(&app, cx, 0, 1);
    app.wait_for(cx, "cell-inspector-copy");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert!(window.try_find("cell-inspector-wrap").is_none());
    });

    // A narrow window makes the line too long, so Wrap shows next to Copy
    // without any other event.
    cx.simulate_window_resize(app.window, gpui_kit::size(px(900.), px(800.)));
    app.settle(cx);
    app.update(cx, |window, _| {
        let wrap = window.find("cell-inspector-wrap").bounds();
        let copy = window.find("cell-inspector-copy").bounds();
        assert!(wrap.right() <= copy.left(), "{wrap:?} {copy:?}");
        assert_eq!(
            label(window, "cell-inspector-wrap").as_deref(),
            Some("Disable line wrap")
        );
    });

    // A wide window again hides it.
    cx.simulate_window_resize(app.window, gpui_kit::size(px(1800.), px(800.)));
    app.settle(cx);
    app.update(cx, |window, _| {
        assert!(window.try_find("cell-inspector-wrap").is_none());
    });
}
