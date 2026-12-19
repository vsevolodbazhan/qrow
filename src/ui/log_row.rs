//! One entry of the tab Logs or of Activity: time, severity, source, message,
//! and actions in fixed lanes, so that entries scan as rows. Time and SQL use
//! the Logs font; the message and the source use the interface font.

use gpui_kit::base::{SelectableText, TextSelectionEvent, TextSelectionHandle};
use gpui_kit::component::tooltip::{ManagedTooltipExt as _, Tooltip};
use gpui_kit::component::{
    ActiveTheme, ElementExt as _, Icon, IconName, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::{cell::Cell, rc::Rc, time::SystemTime};

use crate::logs::timestamp_label;

/// The selection order of the parts of one entry.
const PARTS: u64 = 4;
/// The hover group of a row, for actions that show on hover.
pub(super) const ROW_GROUP: &str = "log-row";
/// The lines that a collapsed code block of an entry shows.
pub(super) const PREVIEW_LINES: usize = 5;
/// The characters that a collapsed code block shows before fading out, so a
/// long single-line query also collapses.
pub(super) const PREVIEW_CHARS: usize = 600;

/// The code block of `message`: the lines after its first line, if any.
pub(super) fn code_block(message: &str) -> Option<&str> {
    message.split_once('\n').map(|(_, body)| body)
}

/// Whether the code block of `message` is longer than a collapsed block.
pub(super) fn has_long_code_block(message: &str) -> bool {
    code_block(message).is_some_and(|body| {
        body.lines().nth(PREVIEW_LINES).is_some() || body.chars().nth(PREVIEW_CHARS).is_some()
    })
}

/// Cache measured connection-name widths across log rows so scrolling or
/// repainting doesn't re-shape the same source name on every row.
fn cached_source_width(
    source: &SharedString,
    style: &TextStyle,
    size: Pixels,
    window: &Window,
) -> Pixels {
    use std::cell::RefCell;
    use std::collections::HashMap;
    type CacheKey = (SharedString, SharedString, u32);
    const MAX_ENTRIES: usize = 256;
    thread_local! {
        static CACHE: RefCell<HashMap<CacheKey, Pixels>> = RefCell::new(HashMap::new());
    }
    let key = (
        source.clone(),
        style.font_family.clone(),
        f32::from(size).to_bits(),
    );
    CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if let Some(&width) = map.get(&key) {
            return width;
        }
        let width = window
            .text_system()
            .shape_line(source.clone(), size, &[style.to_run(source.len())], None)
            .width;
        if map.len() >= MAX_ENTRIES {
            map.clear();
        }
        map.insert(key, width);
        width
    })
}

/// The selection of one part of a row, kept while the row is drawn. A change
/// of it draws the list again, so that a drag shows the selection while it
/// grows.
struct PartSelection {
    handle: TextSelectionHandle,
    text: SharedString,
    _changes: Subscription,
}

/// The selectable text `text` of the part `key` of the current row.
fn selectable(
    key: &'static str,
    text: impl Into<SharedString>,
    order: u64,
    window: &mut Window,
    cx: &mut App,
) -> SelectableText {
    let text = text.into();
    let state = window.use_keyed_state(key, cx, |_, cx| {
        let handle = TextSelectionHandle::new(text.clone(), cx);
        let this = cx.weak_entity();
        let changes = handle.subscribe(
            move |event, cx| {
                if matches!(event, TextSelectionEvent::SelectionChanged(_)) {
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
            },
            cx,
        );
        PartSelection {
            handle,
            text: text.clone(),
            _changes: changes,
        }
    });
    let handle = state.update(cx, |state, cx| {
        if state.text != text {
            state.handle.set_fallback_copy_text(text.clone(), cx);
            state.text = text.clone();
        }
        state.handle.clone()
    });
    SelectableText::with_handle(key, handle, text).document_order(order)
}

#[derive(IntoElement)]
pub(super) struct LogRow {
    id: ElementId,
    order: u64,
    time: Option<SystemTime>,
    error: bool,
    source: Option<SharedString>,
    message: SharedString,
    font_family: SharedString,
    font_size: Pixels,
    line_height: f32,
    actions: Vec<AnyElement>,
    code_actions: Vec<AnyElement>,
    collapsed: bool,
}

impl LogRow {
    /// A row with the ID `id`. `index` gives the place of the row in the
    /// text selection of the list.
    pub(super) fn new(
        id: impl Into<ElementId>,
        index: u64,
        message: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            order: index * PARTS,
            time: None,
            error: false,
            source: None,
            message: message.into(),
            font_family: SharedString::default(),
            font_size: px(13.),
            line_height: 1.2,
            actions: Vec::new(),
            code_actions: Vec::new(),
            collapsed: false,
        }
    }

    pub(super) fn time(mut self, time: SystemTime) -> Self {
        self.time = Some(time);
        self
    }

    pub(super) fn error(mut self, error: bool) -> Self {
        self.error = error;
        self
    }

    /// The query tab or other origin of the entry, in its own lane.
    pub(super) fn source(mut self, source: Option<impl Into<SharedString>>) -> Self {
        self.source = source.map(Into::into);
        self
    }

    pub(super) fn typography(mut self, family: SharedString, size: Pixels, height: f32) -> Self {
        self.font_family = family;
        self.font_size = size;
        self.line_height = height;
        self
    }

    /// Show only the first lines of a long code block, which fade out.
    pub(super) fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = collapsed;
        self
    }

    /// Keep query actions beside the code, in a lane that text cannot cover.
    pub(super) fn code_action(mut self, action: impl IntoElement) -> Self {
        self.code_actions.push(action.into_any_element());
        self
    }

    pub(super) fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }
}

impl RenderOnce for LogRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (header, body) = match self.message.split_once('\n') {
            Some((header, body)) => (header.to_owned(), Some(body.to_owned())),
            None => (self.message.to_string(), None),
        };
        // A collapsed block shows its first lines; a fade tells that more follow.
        let faded = self.collapsed && has_long_code_block(&self.message);
        let body = body.map(|body| {
            if faded {
                let preview = body
                    .lines()
                    .take(PREVIEW_LINES)
                    .collect::<Vec<_>>()
                    .join("\n");
                if preview.chars().nth(PREVIEW_CHARS).is_some() {
                    preview.chars().take(PREVIEW_CHARS).collect()
                } else {
                    preview
                }
            } else {
                body
            }
        });
        let clock = self.time.map(|time| {
            let label = timestamp_label(time);
            // The date is the same for nearly all entries of a session; the
            // copied text keeps it.
            let clock = label
                .split_once(' ')
                .map_or(label.clone(), |(_, t)| t.into());
            format!("{clock} ")
        });
        let (clock, header, body) = window.with_id(self.id.clone(), |window| {
            (
                clock.map(|clock| selectable("time", clock, self.order, window, cx)),
                selectable("header", header, self.order + 1, window, cx),
                body.map(|body| selectable("body", body, self.order + 2, window, cx)),
            )
        });
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        // Lanes that hold one line share the height of an extra-small button,
        // so rows with and without actions have the same height.
        let lane = || h_flex().h_5().flex_shrink_0();
        let time = clock.map(|clock| {
            lane()
                .font_family(self.font_family.clone())
                .text_color(muted)
                .child(clock)
        });
        h_flex()
            .id(self.id)
            .group(ROW_GROUP)
            .w_full()
            .items_start()
            .gap_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border.opacity(0.5))
            // Prose uses the interface font; time and SQL use the Logs font.
            .font_family(theme.font_family.clone())
            .text_size(self.font_size)
            .line_height(relative(self.line_height))
            .children(time)
            .child(lane().w_4().justify_center().when(self.error, |el| {
                el.child(
                    Icon::new(IconName::CircleX)
                        .xsmall()
                        .text_color(theme.danger),
                )
            }))
            .when_some(self.source, |el, source| {
                // A name that its lane cuts shows in full in a tooltip.
                let cut = Rc::new(Cell::new(false));
                let name = source.clone();
                el.child(
                    lane()
                        .id("source")
                        .test_support()
                        .aria_label(source.clone())
                        .w_32()
                        .min_w_0()
                        .overflow_hidden()
                        .text_color(muted)
                        .managed_tooltip_when(
                            {
                                let cut = cut.clone();
                                move || cut.get()
                            },
                            move |window, cx| Tooltip::new(name.clone()).build(window, cx),
                        )
                        .child(div().truncate().child(source.clone()).on_prepaint(
                            move |bounds, window, _| {
                                // Measured in the style the name is drawn in,
                                // cached per (source, font_family, font_size) to
                                // avoid shaping the same connection name on every row.
                                let style = window.text_style();
                                let size = style.font_size.to_pixels(window.rem_size());
                                let width = cached_source_width(&source, &style, size, window);
                                cut.set(bounds.size.width + px(0.5) < width);
                            },
                        )),
                )
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .when(self.error, |el| el.text_color(theme.danger))
                    .child(div().min_h_5().flex().items_center().child(header))
                    .when_some(body, |el, body| {
                        el.child(
                            h_flex()
                                .id("sql")
                                .test_support()
                                .mt_1()
                                .mb_1()
                                .px_2()
                                .py_1()
                                .items_start()
                                .gap_2()
                                .min_w_0()
                                .rounded(theme.radius)
                                .bg(theme.muted)
                                .font_family(self.font_family.clone())
                                .text_color(theme.foreground)
                                .child(
                                    div()
                                        .id("sql-text")
                                        .test_support()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .relative()
                                        .child(body)
                                        .when(faded, |el| {
                                            el.child(
                                                div()
                                                    .id("sql-fade")
                                                    .test_support()
                                                    .absolute()
                                                    .left_0()
                                                    .right_0()
                                                    .bottom_0()
                                                    .h(self.font_size * self.line_height * 2.)
                                                    .rounded_b(theme.radius)
                                                    .bg(linear_gradient(
                                                        180.,
                                                        linear_color_stop(
                                                            theme.muted.opacity(0.),
                                                            0.,
                                                        ),
                                                        linear_color_stop(theme.muted, 1.),
                                                    )),
                                            )
                                        }),
                                )
                                .when(!self.code_actions.is_empty(), |el| {
                                    el.child(lane().gap_1().children(self.code_actions))
                                }),
                        )
                    }),
            )
            .when(!self.actions.is_empty(), |el| {
                el.child(lane().gap_1().children(self.actions))
            })
    }
}
