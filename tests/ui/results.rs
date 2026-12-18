//! Range selection and copy in the results table, with the demo result.
//!
//! Demo row `i` has the route `ROUTES[i % 6]`, a null carrier when `i % 7 == 0`
//! and otherwise `CARRIERS[i % 3]`, and `3821 - i` departures.
use crate::support::*;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    ClipboardItem, ElementId, InputEvent, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, ScrollDelta, ScrollWheelEvent, TestAppContext, point, px,
};
use qrow::ui::OpenSettings;
use std::collections::BTreeSet;
use std::time::Duration;

const ROUTES: [&str; 6] = [
    "BKK → SIN",
    "LHR → JFK",
    "HEL → ARN",
    "CDG → FCO",
    "DXB → BKK",
    "NRT → ICN",
];
const CARRIERS: [&str; 3] = ["Finnair", "British Airways", "Singapore Airlines"];

/// The first three result columns of demo row `i`, tab-separated.
fn first_columns(i: usize) -> String {
    let carrier = if i.is_multiple_of(7) {
        "NULL"
    } else {
        CARRIERS[i % 3]
    };
    format!("{}\t{carrier}\t{}", ROUTES[i % 6], 3821 - i)
}

fn shift() -> Modifiers {
    Modifiers {
        shift: true,
        ..Modifiers::default()
    }
}

/// Clicks the cell in page row `row` and table column `column`. Column 0 is
/// the row number column.
fn click_cell(
    app: &TestApp,
    cx: &mut TestAppContext,
    row: usize,
    column: usize,
    button: MouseButton,
    modifiers: Modifiers,
) {
    app.update(cx, |window, cx| {
        let element = find_in(window, ("row", row), ("cell", column))
            .unwrap_or_else(|| panic!("No cell at row {row}, column {column}"));
        pointer_click_with(window, &element, button, modifiers, cx);
    });
    app.settle(cx);
}

fn click_header(app: &TestApp, cx: &mut TestAppContext, column: usize, modifiers: Modifiers) {
    app.update(cx, |window, cx| {
        let element = window.find(("column-header", column));
        pointer_click_with(window, &element, MouseButton::Left, modifiers, cx);
    });
    app.settle(cx);
}

/// Press ⌘C and wait for the Markdown copy, confirming large copies.
fn copy_markdown(app: &TestApp, cx: &mut TestAppContext) -> String {
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.press(cx, "secondary-c");
    wait_clipboard(app, cx)
}

/// Right-click a cell, choose a menu command, and wait for the copy.
fn menu_copy(
    app: &TestApp,
    cx: &mut TestAppContext,
    row: usize,
    column: usize,
    command: &str,
) -> String {
    click_cell(
        app,
        cx,
        row,
        column,
        MouseButton::Right,
        Modifiers::default(),
    );
    app.wait_for(cx, "popup-menu");
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.choose(cx, "popup-menu", command);
    wait_clipboard(app, cx)
}

/// Wait until a background copy replaces "unchanged", confirming large
/// Markdown copies.
fn wait_clipboard(app: &TestApp, cx: &mut TestAppContext) -> String {
    app.wait_until(
        cx,
        "the copied text",
        Duration::from_secs(15),
        |window, cx| {
            if window.try_find("markdown-copy-anyway").is_some() {
                window.click("markdown-copy-anyway", cx);
            }
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .is_some_and(|text| text != "unchanged")
        },
    );
    cx.read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap()
}

/// Read the table cells for selection assertions; separate tests check formatting.
fn copy(app: &TestApp, cx: &mut TestAppContext) -> String {
    cells(&copy_markdown(app, cx))
}

/// The cells of a Markdown table, tab-separated, without the header.
fn cells(markdown: &str) -> String {
    markdown
        .lines()
        .skip(2)
        .map(|line| {
            line.trim_matches('|')
                .split('|')
                .map(str::trim)
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn copy_empty(app: &TestApp, cx: &mut TestAppContext) -> String {
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.press(cx, "secondary-c");
    app.settle(cx);
    cx.read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default()
}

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
fn command_c_copies_pretty_markdown_for_the_selected_cells(cx: &mut TestAppContext) {
    let app = demo(cx);
    click_cell(&app, cx, 1, 1, MouseButton::Left, Modifiers::default());
    click_cell(&app, cx, 2, 2, MouseButton::Left, shift());
    let text = copy_markdown(&app, cx);
    assert_eq!(
        text,
        concat!(
            "| route     | carrier            |\n",
            "| --------- | ------------------ |\n",
            "| LHR → JFK | British Airways    |\n",
            "| HEL → ARN | Singapore Airlines |\n",
        )
    );
}

#[gpui_kit::test]
fn command_c_large_markdown_respects_cancel_and_clipboard_changes(cx: &mut TestAppContext) {
    let app = demo(cx);
    click_cell(&app, cx, 1, 1, MouseButton::Left, Modifiers::default());
    app.press(cx, "secondary-a");
    cx.write_to_clipboard(ClipboardItem::new_string("preserved".into()));
    app.press(cx, "secondary-c");
    app.wait_for(cx, "markdown-copy-anyway");
    app.click(cx, "markdown-copy-cancel");
    app.wait_gone(cx, "markdown-copy-anyway");
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some("preserved")
    );
    app.press(cx, "secondary-c");
    app.wait_for(cx, "markdown-copy-anyway");
    cx.write_to_clipboard(ClipboardItem::new_string("changed".into()));
    app.click(cx, "markdown-copy-anyway");
    app.wait_gone(cx, "markdown-copy-anyway");
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some("changed")
    );
}

#[gpui_kit::test]
fn click_shift_click_and_shift_arrows_select_a_range(cx: &mut TestAppContext) {
    let app = demo(cx);

    // One cell is copied in a one-column table.
    click_cell(&app, cx, 1, 1, MouseButton::Left, Modifiers::default());
    assert_eq!(copy(&app, cx), ROUTES[1]);

    // Shift-click extends from the anchor to a rectangle of three rows and
    // three columns.
    click_cell(&app, cx, 3, 3, MouseButton::Left, shift());
    assert_eq!(
        copy(&app, cx),
        (1..=3).map(first_columns).collect::<Vec<_>>().join("\n")
    );

    // Shift+arrows move the focus corner; the anchor stays.
    app.press(cx, "shift-down");
    app.press(cx, "shift-left");
    let expected: Vec<_> = (1..=4)
        .map(|i| {
            let fields: Vec<_> = first_columns(i).split('\t').map(str::to_owned).collect();
            fields[..2].join("\t")
        })
        .collect();
    assert_eq!(copy(&app, cx), expected.join("\n"));

    // A plain arrow moves the focus and selects only that cell.
    app.press(cx, "down");
    assert_eq!(copy(&app, cx), CARRIERS[5 % 3]);
    app.press(cx, "right");
    assert_eq!(copy(&app, cx), (3821 - 5).to_string());
    app.press(cx, "up");
    assert_eq!(copy(&app, cx), (3821 - 4).to_string());

    // Escape clears the selection, so ⌘C leaves the clipboard unchanged.
    app.press(cx, "escape");
    assert_eq!(copy_empty(&app, cx), "unchanged");
}

#[gpui_kit::test]
fn headers_row_numbers_and_select_all_select_whole_lines(cx: &mut TestAppContext) {
    let app = demo(cx);

    // A column header selects that column on the current page.
    click_header(&app, cx, 3, Modifiers::default());
    let text = copy(&app, cx);
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 1000);
    assert_eq!(lines[0], "3821");
    assert_eq!(lines[999], (3821 - 999).to_string());

    // Shift-click on another header extends to the columns between.
    click_header(&app, cx, 1, shift());
    let text = copy(&app, cx);
    assert_eq!(text.lines().count(), 1000);
    assert_eq!(text.lines().next(), Some(first_columns(0).as_str()));

    // A row number selects the whole row: all 141 result columns.
    click_cell(&app, cx, 2, 0, MouseButton::Left, Modifiers::default());
    let text = copy(&app, cx);
    assert_eq!(text.split('\t').count(), 141);
    assert!(text.starts_with(&first_columns(2)));

    // ⌘A selects the current page.
    app.press(cx, "secondary-a");
    let text = copy(&app, cx);
    assert_eq!(text.lines().count(), 1000);
    assert_eq!(text.lines().next().unwrap().split('\t').count(), 141);
}

#[gpui_kit::test]
fn the_context_menu_copies_the_selection_and_a_page_change_clears_it(cx: &mut TestAppContext) {
    let app = demo(cx);
    click_cell(&app, cx, 1, 1, MouseButton::Left, Modifiers::default());
    click_cell(&app, cx, 2, 2, MouseButton::Left, shift());

    // A right-click inside the range keeps it. The menu copies a Markdown
    // table, as ⌘C does.
    let markdown = menu_copy(&app, cx, 2, 1, "Copy selection");
    assert_eq!(
        markdown,
        concat!(
            "| route     | carrier            |\n",
            "| --------- | ------------------ |\n",
            "| LHR → JFK | British Airways    |\n",
            "| HEL → ARN | Singapore Airlines |\n",
        )
    );
    let expected: Vec<_> = (1..=2)
        .map(|i| {
            first_columns(i)
                .split('\t')
                .take(2)
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect();
    assert_eq!(cells(&markdown), expected.join("\n"));

    // The open menu keeps its own keys: Down moves within the menu, and
    // Escape closes the menu without clearing the selection.
    click_cell(&app, cx, 2, 2, MouseButton::Right, Modifiers::default());
    app.wait_for(cx, "popup-menu");
    app.press(cx, "down");
    app.press(cx, "escape");
    app.wait_gone(cx, "popup-menu");
    // The selection stays, and ⌘C copies it.
    assert_eq!(copy(&app, cx), expected.join("\n"));

    // A right-click outside selects that cell.
    let markdown = menu_copy(&app, cx, 4, 3, "Copy cell");
    assert_eq!(cells(&markdown), (3821 - 4).to_string());

    // Copy row copies all columns of the row, with their names.
    let markdown = menu_copy(&app, cx, 4, 3, "Copy row");
    assert!(markdown.starts_with("| route "), "{markdown}");
    assert_eq!(cells(&markdown).split('\t').count(), 141);
    assert!(cells(&markdown).starts_with(&first_columns(4)));

    // Another page clears the selection.
    click_cell(&app, cx, 1, 1, MouseButton::Left, Modifiers::default());
    click_cell(&app, cx, 3, 3, MouseButton::Left, shift());
    app.click(cx, "next-page");
    app.settle(cx);
    assert_eq!(copy_empty(&app, cx), "unchanged");
}

#[gpui_kit::test]
fn copy_as_plain_text_copies_values_without_changing_the_saved_format(cx: &mut TestAppContext) {
    let app = demo(cx);
    let copy_plain_text = |cx: &mut TestAppContext, row, column| {
        click_cell(
            &app,
            cx,
            row,
            column,
            MouseButton::Right,
            Modifiers::default(),
        );
        app.wait_for(cx, "popup-menu");
        cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
        app.choose_in_submenu(cx, "Copy as", "Plain text");
        wait_clipboard(&app, cx)
    };
    assert_eq!(copy_plain_text(cx, 1, 1), ROUTES[1]);
    assert_eq!(copy_plain_text(cx, 0, 2), "NULL");
    click_cell(&app, cx, 0, 1, MouseButton::Left, Modifiers::default());
    click_cell(&app, cx, 1, 3, MouseButton::Left, shift());
    assert_eq!(
        copy_plain_text(cx, 1, 2),
        format!("{}\n{}", first_columns(0), first_columns(1))
    );
    let markdown = copy_markdown(&app, cx);
    assert!(markdown.starts_with("| route"), "{markdown}");
    assert_eq!(
        app.saved().settings.copy_format,
        qrow::model::CopyFormat::Markdown
    );
}

#[gpui_kit::test]
fn the_copy_format_setting_applies_to_command_c_and_the_menu_but_not_copy_as(
    cx: &mut TestAppContext,
) {
    let app = demo(cx);
    app.dispatch(cx, OpenSettings);
    app.fill_labelled(cx, "Search...", "clipboard");
    app.wait_for(cx, "setting-copy-format");
    app.update(cx, |window, _| {
        assert_eq!(
            value(window, "setting-copy-format").as_deref(),
            Some("Markdown")
        );
    });
    app.select(cx, "setting-copy-format", "Plain text");
    // Settings apply as they change; ⌘W closes the dialog.
    app.press(cx, "secondary-w");
    app.wait_gone(cx, "settings-content");
    // A new result keeps the format.
    app.press(cx, "secondary-enter");
    app.wait_until(
        cx,
        "the new demo result",
        Duration::from_secs(10),
        |window, _| cell(window, 0, 1).is_some(),
    );

    // ⌘C and the menu commands copy tab-separated values without names.
    click_cell(&app, cx, 1, 1, MouseButton::Left, Modifiers::default());
    assert_eq!(copy_markdown(&app, cx), ROUTES[1]);
    click_cell(&app, cx, 2, 2, MouseButton::Left, shift());
    let expected: Vec<_> = (1..=2)
        .map(|i| {
            first_columns(i)
                .split('\t')
                .take(2)
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect();
    assert_eq!(copy_markdown(&app, cx), expected.join("\n"));
    assert_eq!(
        menu_copy(&app, cx, 2, 1, "Copy selection"),
        expected.join("\n")
    );
    let row = menu_copy(&app, cx, 2, 1, "Copy row");
    assert_eq!(row.split('\t').count(), 141);
    assert!(row.starts_with(&first_columns(2)));

    // Copy as keeps its own format.
    click_cell(&app, cx, 2, 1, MouseButton::Right, Modifiers::default());
    app.wait_for(cx, "popup-menu");
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.choose_in_submenu(cx, "Copy as", "Markdown");
    let markdown = wait_clipboard(&app, cx);
    assert!(markdown.starts_with("| route"), "{markdown}");
    assert_eq!(cells(&markdown), expected.join("\n"));
}

#[gpui_kit::test]
fn a_null_in_a_copied_range_is_written_as_null(cx: &mut TestAppContext) {
    let app = demo(cx);
    click_cell(&app, cx, 0, 1, MouseButton::Left, Modifiers::default());
    app.press(cx, "shift-right");
    assert_eq!(copy(&app, cx), format!("{}\tNULL", ROUTES[0]));
}

/// The columns of the visible elements with the ID `(name, column)`.
fn visible_columns(app: &TestApp, cx: &mut TestAppContext, name: &str) -> BTreeSet<usize> {
    app.update(cx, |window, _| {
        elements(window)
            .into_iter()
            .filter(|element| element.visible())
            .filter_map(|element| match element.path().last() {
                Some(ElementId::NamedInteger(id, column)) if id.as_ref() == name => {
                    Some(*column as usize)
                }
                _ => None,
            })
            .collect()
    })
}

#[gpui_kit::test]
fn a_wider_pane_renders_the_headers_of_the_revealed_columns(cx: &mut TestAppContext) {
    let app = TestApp::launch_demo(cx);
    app.wait_until(cx, "the demo rows", Duration::from_secs(10), |window, _| {
        cell(window, 0, 1).is_some()
    });
    let position = app.update(cx, |window, _| {
        let column: ElementId = ("cell", 1usize).into();
        elements(window)
            .into_iter()
            .find(|element| element.visible() && element.path().last() == Some(&column))
            .expect("A visible result cell")
            .bounds()
            .center()
    });
    // A little horizontal scroll, then the pane gets wider and narrower
    // while the window keeps its size, as when the Assistant or the sidebar
    // opens and closes. The pointer does not move over the header, so
    // nothing but the new width renders it again.
    app.update(cx, |window, cx| {
        window.dispatch_event(
            ScrollWheelEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(-120.), px(0.))),
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
    });
    app.settle(cx);
    // The focus leaves the SQL editor, whose blinking caret would draw the
    // window again and repair a stale header.
    app.update(cx, |window, cx| {
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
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
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
    });
    app.settle(cx);
    for step in 0..4 {
        app.dispatch(cx, qrow::ui::ToggleSidebar);
        // Only the frames that the app requests itself: `settle` would
        // refresh every view and hide a header that the width did not
        // render again.
        cx.run_until_parked();
        let width = if step % 2 == 0 {
            "a wider pane"
        } else {
            "a narrower pane"
        };
        let cells = visible_columns(&app, cx, "cell");
        let headers = visible_columns(&app, cx, "column-header");
        assert!(
            cells.iter().filter(|&&c| c > 0).count() > 1,
            "No visible result columns at {width}: {cells:?}"
        );
        assert!(
            cells.is_subset(&headers),
            "Columns without a header at {width}: {:?}",
            cells.difference(&headers).collect::<Vec<_>>()
        );
    }
}

#[gpui_kit::test]
fn fast_horizontal_scroll_keeps_the_column_headers(cx: &mut TestAppContext) {
    let app = TestApp::launch_demo(cx);
    app.wait_until(cx, "the demo rows", Duration::from_secs(10), |window, _| {
        cell(window, 0, 1).is_some()
    });
    let position = app.update(cx, |window, _| {
        let column: ElementId = ("cell", 1usize).into();
        elements(window)
            .into_iter()
            .find(|element| element.visible() && element.path().last() == Some(&column))
            .expect("A visible result cell")
            .bounds()
            .center()
    });
    // A fast trackpad swipe moves the offset past the right end of the
    // table before layout clamps it. The header must not skip the columns
    // that the rows show.
    for dx in [-20000., -300., -300., -600.] {
        app.update(cx, |window, cx| {
            window.dispatch_event(
                ScrollWheelEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(dx), px(0.))),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        });
        let cells = visible_columns(&app, cx, "cell");
        let headers = visible_columns(&app, cx, "column-header");
        assert!(
            cells.iter().filter(|&&c| c > 0).count() > 1,
            "No visible result columns: {cells:?}"
        );
        assert!(
            cells.is_subset(&headers),
            "Columns without a header: {:?}",
            cells.difference(&headers).collect::<Vec<_>>()
        );
    }
}
fn begin_drag(app: &TestApp, cx: &mut TestAppContext, row: usize, column: usize) {
    app.update(cx, |window, cx| {
        window.activate_window();
        let element = find_in(window, ("row", row), ("cell", column)).unwrap();
        assert!(element.visible(), "drag start cell must be visible");
        let position = element.bounds().center();
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        assert!(
            window.captured_hitbox().is_some(),
            "the result drag must capture the pointer"
        );
        window.render_frame(cx);
    });
}

fn move_drag(app: &TestApp, cx: &mut TestAppContext, position: Point<Pixels>) {
    app.update(cx, |window, cx| {
        window.dispatch_event(
            MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
}

fn end_drag(app: &TestApp, cx: &mut TestAppContext, position: Point<Pixels>) {
    app.update(cx, |window, cx| {
        window.dispatch_event(
            MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        assert!(window.captured_hitbox().is_none());
        window.render_frame(cx);
    });
    app.settle(cx);
}

#[gpui_kit::test]
fn dragging_selects_a_rectangle_in_both_directions(cx: &mut TestAppContext) {
    let app = demo(cx);
    for (start, end) in [
        ((1usize, 1usize), (3usize, 3usize)),
        ((3usize, 3usize), (1usize, 1usize)),
    ] {
        let target = app.update(cx, |window, _| {
            find_in(window, ("row", end.0), ("cell", end.1))
                .unwrap()
                .bounds()
                .center()
        });
        begin_drag(&app, cx, start.0, start.1);
        move_drag(&app, cx, target);
        end_drag(&app, cx, target);
        assert_eq!(
            copy(&app, cx),
            (1..=3).map(first_columns).collect::<Vec<_>>().join("\n")
        );
    }
}

#[gpui_kit::test]
fn drag_release_outside_stops_scrolling_and_does_not_follow_the_pointer(cx: &mut TestAppContext) {
    let app = demo(cx);
    begin_drag(&app, cx, 1, 1);
    let outside = app.update(cx, |window, _| {
        let bounds = find_in(window, ("row", 1usize), ("cell", 1usize))
            .unwrap()
            .bounds();
        point(bounds.left() - px(500.), bounds.top() - px(500.))
    });
    move_drag(&app, cx, outside);
    end_drag(&app, cx, outside);
    assert_eq!(copy(&app, cx), format!("{}\n{}", ROUTES[0], ROUTES[1]));
    let target = app.update(cx, |window, _| {
        find_in(window, ("row", 4usize), ("cell", 3usize))
            .unwrap()
            .bounds()
            .center()
    });
    move_drag(&app, cx, target);
    for _ in 0..10 {
        app.settle(cx);
    }
    assert_eq!(copy(&app, cx), format!("{}\n{}", ROUTES[0], ROUTES[1]));
}

#[gpui_kit::test]
fn a_held_drag_scrolls_both_axes_and_escape_releases_it(cx: &mut TestAppContext) {
    let app = demo(cx);
    let (outside, last_row, last_col) = app.update(cx, |window, _| {
        let cells: Vec<_> = elements(window)
            .into_iter()
            .filter(|e| e.role() == Some(gpui_kit::Role::Cell) && e.visible())
            .collect();
        let right = cells.iter().map(|e| e.bounds().right()).max().unwrap();
        let bottom = cells.iter().map(|e| e.bounds().bottom()).max().unwrap();
        let last_row = (0..1000)
            .filter(|r| cell(window, *r, 1).is_some())
            .max()
            .unwrap();
        let last_col = (1..142)
            .filter(|c| cell(window, 1, *c).is_some())
            .max()
            .unwrap();
        (point(right + px(25.), bottom + px(25.)), last_row, last_col)
    });
    begin_drag(&app, cx, 1, 1);
    move_drag(&app, cx, outside);
    for _ in 0..20 {
        app.settle(cx);
    }
    end_drag(&app, cx, outside);
    let text = copy(&app, cx);
    assert!(
        text.lines().count() > last_row,
        "vertical scrolling extends past the original viewport"
    );
    assert!(
        text.lines().next().unwrap().split('\t').count() > last_col,
        "horizontal scrolling extends past the original viewport"
    );
    // Escape must release capture without letting an active timer select again.
    app.press(cx, "secondary-up");
    app.press(cx, "home");
    app.settle(cx);
    let row = app.update(cx, |window, _| {
        (0..1000)
            .find(|r| find_in(window, ("row", *r), ("cell", 1usize)).is_some_and(|e| e.visible()))
            .unwrap()
    });
    begin_drag(&app, cx, row, 1);
    app.press(cx, "escape");
    app.update(cx, |window, _| assert!(window.captured_hitbox().is_none()));
    for _ in 0..5 {
        app.settle(cx);
    }
    assert_eq!(copy_empty(&app, cx), "unchanged");
}

#[gpui_kit::test]
fn changing_tabs_during_a_drag_releases_capture_and_stops_the_old_table(cx: &mut TestAppContext) {
    let app = demo(cx);
    begin_drag(&app, cx, 1, 1);
    let target = app.update(cx, |window, _| {
        find_in(window, ("row", 3usize), ("cell", 3usize))
            .unwrap()
            .bounds()
            .center()
    });
    move_drag(&app, cx, target);
    app.press(cx, "secondary-t");
    for _ in 0..5 {
        app.settle(cx);
    }
    app.update(cx, |window, _| assert!(window.captured_hitbox().is_none()));
    // Mouse-up belongs to the new tab. Return to the old result and verify its rectangle.
    end_drag(&app, cx, target);
    app.click_labelled(cx, "Route overview");
    app.settle(cx);
    assert_eq!(
        cells(&menu_copy(&app, cx, 2, 2, "Copy selection")),
        (1..=3).map(first_columns).collect::<Vec<_>>().join("\n")
    );
}

#[gpui_kit::test]
fn a_new_query_during_a_drag_releases_capture(cx: &mut TestAppContext) {
    let app = demo(cx);
    begin_drag(&app, cx, 1, 1);
    app.press(cx, "secondary-enter");
    for _ in 0..5 {
        app.settle(cx);
    }
    app.update(cx, |window, _| assert!(window.captured_hitbox().is_none()));
}

#[gpui_kit::test]
fn a_held_drag_scrolls_back_to_the_first_row_and_column(cx: &mut TestAppContext) {
    let app = demo(cx);
    click_cell(&app, cx, 1, 1, MouseButton::Left, Modifiers::default());
    for _ in 0..30 {
        app.press(cx, "down");
        app.settle(cx);
    }
    // Move far enough to scroll the first column out of the view.
    for _ in 0..10 {
        app.press(cx, "right");
        app.settle(cx);
    }
    app.settle(cx);
    begin_drag(&app, cx, 30, 10);
    let outside = point(px(-1000.), px(-1000.));
    move_drag(&app, cx, outside);
    for _ in 0..40 {
        app.settle(cx);
    }
    end_drag(&app, cx, outside);
    let text = copy(&app, cx);
    assert_eq!(text.lines().count(), 31);
    assert_eq!(text.lines().next().unwrap().split('\t').count(), 10);
    assert!(text.starts_with(&first_columns(0)));
    app.update(cx, |window, _| {
        let first = find_in(window, ("row", 0usize), ("cell", 1usize)).unwrap();
        let number = find_in(window, ("row", 0usize), ("cell", 0usize)).unwrap();
        assert!(first.visible());
        assert!(first.bounds().left() >= number.bounds().right());
        assert!(first.bounds().right() <= window.viewport_size().width);
    });
}

#[gpui_kit::test]
fn content_widths_survive_viewport_changes(cx: &mut TestAppContext) {
    let app = demo(cx);
    let mut initial = None;
    for width in [1280., 900., 1100., 1450., 1024.] {
        cx.simulate_window_resize(app.window, gpui_kit::size(px(width), px(820.)));
        app.settle(cx);
        app.update(cx, |window, _| {
            let widths = [1usize, 2, 3].map(|i| window.find(("col-header", i)).bounds().size.width);
            // Carrier must fit Singapore Airlines; route only has two airport codes.
            assert!(widths[0] < widths[1], "{widths:?}");
            assert_eq!(initial.get_or_insert(widths), &widths);
        });
    }
}

#[gpui_kit::test]
fn dragging_after_column_resize_uses_the_new_cell_bounds(cx: &mut TestAppContext) {
    let app = demo(cx);
    let (start, width) = app.update(cx, |window, cx| {
        let bounds = window.find(("col-header", 1usize)).bounds();
        let start = point(bounds.right() - px(2.), bounds.center().y);
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Left,
                position: start,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
        (start, bounds.size.width)
    });
    let target = start + point(px(80.), px(0.));
    move_drag(&app, cx, start + point(px(20.), px(0.)));
    move_drag(&app, cx, target);
    end_drag(&app, cx, target);
    app.update(cx, |window, _| {
        assert!(window.find(("col-header", 1usize)).bounds().size.width > width + px(60.))
    });
    let target = app.update(cx, |window, _| {
        find_in(window, ("row", 3usize), ("cell", 3usize))
            .unwrap()
            .bounds()
            .center()
    });
    begin_drag(&app, cx, 1, 1);
    move_drag(&app, cx, target);
    end_drag(&app, cx, target);
    assert_eq!(
        copy(&app, cx),
        (1..=3).map(first_columns).collect::<Vec<_>>().join("\n")
    );
}

#[gpui_kit::test]
fn results_minimize_restores_height_and_applies_to_all_tabs(cx: &mut TestAppContext) {
    let app = TestApp::launch_demo(cx);
    let original = app.update(cx, |window, _| {
        window.find("sql-editor").bounds().size.height
    });
    app.update(cx, |window, cx| {
        let start = window.find("editor-splitter").bounds().center();
        window.drag(start, start + point(px(0.), px(-40.)), cx);
    });
    app.settle(cx);
    let height = app.update(cx, |window, _| {
        window.find("sql-editor").bounds().size.height
    });
    assert!(height < original);
    app.click(cx, "toggle-results");
    app.update(cx, |window, _| {
        assert_eq!(
            window.find("toggle-results").label(),
            Some("Expand results")
        );
        assert!(window.find("sql-editor").bounds().size.height > height);
        assert!(window.try_find("editor-splitter").is_none());
        assert!(window.find("results-panel-tab").visible());
    });
    app.press(cx, "secondary-t");
    app.update(cx, |window, _| {
        assert_eq!(
            window.find("toggle-results").label(),
            Some("Expand results")
        );
    });
    app.click(cx, "sql-editor");
    app.press(cx, "secondary-j");
    app.update(cx, |window, _| {
        assert_eq!(
            window.find("toggle-results").label(),
            Some("Collapse results")
        );
        assert_eq!(window.find("sql-editor").bounds().size.height, height);
        assert!(window.find("editor-splitter").visible());
    });
    app.click(cx, "output-panel-tab");
    app.click(cx, "toggle-results");
    app.click(cx, "toggle-results");
    app.update(cx, |window, _| {
        assert!(window.find("output-copy-all").visible());
        assert_eq!(window.find("sql-editor").bounds().size.height, height);
    });
}

#[gpui_kit::test]
fn results_minimized_state_survives_restart(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, qrow::model::Workspace::default());
    app.press(cx, "secondary-j");
    app.wait_until(
        cx,
        "saved minimized state",
        Duration::from_secs(10),
        |_, _| app.saved().settings.results_minimized,
    );
    app.update(cx, |window, _| window.remove_window());
    cx.run_until_parked();
    let reopened = TestApp::launch(cx, app.saved());
    reopened.update(cx, |window, _| {
        assert_eq!(
            window.find("toggle-results").label(),
            Some("Expand results")
        );
        assert!(window.try_find("editor-splitter").is_none());
    });
    reopened.click(cx, "toggle-results");
    reopened.wait_until(
        cx,
        "saved restored state",
        Duration::from_secs(10),
        |_, _| !reopened.saved().settings.results_minimized,
    );
}

#[gpui_kit::test]
fn results_toggle_does_not_change_layout_behind_settings(cx: &mut TestAppContext) {
    let app = TestApp::launch_demo(cx);
    app.dispatch(cx, OpenSettings);
    app.press(cx, "secondary-j");
    app.press(cx, "escape");
    app.update(cx, |window, _| {
        assert_eq!(
            window.find("toggle-results").label(),
            Some("Collapse results")
        );
    });
}

#[gpui_kit::test]
fn a_column_name_that_fits_has_no_tooltip(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.update(cx, |window, cx| {
        let position = window.find(("column-header", 1usize)).bounds().center();
        window.dispatch_event(
            MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Modifiers::default(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    cx.executor().advance_clock(Duration::from_millis(800));
    app.settle(cx);
    app.update(cx, |window, _| {
        assert!(
            window.try_find("tooltip").is_none(),
            "The header of a column name that fits must not show a tooltip"
        )
    });
}

#[gpui_kit::test]
fn column_names_start_at_the_left_also_over_numbers(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.update(cx, |window, _| {
        // Column 3 of the demo is `departures`, a bigint column whose values
        // align on the right.
        for column in [1usize, 3] {
            let header = window.find(("column-header", column)).bounds();
            let name = window.find(("column-name", column)).bounds();
            assert!(
                name.left() - header.left() < px(8.),
                "The name of column {column} {name:?} must start at the left of {header:?}"
            );
        }
        let value = find_in(window, ("row", 0usize), ("cell", 3usize))
            .unwrap()
            .bounds();
        let header = window.find(("column-header", 3usize)).bounds();
        // The header content sits inside the cell paddings of the header.
        assert!(
            (value.left() - header.left()).abs() < px(1.)
                && (value.right() - header.right()).abs() <= px(6.),
            "The header {header:?} and the cells {value:?} of a column must line up"
        );
    });
}

#[gpui_kit::test]
fn rows_reach_the_right_edge_beside_the_scrollbar(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.update(cx, |window, _| {
        // The demo result overflows, so the rows keep room for the vertical
        // scrollbar after their cells, but their background and line reach
        // the edge of the grid, which is the edge of the window here.
        let row = window.find(("row", 0usize)).bounds();
        let edge = window.viewport_size().width;
        assert!(
            (row.right() - edge).abs() < px(1.),
            "Row 0 {row:?} must reach the right edge {edge:?}"
        );
    });
    // At the end of the columns, the last cell stops before the scrollbar.
    let position = app.update(cx, |window, _| {
        window.find(("row", 2usize)).bounds().center()
    });
    for _ in 0..4 {
        app.update(cx, |window, cx| {
            window.dispatch_event(
                ScrollWheelEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(-100000.), px(0.))),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        });
        app.settle(cx);
    }
    app.update(cx, |window, _| {
        let edge = window.viewport_size().width;
        let last = find_in(window, ("row", 0usize), ("cell", 141usize))
            .expect("the last column after a scroll to the end")
            .bounds();
        assert!(
            last.right() <= edge - px(15.),
            "The last cell {last:?} must stop before the scrollbar at {edge:?}"
        );
    });
}

#[gpui_kit::test]
fn cut_columns_fade_only_where_more_columns_are_hidden(cx: &mut TestAppContext) {
    let app = demo(cx);
    let fades = |app: &TestApp, cx: &mut TestAppContext| {
        app.update(cx, |window, _| {
            let count = |side: &'static str| {
                crate::support::elements(window)
                    .into_iter()
                    .filter(|element| {
                        element.visible() && element.path().last() == Some(&ElementId::from(side))
                    })
                    .count()
            };
            (count("fade-left"), count("fade-right"))
        })
    };
    let position = app.update(cx, |window, _| {
        window.find(("row", 2usize)).bounds().center()
    });
    let scroll = |app: &TestApp, cx: &mut TestAppContext, dx: f32| {
        app.update(cx, |window, cx| {
            window.dispatch_event(
                ScrollWheelEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(dx), px(0.))),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        });
        app.settle(cx);
    };
    // At the start, only the end has hidden columns, in the header and the rows.
    let (left, right) = fades(&app, cx);
    assert!(
        left == 0 && right > 1,
        "start: {left} start fades, {right} end fades"
    );
    scroll(&app, cx, -600.);
    let (left, right) = fades(&app, cx);
    assert!(
        left > 1 && right > 1,
        "middle: {left} start fades, {right} end fades"
    );
    for _ in 0..4 {
        scroll(&app, cx, -100000.);
    }
    let (left, right) = fades(&app, cx);
    assert!(
        left > 1 && right == 0,
        "end: {left} start fades, {right} end fades"
    );
}

#[gpui_kit::test]
fn transposing_shows_columns_as_rows_and_keeps_the_selection(cx: &mut TestAppContext) {
    let app = demo(cx);
    click_cell(&app, cx, 1, 1, MouseButton::Left, Modifiers::default());
    click_cell(&app, cx, 2, 2, MouseButton::Left, shift());
    app.click(cx, "transpose-result");
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "transpose-result").as_deref(),
            Some("Show standard layout")
        );
        // Each result column is a row with a number and its name, and each
        // result row is a column with its row number.
        assert_eq!(header(window, 0).as_deref(), Some("#"));
        assert_eq!(header(window, 1).as_deref(), Some("Column"));
        assert_eq!(header(window, 2).as_deref(), Some("1"));
        assert_eq!(cell(window, 2, 0).as_deref(), Some("3"));
        assert_eq!(cell(window, 0, 1).as_deref(), Some("route"));
        assert_eq!(cell(window, 2, 2).as_deref(), Some("3821"));
        assert_eq!(cell(window, 0, 3).as_deref(), Some(ROUTES[1]));
    });

    // The same cells stay selected, and copy writes them as shown.
    let markdown = copy_markdown(&app, cx);
    let header_line = markdown.lines().next().unwrap();
    let names: Vec<_> = header_line
        .trim_matches('|')
        .split('|')
        .map(str::trim)
        .collect();
    assert_eq!(names, ["column", "2", "3"]);
    assert_eq!(
        cells(&markdown),
        format!(
            "route\t{}\t{}\ncarrier\t{}\t{}",
            ROUTES[1], ROUTES[2], CARRIERS[1], CARRIERS[2]
        )
    );

    // The arrow keys move on screen: down goes to the next result column,
    // and right to the next result row.
    app.press(cx, "down");
    assert_eq!(copy(&app, cx), format!("departures\t{}", 3821 - 2));
    app.press(cx, "right");
    assert_eq!(copy(&app, cx), format!("departures\t{}", 3821 - 3));

    // ⌥⌘T shows the standard layout with the same selection.
    app.press(cx, "alt-secondary-t");
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "transpose-result").as_deref(),
            Some("Transpose result")
        );
        assert_eq!(header(window, 1).as_deref(), Some("route"));
    });
    assert_eq!(copy(&app, cx), (3821 - 3).to_string());
}

#[gpui_kit::test]
fn transposed_headers_and_names_select_lines_and_the_menu_copies_a_row(cx: &mut TestAppContext) {
    let app = demo(cx);
    app.press(cx, "alt-secondary-t");
    app.wait_until(
        cx,
        "the transposed layout",
        Duration::from_secs(5),
        |window, _| header(window, 1).as_deref() == Some("Column"),
    );

    // A row number header selects that result row: all 141 columns.
    click_header(&app, cx, 4, Modifiers::default());
    let text = copy(&app, cx);
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 141);
    assert_eq!(lines[0], format!("route\t{}", ROUTES[2]));

    // A column name, or its number, selects that result column on the page.
    for column in [1, 0] {
        click_cell(&app, cx, 0, 2, MouseButton::Left, Modifiers::default());
        click_cell(&app, cx, 2, column, MouseButton::Left, Modifiers::default());
        let text = copy(&app, cx);
        assert_eq!(text.lines().count(), 1);
        let values: Vec<_> = text.split('\t').collect();
        assert_eq!(values.len(), 1001);
        assert_eq!(values[0], "departures");
        assert_eq!(values[1000], (3821 - 999).to_string());
    }

    // Copy row names the result row of the cell, and copies it as shown.
    let markdown = menu_copy(&app, cx, 1, 4, "Copy row 3");
    assert!(markdown.starts_with("| column "), "{markdown}");
    let text = cells(&markdown);
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 141);
    assert_eq!(lines[1], format!("carrier\t{}", CARRIERS[2]));

    // Plain text writes the values in the transposed order.
    click_cell(&app, cx, 0, 2, MouseButton::Left, Modifiers::default());
    click_cell(&app, cx, 1, 3, MouseButton::Left, shift());
    click_cell(&app, cx, 1, 3, MouseButton::Right, Modifiers::default());
    app.wait_for(cx, "popup-menu");
    cx.write_to_clipboard(ClipboardItem::new_string("unchanged".into()));
    app.choose_in_submenu(cx, "Copy as", "Plain text");
    assert_eq!(
        wait_clipboard(&app, cx),
        format!("{}\t{}\nNULL\t{}", ROUTES[0], ROUTES[1], CARRIERS[1])
    );
}

/// Asserts that the cell in table row `row` and table column `column` shows
/// in full between the last fixed column `fixed` and the vertical scrollbar.
fn assert_cell_in_view(
    app: &TestApp,
    cx: &mut TestAppContext,
    row: usize,
    column: usize,
    fixed: usize,
) {
    app.update(cx, |window, _| {
        let cell = find_in(window, ("row", row), ("cell", column))
            .expect("the focus cell is rendered")
            .bounds();
        let fixed = find_in(window, ("row", row), ("cell", fixed))
            .expect("the fixed cell is rendered")
            .bounds();
        // The rows overflow, so they keep 16 points for the scrollbar.
        let end = bounds_of(window, "query-footer").right() - px(16.);
        assert!(
            cell.left() >= fixed.right() && cell.right() <= end,
            "cell {cell:?}, fixed {fixed:?}, end {end:?}"
        );
    });
}

#[gpui_kit::test]
fn transposing_scrolls_the_focus_cell_fully_into_view(cx: &mut TestAppContext) {
    let app = demo(cx);
    click_cell(&app, cx, 1, 1, MouseButton::Left, Modifiers::default());
    // ⌘↓ goes to row 1,000, which becomes the last table column.
    app.press(cx, "secondary-down");
    app.click(cx, "transpose-result");
    app.settle(cx);
    assert_cell_in_view(&app, cx, 0, 1001, 1);

    // ⌘↓ goes to the last result column. In the standard layout it is the
    // last table column again.
    app.press(cx, "secondary-down");
    app.click(cx, "transpose-result");
    app.settle(cx);
    assert_cell_in_view(&app, cx, 999, 141, 0);
}

#[gpui_kit::test]
fn returning_to_the_standard_layout_counts_the_new_scrollbar_room(cx: &mut TestAppContext) {
    let app = demo(cx);
    // In this window all 141 transposed rows fit, but 1,000 rows overflow.
    cx.simulate_window_resize(app.window, gpui_kit::size(px(1280.), px(8000.)));
    app.settle(cx);
    app.click(cx, "transpose-result");
    app.settle(cx);
    // The last result column of row 1,000: the last table row and column.
    click_cell(&app, cx, 0, 2, MouseButton::Left, Modifiers::default());
    app.press(cx, "secondary-down");
    app.press(cx, "end");
    app.click(cx, "transpose-result");
    app.settle(cx);
    assert_cell_in_view(&app, cx, 999, 141, 0);
}
