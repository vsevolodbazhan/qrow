//! Conversation titles, the thread list, sign-in, and restarts.
use crate::support::assistant::{FakeCodex, REPLY_TIMEOUT};
use crate::support::{
    MemoryCredentials, TestApp, assert_tooltip_status_below, bounds_of, connection_row, label,
    labelled_starting, labels, offline_profile, value,
};
use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt;
use qrow::model::{
    AssistantConversation, AssistantExecutionMode, AssistantTitleSource,
    AssistantTitleSource::{Generated, User},
    SavedTab, Workspace,
};
use qrow::ui::{OpenAbout, OpenSettings, Quit, ToggleAssistant, ToggleSidebar};
use std::time::Duration;

fn launch(
    cx: &mut TestAppContext,
    configure: impl FnOnce(&mut Workspace, &FakeCodex),
) -> (TestApp, FakeCodex) {
    let (directory, codex) = FakeCodex::new();
    let mut workspace = codex.workspace(Workspace::default());
    configure(&mut workspace, &codex);
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    (app, codex)
}

const GENERATED: &str = "Title: Count sandbox schemas";

fn open_rename(app: &TestApp, cx: &mut TestAppContext) {
    app.choose(cx, "popup-menu", "Rename…");
    app.wait_for(cx, "rename-conversation-name");
}

fn rename_to(app: &TestApp, cx: &mut TestAppContext, name: &str) {
    app.fill(cx, "rename-conversation-name", name);
    app.click(cx, "rename-conversation");
    app.wait_gone(cx, "rename-conversation-name");
}

/// The thread list row of a title: "<title>, <place>…".
fn row(title: &str) -> String {
    format!("{title}, ")
}

#[gpui_kit::test]
fn an_open_conversation_tooltip_follows_its_title_and_reply_state(cx: &mut TestAppContext) {
    let (app, codex) = launch(cx, |workspace, _| {
        workspace.settings.assistant.panel_width = 536.;
    });
    app.open_assistant(cx);
    app.send(cx, "Title before first reply Hold title generation");
    app.wait_until(cx, "the held reply and title", REPLY_TIMEOUT, |_, _| {
        codex.marked("first-reply-pending") && codex.marked("title-generation-pending")
    });
    app.show_threads(cx);
    let row_label = app.update(cx, |window, _| {
        label(window, "assistant-thread-synthetic-thread-1").unwrap()
    });
    app.hover_labelled(cx, &row_label);
    cx.executor().advance_clock(Duration::from_millis(800));
    app.settle(cx);
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "status-tooltip-status").as_deref(),
            Some("Working")
        );
        assert_ne!(
            label(window, "status-tooltip-title").as_deref(),
            Some("Title: Title before first")
        );
        assert_tooltip_status_below(window);
    });

    // The pointer remains on the same row through both changes.
    codex.mark("title-generation-release");
    app.wait_until(
        cx,
        "the generated tooltip title",
        REPLY_TIMEOUT,
        |window, _| {
            label(window, "status-tooltip-title").as_deref() == Some("Title: Title before first")
        },
    );
    codex.mark("first-reply-release");
    app.wait_until(
        cx,
        "the unread reply in the open tooltip",
        REPLY_TIMEOUT,
        |window, _| label(window, "status-tooltip-status").as_deref() == Some("Unread reply"),
    );
}

#[gpui_kit::test]
fn conversation_menus_rename_regenerate_and_delete(cx: &mut TestAppContext) {
    // Below 600 pixels the pane is narrow: the list replaces the conversation.
    let (app, _codex) = launch(cx, |workspace, _| {
        workspace.settings.assistant.panel_width = 536.
    });
    app.open_assistant(cx);
    app.send(cx, "Count sandbox schemas now");
    app.wait_reply(cx, "I can help with this query");
    app.wait_conversations(cx, &[(GENERATED, Generated)]);

    app.click(cx, "assistant-conversation-menu");
    open_rename(&app, cx);
    app.update(cx, |window, _| {
        assert_eq!(
            value(window, "rename-conversation-name").as_deref(),
            Some(GENERATED)
        );
    });
    // An empty name keeps the dialog open.
    app.fill(cx, "rename-conversation-name", "");
    app.click(cx, "rename-conversation");
    app.settle(cx);
    app.wait_for(cx, "rename-conversation-name");
    assert_eq!(app.conversations(), [(GENERATED.to_owned(), Generated)]);
    rename_to(&app, cx, "Custom title");
    app.wait_conversations(cx, &[("Custom title", User)]);
    app.click(cx, "assistant-conversation-menu");
    app.choose(cx, "popup-menu", "Regenerate title");
    app.wait_conversations(cx, &[(GENERATED, Generated)]);

    // A second conversation with the same title.
    app.click(cx, "assistant-new");
    app.send(cx, "Count sandbox schemas again");
    app.wait_reply(cx, "I can help with this query");
    app.wait_conversations(cx, &[(GENERATED, Generated), (GENERATED, Generated)]);
    app.show_threads(cx);
    app.wait_until(cx, "two rows", REPLY_TIMEOUT, |window, _| {
        labelled_starting(window, &row(GENERATED)).len() == 2
    });
    app.update(cx, |window, _| {
        for conversation in &app.saved().assistant.conversations {
            assert!(
                !labels(window)
                    .iter()
                    .any(|label| label.contains(&conversation.thread_id)),
                "The thread list showed a Codex thread ID"
            );
        }
    });
    // A narrow pane replaces the list with the selected conversation.
    app.click_starting(cx, &row(GENERATED));
    app.wait_gone(cx, "assistant-thread-list");
    app.wait_for(cx, "assistant-composer");

    // The thread list row menu.
    app.show_threads(cx);
    app.update(cx, |window, cx| {
        let first = labelled_starting(window, &row(GENERATED)).remove(0);
        crate::support::pointer_click(window, &first, gpui_kit::MouseButton::Right, cx);
    });
    app.wait_for(cx, "popup-menu");
    open_rename(&app, cx);
    app.click(cx, "cancel-conversation");
    app.wait_gone(cx, "rename-conversation-name");
    app.update(cx, |window, cx| {
        let first = labelled_starting(window, &row(GENERATED)).remove(0);
        crate::support::pointer_click(window, &first, gpui_kit::MouseButton::Right, cx);
    });
    app.wait_for(cx, "popup-menu");
    open_rename(&app, cx);
    rename_to(&app, cx, "Listed title");
    app.wait_conversations(cx, &[(GENERATED, Generated), ("Listed title", User)]);
    // The search ignores case. An empty search shows every conversation.
    app.fill_labelled(cx, "Search conversations", "LISTED");
    app.wait_until(cx, "one matching row", REPLY_TIMEOUT, |window, _| {
        labelled_starting(window, &row(GENERATED)).is_empty()
            && labelled_starting(window, &row("Listed title")).len() == 1
    });
    app.fill_labelled(cx, "Search conversations", "");
    app.wait_until(cx, "every row", REPLY_TIMEOUT, |window, _| {
        labelled_starting(window, &row(GENERATED)).len() == 1
            && labelled_starting(window, &row("Listed title")).len() == 1
    });
    app.context_menu_starting(cx, &row("Listed title"));
    app.choose(cx, "popup-menu", "Regenerate title");
    app.wait_conversations(cx, &[(GENERATED, Generated), (GENERATED, Generated)]);
    app.wait_until(cx, "the regenerated row", REPLY_TIMEOUT, |window, _| {
        labelled_starting(window, &row("Listed title")).is_empty()
    });
    app.update(cx, |window, cx| {
        let first = labelled_starting(window, &row(GENERATED)).remove(0);
        crate::support::pointer_click(window, &first, gpui_kit::MouseButton::Right, cx);
    });
    app.wait_for(cx, "popup-menu");
    app.choose(cx, "popup-menu", "Delete…");
    app.click(cx, "confirm-delete-assistant-conversation");
    app.wait_conversations(cx, &[(GENERATED, Generated)]);
}

fn delete_dialog_keeps_application_commands(cx: &mut TestAppContext, from_list: bool) {
    let (app, _codex) = launch(cx, |_, _| {});
    app.open_assistant(cx);
    app.send(cx, "Explain SELECT 1");
    app.wait_reply(cx, "I can help with this query");
    app.wait_idle(cx);
    app.wait_saved(cx, "the saved conversation", |saved| {
        saved.assistant.conversations.len() == 1
    });
    if from_list {
        app.show_threads(cx);
    }
    for close in ["cancel", "escape", "delete"] {
        if from_list {
            app.context_menu_starting(cx, &row("Title: Explain SELECT 1"));
        } else {
            app.click(cx, "assistant-conversation-menu");
        }
        app.choose(cx, "popup-menu", "Delete…");
        app.wait_for(cx, "confirm-delete-assistant-conversation");
        match close {
            "cancel" => app.click(cx, "cancel-delete-assistant-conversation"),
            "escape" => app.press(cx, "escape"),
            _ => app.click(cx, "confirm-delete-assistant-conversation"),
        }
        app.wait_gone(cx, "confirm-delete-assistant-conversation");
        // Check the same focus path that macOS uses to enable menu commands.
        app.update(cx, |window, cx| {
            assert!(
                window.is_action_available(&OpenAbout, cx),
                "About after {close}"
            );
            assert!(
                window.is_action_available(&OpenSettings, cx),
                "Settings after {close}"
            );
            assert!(window.is_action_available(&Quit, cx), "Quit after {close}");
        });
        app.dispatch(cx, OpenAbout);
        app.wait_for(cx, "about-copyright");
        app.press(cx, "escape");
        app.wait_gone(cx, "about-copyright");
        if close != "delete" {
            assert_eq!(app.conversations().len(), 1);
        }
    }
    app.wait_until(cx, "no conversations", REPLY_TIMEOUT, |_, _| {
        app.conversations().is_empty()
    });
}

#[gpui_kit::test]
fn header_delete_dialog_keeps_application_commands(cx: &mut TestAppContext) {
    delete_dialog_keeps_application_commands(cx, false);
}

#[gpui_kit::test]
fn thread_list_delete_dialog_keeps_application_commands(cx: &mut TestAppContext) {
    delete_dialog_keeps_application_commands(cx, true);
}

#[gpui_kit::test]
fn a_wide_pane_keeps_the_thread_list_open_after_a_selection(cx: &mut TestAppContext) {
    let (app, _codex) = launch(cx, |workspace, _| {
        workspace.settings.assistant.panel_width = 900.
    });
    app.open_assistant(cx);
    app.dispatch(cx, ToggleSidebar);
    app.wait_gone(cx, "add-connection");
    app.wait_for(cx, "assistant-thread-list");
    app.update(cx, |window, _| {
        assert!(
            window.try_find("assistant-back-to-thread").is_none(),
            "The pane is narrow"
        );
    });
    for (index, message) in ["Count sandbox schemas now", "Count sandbox schemas again"]
        .iter()
        .enumerate()
    {
        if index > 0 {
            app.click(cx, "assistant-new");
        }
        app.send(cx, message);
        app.wait_idle(cx);
    }
    app.wait_conversations(cx, &[(GENERATED, Generated), (GENERATED, Generated)]);
    app.click(cx, "assistant-toggle-threads");
    app.wait_gone(cx, "assistant-thread-list");
    app.click(cx, "assistant-toggle-threads");
    app.wait_for(cx, "assistant-thread-list");
    app.click_starting(cx, &row(GENERATED));
    app.settle(cx);
    app.wait_for(cx, "assistant-composer");
    app.update(cx, |window, _| {
        assert!(
            window.try_find("assistant-thread-list").is_some(),
            "The selection closed the list"
        );
    });
}

#[gpui_kit::test]
fn sign_in_shows_its_error_until_codex_has_an_account(cx: &mut TestAppContext) {
    let (app, codex) = launch(cx, |_, codex| codex.mark("signed-out"));
    app.dispatch(cx, ToggleAssistant);
    app.wait_until(cx, "the sign-in button", REPLY_TIMEOUT, |window, _| {
        window.try_find("assistant-sign-in").is_some()
    });
    app.click(cx, "assistant-sign-in");
    app.wait_until(cx, "the sign-in error", REPLY_TIMEOUT, |window, _| {
        label(window, "assistant-sign-in-error").is_some_and(|l| l.contains("port 1455 is in use"))
    });
    codex.mark("sign-in-elsewhere");
    app.wait_until(cx, "the account", REPLY_TIMEOUT, |window, _| {
        window.try_find("assistant-sign-in-error").is_none()
            && window.try_find("assistant-sign-in").is_none()
    });
    app.open_assistant(cx);
    app.send(cx, "Hello after sign-in");
    app.wait_reply(cx, "I can help with this query");
}

#[gpui_kit::test]
fn conversation_search_fits_the_header(cx: &mut TestAppContext) {
    let (app, _codex) = launch(cx, |_, _| {});
    app.open_assistant(cx);
    app.show_threads(cx);
    app.update(cx, |window, _| {
        let search = bounds_of(window, "Search conversations");
        // A narrow pane shows the list in place of the conversation, with a
        // back button in place of the list toggle.
        let control = match window.try_find("assistant-back-to-thread") {
            Some(back) => back.bounds(),
            None => bounds_of(window, "assistant-toggle-threads"),
        };
        assert!(
            search.size.height <= control.size.height + gpui_kit::px(1.),
            "The search is taller than the header control"
        );
        let difference = f32::from(search.center().y - control.center().y).abs();
        assert!(
            difference <= 2.,
            "The search is {difference}px off the header center"
        );
    });
}

#[gpui_kit::test]
fn a_restart_does_not_restore_a_deleted_conversation(cx: &mut TestAppContext) {
    let (app, _codex) = launch(cx, |_, _| {});
    app.open_assistant(cx);
    app.send(cx, "Explain `SELECT 1` in one sentence");
    app.wait_reply(cx, "I can help with this query");
    app.wait_idle(cx);
    app.click(cx, "assistant-conversation-menu");
    app.choose(cx, "popup-menu", "Delete…");
    app.click(cx, "confirm-delete-assistant-conversation");
    app.wait_until(cx, "no conversations", Duration::from_secs(10), |_, _| {
        app.conversations().is_empty()
    });

    // The tab stays without a conversation. After a restart it starts a new one.
    let app = app.relaunch(cx);
    app.open_assistant(cx);
    app.show_conversation(cx);
    app.update(cx, |window, _| {
        assert!(
            !labels(window)
                .iter()
                .any(|l| l.contains("Codex cannot find this conversation"))
        );
    });
    app.send(cx, "Explain `SELECT 1` after restart");
    app.wait_reply(cx, "I can help with this query");
}

#[gpui_kit::test]
fn a_thread_row_shows_its_state_beside_the_title_and_its_age_at_the_end(cx: &mut TestAppContext) {
    let (app, codex) = launch(cx, |workspace, _| {
        workspace.settings.assistant.panel_width = 536.;
    });
    app.open_assistant(cx);
    app.send(cx, "Title before first reply");
    app.wait_until(cx, "the held reply", REPLY_TIMEOUT, |_, _| {
        codex.marked("first-reply-pending")
    });
    app.show_threads(cx);
    app.wait_for(cx, "assistant-thread-dot-synthetic-thread-1");
    app.update(cx, |window, _| {
        let row = bounds_of(window, "assistant-thread-synthetic-thread-1");
        let dot = bounds_of(window, "assistant-thread-dot-synthetic-thread-1");
        let place = bounds_of(window, "assistant-thread-place-synthetic-thread-1");
        let age = bounds_of(window, "assistant-thread-age-synthetic-thread-1");
        assert!(
            dot.bottom() <= place.top(),
            "The state dot is not on the title line"
        );
        let difference = f32::from(age.center().y - place.center().y).abs();
        assert!(
            difference <= 1.,
            "The age is {difference}px off the connection line"
        );
        let gap = f32::from(dot.right() - age.right()).abs();
        assert!(gap <= 1., "The state dot and the age end {gap}px apart");
        assert!(age.right() <= row.right(), "The age is outside the row");
    });
    codex.mark("first-reply-release");
}

#[gpui_kit::test]
fn pinning_and_unpinning_conversations_sorts_and_persists(cx: &mut TestAppContext) {
    let (app, _codex) = launch(cx, |workspace, _| {
        workspace.settings.assistant.panel_width = 900.;

        let warehouse = offline_profile("Warehouse");
        let warehouse_id = warehouse.id;
        workspace.profiles.push(warehouse);

        let tab1 = SavedTab::new(1, Some(warehouse_id));
        let tab1_id = tab1.id;
        let mut tab2 = SavedTab::new(2, Some(warehouse_id));
        tab2.title = "Second".into();
        let tab2_id = tab2.id;
        workspace.tabs = vec![tab1, tab2];
        workspace.active_tab = 0;

        let mut old =
            AssistantConversation::new("thread-old", AssistantExecutionMode::AskBeforeRunning);
        old.title = "Older thread".into();
        old.title_source = AssistantTitleSource::User;
        old.last_activity = 100;
        old.tab_id = Some(tab1_id);

        let mut newer =
            AssistantConversation::new("thread-new", AssistantExecutionMode::AskBeforeRunning);
        newer.title = "Newer thread".into();
        newer.title_source = AssistantTitleSource::User;
        newer.last_activity = 200;
        newer.tab_id = Some(tab2_id);

        workspace.assistant.conversations = vec![old, newer];
    });
    app.open_assistant(cx);
    app.dispatch(cx, ToggleSidebar);
    app.wait_gone(cx, "add-connection");
    app.wait_for(cx, "assistant-thread-thread-old");
    app.wait_for(cx, "assistant-thread-thread-new");

    // Before pinning, newer thread sits above older thread.
    app.update(cx, |window, _| {
        let old_bounds = bounds_of(window, "assistant-thread-thread-old");
        let new_bounds = bounds_of(window, "assistant-thread-thread-new");
        assert!(new_bounds.top() < old_bounds.top());
    });

    // Pin thread-old from the conversation actions menu.
    app.click(cx, "assistant-conversation-menu");
    app.choose(cx, "popup-menu", "Pin");
    app.wait_for(cx, "assistant-thread-pin-thread-old");
    app.update(cx, |window, _| {
        let old_bounds = bounds_of(window, "assistant-thread-thread-old");
        let new_bounds = bounds_of(window, "assistant-thread-thread-new");
        assert!(old_bounds.top() < new_bounds.top());
        let height_diff = f32::from(old_bounds.size.height - new_bounds.size.height).abs();
        assert!(
            height_diff <= 1.,
            "Pin divider shrank the first unpinned button by {height_diff}px"
        );
    });

    // Pin state persists across restart.
    let app = app.relaunch(cx);
    app.open_assistant(cx);
    app.wait_for(cx, "assistant-thread-pin-thread-old");
    app.update(cx, |window, _| {
        let old_bounds = bounds_of(window, "assistant-thread-thread-old");
        let new_bounds = bounds_of(window, "assistant-thread-thread-new");
        assert!(old_bounds.top() < new_bounds.top());
    });

    // Unpin restores chronological order.
    app.click(cx, "assistant-conversation-menu");
    app.choose(cx, "popup-menu", "Unpin");
    app.wait_gone(cx, "assistant-thread-pin-thread-old");
    app.update(cx, |window, _| {
        let old_bounds = bounds_of(window, "assistant-thread-thread-old");
        let new_bounds = bounds_of(window, "assistant-thread-thread-new");
        assert!(new_bounds.top() < old_bounds.top());
    });
}

#[gpui_kit::test]
fn connection_filter_scopes_thread_list_to_active_tab_connection(cx: &mut TestAppContext) {
    let warehouse = offline_profile("Warehouse");
    let warehouse_id = warehouse.id;
    let analytics = offline_profile("Analytics");
    let analytics_id = analytics.id;
    let empty_conn = offline_profile("Empty Conn");
    let empty_id = empty_conn.id;

    let (app, _codex) = launch(cx, |workspace, _| {
        workspace.profiles = vec![warehouse, analytics, empty_conn];

        let mut warehouse_tab = SavedTab::new(1, Some(warehouse_id));
        warehouse_tab.title = "Warehouse Tab".into();
        let warehouse_tab_id = warehouse_tab.id;
        let mut analytics_tab = SavedTab::new(2, Some(analytics_id));
        analytics_tab.title = "Analytics Tab".into();
        let analytics_tab_id = analytics_tab.id;
        let mut empty_tab = SavedTab::new(3, Some(empty_id));
        empty_tab.title = "Empty Tab".into();
        workspace.tabs = vec![warehouse_tab, analytics_tab, empty_tab];
        workspace.active_tab = 0;

        let mut c_wh_open =
            AssistantConversation::new("thread-wh-open", AssistantExecutionMode::AskBeforeRunning);
        c_wh_open.title = "Warehouse Open".into();
        c_wh_open.title_source = AssistantTitleSource::User;
        c_wh_open.last_activity = 300;
        c_wh_open.tab_id = Some(warehouse_tab_id);

        let mut c_wh_detached = AssistantConversation::new(
            "thread-wh-detached",
            AssistantExecutionMode::AskBeforeRunning,
        );
        c_wh_detached.title = "Warehouse Detached".into();
        c_wh_detached.title_source = AssistantTitleSource::User;
        c_wh_detached.last_activity = 200;
        c_wh_detached.detached_profile = Some(warehouse_id);

        let mut c_analytics = AssistantConversation::new(
            "thread-analytics",
            AssistantExecutionMode::AskBeforeRunning,
        );
        c_analytics.title = "Analytics Thread".into();
        c_analytics.title_source = AssistantTitleSource::User;
        c_analytics.last_activity = 250;
        c_analytics.tab_id = Some(analytics_tab_id);

        workspace.assistant.conversations = vec![c_wh_open, c_wh_detached, c_analytics];
    });
    app.open_assistant(cx);
    app.show_threads(cx);
    app.wait_for(cx, "assistant-thread-thread-wh-open");
    app.wait_for(cx, "assistant-thread-thread-wh-detached");
    app.wait_for(cx, "assistant-thread-thread-analytics");

    // Enable connection filter on Warehouse: keeps attached & detached Warehouse threads, hides Analytics.
    app.update(cx, |window, _| {
        assert_eq!(
            window.find("assistant-thread-connection-filter").checked(),
            Some(false)
        );
    });
    app.click(cx, "assistant-thread-connection-filter");
    app.wait_gone(cx, "assistant-thread-thread-analytics");
    app.update(cx, |window, _| {
        assert_eq!(
            window.find("assistant-thread-connection-filter").checked(),
            Some(true)
        );
        assert!(window.try_find("assistant-thread-thread-wh-open").is_some());
        assert!(
            window
                .try_find("assistant-thread-thread-wh-detached")
                .is_some()
        );
    });

    // Switch to Analytics connection: shows only Analytics thread.
    app.click(cx, connection_row(analytics_id));
    app.wait_for(cx, "assistant-thread-thread-analytics");
    app.wait_gone(cx, "assistant-thread-thread-wh-open");
    app.update(cx, |window, _| {
        assert!(
            window
                .try_find("assistant-thread-thread-wh-detached")
                .is_none()
        );
    });

    // Switch to Empty Conn: shows connection-specific empty state.
    app.click(cx, connection_row(empty_id));
    app.wait_until(cx, "connection empty state", REPLY_TIMEOUT, |window, _| {
        labels(window)
            .iter()
            .any(|l| l.contains("No conversations for this connection"))
            && window.try_find("assistant-thread-list-empty").is_some()
    });
    app.update(cx, |window, _| {
        assert!(
            window
                .try_find("assistant-thread-thread-analytics")
                .is_none()
        );
    });

    // Turn filter off: all conversations reappear.
    app.click(cx, "assistant-thread-connection-filter");
    app.wait_for(cx, "assistant-thread-thread-wh-open");
    app.wait_for(cx, "assistant-thread-thread-wh-detached");
    app.wait_for(cx, "assistant-thread-thread-analytics");
}

#[gpui_kit::test]
fn connection_filter_is_disabled_without_an_active_connection(cx: &mut TestAppContext) {
    let (app, _codex) = launch(cx, |workspace, _| {
        workspace.profiles.clear();
        workspace.tabs = vec![SavedTab::new(1, None)];
        workspace.active_tab = 0;
        let mut detached =
            AssistantConversation::new("thread-detached", AssistantExecutionMode::AskBeforeRunning);
        detached.title = "Detached Thread".into();
        detached.title_source = AssistantTitleSource::User;
        detached.last_activity = 100;
        workspace.assistant.conversations = vec![detached];
    });
    app.open_assistant(cx);
    app.show_threads(cx);
    app.wait_for(cx, "assistant-thread-thread-detached");

    // Filter button is explicitly disabled (no click action) and clicking it
    // does not toggle it on or hide the conversation.
    app.update(cx, |window, _| {
        let filter = window.find("assistant-thread-connection-filter");
        assert!(!filter.is_clickable());
        assert_eq!(filter.checked(), Some(false));
    });
    app.click(cx, "assistant-thread-connection-filter");
    app.settle(cx);
    app.update(cx, |window, _| {
        let filter = window.find("assistant-thread-connection-filter");
        assert!(!filter.is_clickable());
        assert_eq!(filter.checked(), Some(false));
        assert!(
            window
                .try_find("assistant-thread-thread-detached")
                .is_some()
        );
    });
}

#[gpui_kit::test]
fn pinning_works_while_busy_and_for_other_harness_conversations(cx: &mut TestAppContext) {
    let (app, codex) = launch(cx, |workspace, _| {
        workspace.settings.assistant.panel_width = 900.;

        let mut claude =
            AssistantConversation::new("thread-claude", AssistantExecutionMode::AskBeforeRunning);
        claude.harness = qrow::model::AssistantHarness::Claude;
        claude.title = "Claude Review".into();
        claude.title_source = AssistantTitleSource::User;
        claude.last_activity = 50;
        workspace.assistant.conversations.push(claude);
    });
    app.open_assistant(cx);
    app.dispatch(cx, ToggleSidebar);
    app.wait_gone(cx, "add-connection");
    app.send(cx, "Title before first reply Hold title generation");
    app.wait_until(cx, "held busy reply", REPLY_TIMEOUT, |_, _| {
        codex.marked("first-reply-pending")
    });

    // Pin the busy active Codex conversation from the header menu.
    app.click(cx, "assistant-conversation-menu");
    app.choose(cx, "popup-menu", "Pin");
    app.wait_for(cx, "assistant-thread-pin-synthetic-thread-1");

    // Pin the other-harness (Claude) conversation from its thread-list context menu.
    app.wait_for(cx, "assistant-thread-thread-claude");
    app.update(cx, |window, cx| {
        let target = window.find("assistant-thread-thread-claude");
        crate::support::pointer_click(window, &target, gpui_kit::MouseButton::Right, cx);
    });
    app.wait_for(cx, "popup-menu");
    app.choose(cx, "popup-menu", "Pin");
    app.wait_for(cx, "assistant-thread-pin-thread-claude");

    codex.mark("title-generation-release");
    codex.mark("first-reply-release");
}

#[gpui_kit::test]
fn transcript_search_finds_unopened_saved_messages_and_ranks_title_matches_first(
    cx: &mut TestAppContext,
) {
    let (directory, codex) = FakeCodex::new();
    let profile = offline_profile("Warehouse");
    let tab = SavedTab::new(1, Some(profile.id));

    let mut body_conv =
        AssistantConversation::new("thread-body", AssistantExecutionMode::AskBeforeRunning);
    body_conv.title = "Quarterly Review".into();
    body_conv.title_source = AssistantTitleSource::User;
    body_conv.last_activity = 300;
    body_conv.detached_profile = Some(profile.id);

    let mut title_conv =
        AssistantConversation::new("thread-title", AssistantExecutionMode::AskBeforeRunning);
    title_conv.title = "unique_metric_alpha breakdown".into();
    title_conv.title_source = AssistantTitleSource::User;
    title_conv.last_activity = 100;
    title_conv.detached_profile = Some(profile.id);

    let mut workspace = codex.workspace(Workspace::default());
    workspace.tabs = vec![tab];
    workspace.profiles = vec![profile];
    workspace.assistant.conversations = vec![body_conv, title_conv];
    let transcripts_dir = qrow::storage::transcripts_directory(directory.path());
    let store = qrow::assistant::transcripts::TranscriptStore::new(transcripts_dir).unwrap();
    store.save_transcript(
        "thread-body",
        qrow::assistant::transcripts::StoredTranscript {
            entries: vec![qrow::assistant::transcripts::StoredEntry {
                id: uuid::Uuid::new_v4(),
                speaker: qrow::assistant::transcripts::StoredSpeaker::User,
                text: "Please analyze unique_metric_alpha across regions".into(),
                turn_id: Some("turn-1".into()),
                tool: None,
                detail: None,
                structured: None,
                retry_prompt: None,
                retry_mentions: Vec::new(),
            }],
            older_cursor: None,
        },
    );
    assert!(store.flush(Duration::from_secs(5)));
    drop(store);

    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.show_threads(cx);
    app.wait_for(cx, "assistant-thread-thread-body");
    app.wait_for(cx, "assistant-thread-thread-title");

    // Search for a term present in thread-title's title and thread-body's unopened saved transcript.
    app.fill_labelled(cx, "Search conversations", "unique_metric_alpha");
    app.wait_for(cx, "assistant-thread-match-thread-body");
    app.wait_for(cx, "assistant-thread-thread-title");

    // Title match ranks ahead of body-only match even though thread-body has newer last_activity,
    // and the body-match row exposes the matched snippet in its accessible label.
    app.update(cx, |window, _| {
        let title_bounds = bounds_of(window, "assistant-thread-thread-title");
        let body_bounds = bounds_of(window, "assistant-thread-thread-body");
        assert!(title_bounds.top() < body_bounds.top());
        let body_label = label(window, "assistant-thread-thread-body").unwrap();
        assert!(
            body_label.contains("matches message:") && body_label.contains("unique_metric_alpha"),
            "Expected body match snippet in accessible label, got {body_label:?}"
        );
    });

    // Pinning the body-only match moves it above the unpinned title match.
    app.update(cx, |window, cx| {
        let target = window.find("assistant-thread-thread-body");
        crate::support::pointer_click(window, &target, gpui_kit::MouseButton::Right, cx);
    });
    app.wait_for(cx, "popup-menu");
    app.choose(cx, "popup-menu", "Pin");
    app.wait_for(cx, "assistant-thread-pin-thread-body");
    app.update(cx, |window, _| {
        let title_bounds = bounds_of(window, "assistant-thread-thread-title");
        let body_bounds = bounds_of(window, "assistant-thread-thread-body");
        assert!(body_bounds.top() < title_bounds.top());
    });
}
