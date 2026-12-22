//! Closing the window: Qrow keeps running, or quits.
use crate::support::{TestApp, present, shows};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{TestAppContext, VisualTestContext};
use qrow::{
    model::{Settings, Workspace},
    ui::{OpenSettings, Quit},
};

const QUITTING: &str = "Saving workspace before quitting…";

fn workspace(keep_running: Option<bool>) -> Workspace {
    Workspace {
        settings: Settings {
            keep_running,
            ..Settings::default()
        },
        ..Workspace::default()
    }
}

/// Clicks the close button of the system. The window must veto the close: it
/// hides, or it quits after its save.
fn close(app: &TestApp, cx: &mut TestAppContext) {
    let closed = VisualTestContext::from_window(app.window, cx).simulate_close();
    assert!(!closed, "The platform must not remove the window");
    app.update(cx, |window, cx| window.render_frame(cx));
}

fn quitting(app: &TestApp, cx: &mut TestAppContext) -> bool {
    app.update_main(cx, |window, _| shows(window, QUITTING))
}

fn asks(app: &TestApp, cx: &mut TestAppContext) -> bool {
    app.update_main(cx, |window, _| present(window, &"keep-running".into()))
}

#[gpui_kit::test]
fn a_closed_window_hides_each_time_and_keeps_its_sql(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, workspace(Some(true)));
    app.type_sql(cx, "SELECT 'kept'");
    close(&app, cx);
    close(&app, cx);
    assert_eq!(app.hides.get(), 2);
    assert!(!asks(&app, cx) && !quitting(&app, cx));
    // The hidden window still saves.
    app.wait_saved(cx, "the SQL of a hidden window", |workspace| {
        workspace.tabs.iter().any(|tab| tab.sql == "SELECT 'kept'")
    });
}

#[gpui_kit::test]
fn quit_does_not_hide_the_window(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, workspace(Some(true)));
    app.dispatch(cx, Quit);
    assert!(quitting(&app, cx));
    assert_eq!(app.hides.get(), 0);
}

#[gpui_kit::test]
fn close_quits_when_keep_running_is_off(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, workspace(Some(false)));
    close(&app, cx);
    assert!(quitting(&app, cx) && !asks(&app, cx));
    assert_eq!(app.hides.get(), 0);
}

#[gpui_kit::test]
fn the_demo_quits(cx: &mut TestAppContext) {
    let app = TestApp::launch_demo(cx);
    close(&app, cx);
    assert!(!asks(&app, cx));
    assert_eq!(app.hides.get(), 0);
}

/// Other platforms quit until the user turns on Keep Running.
#[cfg(not(target_os = "macos"))]
#[gpui_kit::test]
fn close_quits_by_default(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, workspace(None));
    close(&app, cx);
    assert!(quitting(&app, cx) && !asks(&app, cx));
    assert_eq!(app.hides.get(), 0);
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn the_first_close_asks_and_remembers_keep_running(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, workspace(None));
    close(&app, cx);
    app.wait_for(cx, "keep-running");
    // A second close does not open a second dialog or hide the question.
    close(&app, cx);
    assert_eq!(app.hides.get(), 0);
    // Escape keeps the window open and decides nothing.
    app.press(cx, "escape");
    app.wait_gone(cx, "keep-running");
    assert_eq!(app.saved().settings.keep_running, None);

    close(&app, cx);
    app.wait_for(cx, "keep-running");
    app.click(cx, "keep-running");
    assert_eq!(app.hides.get(), 1);
    app.wait_saved(cx, "the choice", |workspace| {
        workspace.settings.keep_running == Some(true)
    });
    close(&app, cx);
    assert!(!asks(&app, cx));
    assert_eq!(app.hides.get(), 2);
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn the_first_close_can_quit_and_remembers_it(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, workspace(None));
    close(&app, cx);
    app.wait_for(cx, "quit-on-close");
    app.click(cx, "quit-on-close");
    assert!(quitting(&app, cx));
    assert_eq!(app.hides.get(), 0);
    app.wait_saved(cx, "the choice", |workspace| {
        workspace.settings.keep_running == Some(false)
    });
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn settings_turn_keep_running_off(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, workspace(None));
    app.dispatch(cx, OpenSettings);
    app.settings_page(cx, "General");
    app.click(cx, "keep-running-on-close");
    app.wait_saved(cx, "keep running off", |workspace| {
        workspace.settings.keep_running == Some(false)
    });
    close(&app, cx);
    assert!(quitting(&app, cx) && !asks(&app, cx));
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn a_full_screen_window_leaves_full_screen_before_it_hides(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, workspace(Some(true)));
    app.update(cx, |window, _| window.toggle_fullscreen());
    assert!(app.update(cx, |window, _| window.is_fullscreen()));
    close(&app, cx);
    // A second close must not return the window to full screen.
    close(&app, cx);
    assert_eq!(app.hides.get(), 0);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(4));
    cx.run_until_parked();
    assert!(!app.update(cx, |window, _| window.is_fullscreen()));
    assert_eq!(app.hides.get(), 1);
}

/// A finished save closes the topmost dialog. The question must not be it.
#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn the_first_close_waits_for_a_connection_save(cx: &mut TestAppContext) {
    use super::connections::{fill_connection, open_new_connection};
    let app = TestApp::launch(cx, workspace(None));
    open_new_connection(&app, cx);
    fill_connection(&app, cx, "Synthetic");
    let credentials = app.credentials.clone();
    let held = credentials.saves.lock().unwrap();
    app.click(cx, "save-profile");
    close(&app, cx);
    assert!(!asks(&app, cx));
    drop(held);
    app.wait_saved(cx, "the connection", |workspace| {
        !workspace.profiles.is_empty()
    });
    app.wait_gone(cx, "save-profile");
    close(&app, cx);
    app.wait_for(cx, "keep-running");
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn a_quit_while_leaving_full_screen_keeps_its_question_on_screen(cx: &mut TestAppContext) {
    use std::sync::{Arc, atomic::AtomicBool};
    let app = TestApp::launch(cx, workspace(Some(true)));
    let cancel = Arc::new(AtomicBool::new(false));
    let guard = cx.update(|cx| cx.global::<qrow::ui::ExportJobs>().register(cancel));
    app.update(cx, |window, _| window.toggle_fullscreen());
    close(&app, cx);
    app.dispatch(cx, Quit);
    app.wait_for(cx, "keep-working");
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(4));
    cx.run_until_parked();
    assert_eq!(app.hides.get(), 0);
    // After the answer, a new close hides the window.
    app.click(cx, "keep-working");
    app.wait_gone(cx, "keep-working");
    close(&app, cx);
    assert_eq!(app.hides.get(), 1);
    drop(guard);
}
