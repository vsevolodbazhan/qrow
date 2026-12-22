//! Closing the window can leave Qrow running, so queries, sessions, exports,
//! and MCP access continue. The window keeps its state while it is hidden.
use super::*;

const FULL_SCREEN_EXIT_CHECK: Duration = Duration::from_millis(50);
const FULL_SCREEN_EXIT_CHECKS: usize = 60;
/// The end of the animation, after the window reports its new state.
const FULL_SCREEN_EXIT_REST: Duration = Duration::from_millis(700);

impl Qrow {
    /// The user closes the window. Qrow hides it, or quits.
    pub(super) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The demo has no work to continue. A window that cannot save must
        // show its unsaved edits, not hide them.
        if self.demo || self.saver.is_none() || !self.settings.keeps_running() {
            self.request_user_quit(window, cx);
            return;
        }
        if self.pending_quit.is_some() || self.quit_confirmed || self.quit_warning_open {
            return;
        }
        if self.settings.keep_running.is_none() {
            // A finished save closes the topmost dialog, which must be its form.
            if self.form.as_ref().is_some_and(|form| form.saving.is_some()) {
                self.message =
                    Some("Wait for the connection to finish saving, then close again.".into());
                cx.notify();
                return;
            }
            self.confirm_keep_running(window, cx);
        } else {
            self.hide_closed_window(window, cx);
        }
    }

    /// Hides the window. macOS keeps a hidden full-screen window on its
    /// space, so the window first leaves full screen.
    fn hide_closed_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.leaving_full_screen {
            return;
        }
        let hide = self.hide_window.clone();
        if !cfg!(target_os = "macos") || !window.is_fullscreen() {
            hide(window, cx);
            return;
        }
        self.leaving_full_screen = true;
        window.toggle_fullscreen();
        cx.spawn_in(window, async move |this, cx| {
            // The system animates the change and ignores a hide during it.
            for _ in 0..FULL_SCREEN_EXIT_CHECKS {
                cx.background_executor().timer(FULL_SCREEN_EXIT_CHECK).await;
                if !cx.update(|window, _| window.is_fullscreen())? {
                    break;
                }
            }
            cx.background_executor().timer(FULL_SCREEN_EXIT_REST).await;
            this.update_in(cx, |this, window, cx| {
                this.leaving_full_screen = false;
                // A quit during the animation can show a question.
                let quitting =
                    this.quit_warning_open || this.pending_quit.is_some() || this.quit_confirmed;
                if !quitting && !window.is_fullscreen() {
                    hide(window, cx);
                }
            })
        })
        .detach();
    }

    /// Asks one time, because the window disappears but Qrow does not stop.
    fn confirm_keep_running(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quit_warning_open = true;
        let description = if self.mcp.enabled() {
            "Queries, sessions, and MCP access continue after the window closes. You can change this in Settings."
        } else {
            "Queries and sessions continue after the window closes. You can change this in Settings."
        };
        let dismiss = cx.weak_entity();
        let quit = cx.weak_entity();
        let keep = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let dismiss = dismiss.clone();
            let quit = quit.clone();
            let keep = keep.clone();
            alert
                .title("Keep Qrow running?")
                .description(description)
                .width(px(560.))
                .on_close(move |_, _, cx| {
                    let _ = dismiss.update(cx, |this, cx| {
                        this.quit_warning_open = false;
                        cx.notify();
                    });
                })
                .footer(
                    DialogFooter::new()
                        .justify_end()
                        .child(Button::new("quit-on-close").label("Quit").on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                let _ = quit.update(cx, |this, cx| {
                                    this.choose_keep_running(false, cx);
                                    this.request_user_quit(window, cx);
                                });
                            },
                        ))
                        .child(
                            Button::new("keep-running")
                                .primary()
                                .label("Keep running")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = keep.update(cx, |this, cx| {
                                        this.choose_keep_running(true, cx);
                                        this.request_close(window, cx);
                                    });
                                }),
                        ),
                )
        });
        cx.notify();
    }

    pub(super) fn choose_keep_running(&mut self, keep: bool, cx: &mut Context<Self>) {
        self.quit_warning_open = false;
        self.settings.keep_running = Some(keep);
        self.changed(cx);
    }
}
