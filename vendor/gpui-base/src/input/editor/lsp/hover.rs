use anyhow::Result;
use gpui::{App, Context, MouseMoveEvent, Task, Window};
use instant::Duration;
use ropey::Rope;

use crate::input::{EditorMode, HoverPopoverState, InputBaseState, RopeExt};

/// Hover provider
///
/// https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_hover
pub trait HoverProvider {
    /// textDocument/hover
    ///
    /// https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#textDocument_hover
    fn hover(
        &self,
        _text: &Rope,
        _offset: usize,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<Option<lsp_types::Hover>>>;

    /// Qrow patch: the pointer left the text, so a hover that the provider
    /// shows itself must close.
    fn hover_ended(&self, _window: &mut Window, _cx: &mut App) {}
}

impl InputBaseState<EditorMode> {
    /// Handle hover trigger LSP request.
    ///
    /// `offset` is the glyph under the pointer, or `None` when the pointer is
    /// not over text. Then the hover ends.
    pub(super) fn handle_hover_popover(
        &mut self,
        offset: Option<usize>,
        window: &mut Window,
        cx: &mut Context<InputBaseState<EditorMode>>,
    ) {
        if self.selecting {
            return;
        }

        let Some(provider) = self.extras.lsp.hover_provider.clone() else {
            return;
        };

        let Some(offset) = offset else {
            self.extras.lsp._hover_task = Task::ready(Ok(()));
            self.extras.hover_popover = None;
            provider.hover_ended(window, cx);
            return;
        };

        if let Some(hover_popover) = self.extras.hover_popover.as_ref() {
            if hover_popover.symbol_range.contains(&offset) {
                return;
            }
        }

        // Currently not implemented.
        let task = provider.hover(&self.text, offset, window, cx);
        let mut symbol_range = self.text.word_range(offset).unwrap_or(offset..offset);
        let editor = cx.entity();
        let should_delay = self.extras.hover_popover.is_none();
        self.extras.lsp._hover_task = cx.spawn_in(window, async move |_, cx| {
            if should_delay {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
            }

            let result = task.await?;

            _ = editor.update(cx, |editor, cx| {
                match result {
                    Some(hover) => {
                        if let Some(range) = hover.range {
                            let start = editor.text.position_to_offset(&range.start);
                            let end = editor.text.position_to_offset(&range.end);
                            symbol_range = start..end;
                        }
                        editor.extras.hover_popover = Some(HoverPopoverState {
                            symbol_range,
                            hover,
                        });
                    }
                    None => {
                        editor.extras.hover_popover = None;
                    }
                }
                cx.notify();
            });

            Ok(())
        });
    }

    /// `offset` is the glyph under the pointer, or `None` when the pointer is
    /// not over text.
    pub(crate) fn handle_mouse_move(
        &mut self,
        offset: Option<usize>,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.modifiers.alt {
            self.clear_hover_state(cx);
            return;
        }
        if event.modifiers.secondary() {
            if let Some(offset) = offset {
                self.handle_hover_definition(offset, window, cx);
            } else {
                // A request that has not answered yet must not underline later.
                self.extras.lsp._hover_task = Task::ready(Ok(()));
                self.extras.hover_definition.clear();
            }
        } else {
            self.extras.hover_definition.clear();
            self.handle_hover_popover(offset, window, cx);
        }
        cx.notify();
    }

    pub fn clear_hover_state(&mut self, cx: &mut Context<Self>) {
        let changed =
            !self.extras.hover_definition.is_empty() || self.extras.hover_popover.is_some();
        self.extras.hover_definition.clear();
        self.extras.hover_popover = None;
        self.extras.lsp._hover_task = Task::ready(Ok(()));
        if changed {
            cx.notify();
        }
    }
}
