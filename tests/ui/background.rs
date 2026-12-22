//! Closing the window: Qrow keeps running, or quits.
use crate::support::{TestApp, present, shows};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext, VisualTestContext};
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

/// The switch is off until the user turns it on, and its help text says what
/// happens to the window.
#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn settings_turn_keep_running_on_and_off(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, workspace(None));
    app.dispatch(cx, OpenSettings);
    app.settings_page(cx, "General");
    assert!(app.update(cx, |window, _| shows(
        window,
        "Minimize on close. Queries and MCP access continue."
    )));
    app.click(cx, "keep-running-on-close");
    app.wait_saved(cx, "keep running on", |workspace| {
        workspace.settings.keep_running == Some(true)
    });
    close(&app, cx);
    assert!(!asks(&app, cx) && !quitting(&app, cx));
    assert_eq!(app.hides.get(), 1);

    app.click(cx, "keep-running-on-close");
    app.wait_saved(cx, "keep running off", |workspace| {
        workspace.settings.keep_running == Some(false)
    });
    close(&app, cx);
    assert!(quitting(&app, cx) && !asks(&app, cx));
    assert_eq!(app.hides.get(), 1);
}

/// Linux restores a minimized window to full screen, so Qrow asks for the
/// minimize at once and does not leave full screen. The test platform only
/// counts the request; it does not minimize a window.
#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn a_close_asks_to_minimize_without_leaving_full_screen(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, workspace(Some(true)));
    app.update(cx, |window, _| window.toggle_fullscreen());
    close(&app, cx);
    assert_eq!(app.hides.get(), 1);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(4));
    cx.run_until_parked();
    assert!(app.update(cx, |window, _| window.is_fullscreen()));
    assert_eq!(app.hides.get(), 1);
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

/// The end of the fade closes the palette, not the question above it.
#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn a_fading_palette_does_not_close_the_first_close_question(cx: &mut TestAppContext) {
    let mut workspace = workspace(None);
    workspace.settings.smooth_transitions = true;
    let app = TestApp::launch(cx, workspace);
    cx.update(|cx| cx.set_reduce_motion(false));
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    app.press(cx, "escape");
    close(&app, cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    app.wait_gone(cx, "command-palette");
    assert!(asks(&app, cx), "The question stays on screen");
    cx.update(|cx| cx.set_reduce_motion(true));
    app.click(cx, "keep-running");
    assert_eq!(app.hides.get(), 1);
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_failed_quit_keeps_its_error_on_screen(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;
    let app = TestApp::launch(cx, workspace(Some(true)));
    let directory = app.data_dir().to_owned();
    let allow_writes = |mode| {
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    app.type_sql(cx, "SELECT 'unsaved'");
    app.update(cx, |window, _| window.toggle_fullscreen());
    close(&app, cx);
    // macOS leaves full screen first. Other platforms hide at once.
    let hides = app.hides.get();
    assert_eq!(hides, usize::from(cfg!(not(target_os = "macos"))));
    allow_writes(0o500);
    app.dispatch(cx, Quit);
    app.wait_for(cx, "keep-editing");
    allow_writes(0o700);
    // The delayed hide of the first close must not hide the error.
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(4));
    cx.run_until_parked();
    assert_eq!(app.hides.get(), hides);
    // A new close or quit waits for the answer.
    close(&app, cx);
    app.dispatch(cx, Quit);
    assert_eq!(app.hides.get(), hides);
    assert!(!quitting(&app, cx));
    app.click(cx, "keep-editing");
    app.wait_gone(cx, "keep-editing");
    close(&app, cx);
    assert_eq!(app.hides.get(), hides + 1);
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_failed_quit_can_save_again(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;
    let app = TestApp::launch(cx, workspace(Some(true)));
    let directory = app.data_dir().to_owned();
    let allow_writes = |mode| {
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    app.type_sql(cx, "SELECT 'unsaved'");
    allow_writes(0o500);
    app.dispatch(cx, Quit);
    app.wait_for(cx, "retry-save-and-quit");
    allow_writes(0o700);
    app.click(cx, "retry-save-and-quit");
    assert!(quitting(&app, cx));
    app.wait_saved(cx, "the SQL", |workspace| {
        workspace
            .tabs
            .iter()
            .any(|tab| tab.sql == "SELECT 'unsaved'")
    });
}

/// The setting is no answer to a question that is open in the main window.
#[cfg(not(target_os = "windows"))]
#[gpui_kit::test]
fn the_setting_keeps_an_open_quit_question_on_screen(cx: &mut TestAppContext) {
    use std::sync::{Arc, atomic::AtomicBool};
    let app = TestApp::launch(cx, workspace(Some(false)));
    let cancel = Arc::new(AtomicBool::new(false));
    let guard = cx.update(|cx| cx.global::<qrow::ui::ExportJobs>().register(cancel));
    app.dispatch(cx, OpenSettings);
    app.settings_page(cx, "General");
    close(&app, cx);
    assert!(app.update_main(cx, |window, _| present(window, &"keep-working".into())));
    app.click(cx, "keep-running-on-close");
    app.wait_saved(cx, "keep running on", |workspace| {
        workspace.settings.keep_running == Some(true)
    });
    close(&app, cx);
    assert_eq!(app.hides.get(), 0);
    drop(guard);
}

/// The question belongs to the window that asked, and goes away with it.
#[gpui_kit::test]
fn quit_asks_again_after_the_settings_window_closed_with_its_question(cx: &mut TestAppContext) {
    use std::sync::{Arc, atomic::AtomicBool};
    let app = TestApp::launch(cx, workspace(Some(true)));
    let cancel = Arc::new(AtomicBool::new(false));
    let guard = cx.update(|cx| cx.global::<qrow::ui::ExportJobs>().register(cancel));
    app.dispatch(cx, OpenSettings);
    app.update(cx, |window, cx| window.dispatch_action(Box::new(Quit), cx));
    app.wait_for(cx, "keep-working");
    let settings = app.settings_window(cx).expect("Settings is open");
    if VisualTestContext::from_window(settings, cx).simulate_close() {
        cx.update_window(settings, |_, window, _| window.remove_window())
            .unwrap();
    }
    cx.run_until_parked();
    assert!(app.settings_window(cx).is_none());
    app.dispatch(cx, Quit);
    app.wait_for(cx, "keep-working");
    drop(guard);
}

/// The menu bar still works while a question covers the palette.
#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn the_palette_does_not_take_the_keyboard_from_a_question(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, workspace(None));
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    close(&app, cx);
    app.wait_for(cx, "keep-running");
    app.dispatch(cx, qrow::ui::OpenCommandPalette);
    app.press(cx, "escape");
    app.wait_gone(cx, "keep-running");
    close(&app, cx);
    app.wait_for(cx, "keep-running");
    app.click(cx, "keep-running");
    assert_eq!(app.hides.get(), 1);
}

/// A menu that was open before the question can still start an edit.
#[gpui_kit::test]
fn a_connection_does_not_open_below_a_question(cx: &mut TestAppContext) {
    use std::sync::{Arc, atomic::AtomicBool};
    let profile = crate::support::offline_profile("Synthetic");
    let row = crate::support::connection_row(profile.id);
    let mut workspace = workspace(Some(true));
    workspace.profiles = vec![profile];
    let app = TestApp::launch(cx, workspace);
    let cancel = Arc::new(AtomicBool::new(false));
    let guard = cx.update(|cx| cx.global::<qrow::ui::ExportJobs>().register(cancel));
    app.context_menu(cx, row);
    app.dispatch(cx, Quit);
    app.wait_for(cx, "keep-working");
    app.choose(cx, "popup-menu", "Edit");
    app.click(cx, "keep-working");
    app.wait_gone(cx, "keep-working");
    // No invisible form keeps the palette closed.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    drop(guard);
}
