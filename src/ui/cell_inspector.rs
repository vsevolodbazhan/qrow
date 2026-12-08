//! Right-side sheet for inspecting the full value of a selected result cell.
//!
//! Automatically pretty-prints JSON and Spark/Trino/Postgres nested values
//! (`STRUCT`, `MAP`, `ARRAY`, `ROW`), highlights JSON with tree-sitter, and
//! stays in sync as the user navigates cells in the active result grid.

use super::result_toolbar::ResultSummary;
use super::*;
use crate::cell_format::{FormattedCell, MAX_HIGHLIGHT_BYTES};
use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::base::{
    ElementExt as _, SelectableText, TextSelectionEvent, TextSelectionHandle, input::Rope,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
    WindowExt as _,
    button::{Button, ButtonGroup, ButtonVariants as _},
    h_flex,
    highlighter::{HighlightTheme, SyntaxHighlighter},
    kbd::Kbd,
    scroll::ScrollableElement as _,
    tab::{Tab, TabBar},
    tooltip::{ManagedTooltipExt as _, Tooltip},
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Bounds, Context, Entity, HighlightStyle, IntoElement, Keystroke,
    ListAlignment, ListState, Render, Role, ScrollHandle, SharedString, Subscription,
    TestSupportExt as _, TextAlign, Window, canvas, div, fill, list, point, px, relative, rems,
    size,
};
use std::{cell::Cell, ops::Range, rc::Rc, sync::Arc};
use uuid::Uuid;

/// The share of window width the inspector sheet takes, matching the dbt
/// details sheet.
const SHEET_WIDTH: f32 = 0.45;
const MIN_SHEET_WIDTH: f32 = 420.;
const MAX_SHEET_WIDTH: f32 = 760.;

/// Lines per virtualized row so large values lay out only visible chunks.
const CHUNK_LINES: usize = 30;

/// Maximum bytes per single line chunk so huge single-line blobs stay responsive.
const MAX_CHUNK_BYTES: usize = 8 * 1024;

/// Overdraw above and below the viewport so text selection spans smoothly.
const OVERDRAW: f32 = 600.;

/// Space before the line numbers and between them and the code.
const GUTTER_PADDING: f32 = 12.;

/// How far the icon and label of the formatted-value tab move to the left,
/// so the space before the icon ink is that of a small icon button.
const FORMATTED_TAB_ICON_PULL: f32 = 3.;

/// Height of the small segmented JSON / Raw toggle in the footer.
const MODE_TOGGLE_HEIGHT: f32 = 24.;

/// Space in rems between the corner buttons and the right edge of the value,
/// so Copy lines up under the close button of the sheet.
const CORNER_INSET: f32 = 0.75;

/// Space in rems between the corner buttons and the top edge of the value,
/// so the buttons are centered on the first line.
const CORNER_TOP: f32 = 0.3125;

/// Width in rems of a small icon button and the gap between two of them.
const CORNER_BUTTON: f32 = 1.5;
const CORNER_GAP: f32 = 0.25;

/// Space in rems between the code and the corner buttons.
const CORNER_CLEARANCE: f32 = 0.5;

/// The space on the right of the code that keeps it clear of the corner
/// buttons, so no text is under them.
fn corner_reserve(buttons: usize, rem_size: Pixels) -> Pixels {
    let buttons_width =
        CORNER_BUTTON * buttons as f32 + CORNER_GAP * buttons.saturating_sub(1) as f32;
    rems(CORNER_INSET + buttons_width + CORNER_CLEARANCE).to_pixels(rem_size)
}

/// Identifies one cell inside a query tab's result tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CellTarget {
    pub(super) tab_id: Uuid,
    pub(super) result_id: u64,
    pub(super) row: usize,
    pub(super) column: usize,
}

/// Snapshot of a cell's metadata and value for the inspector.
struct CellSnapshot {
    target: CellTarget,
    column_name: SharedString,
    data_type: SharedString,
    row_count: usize,
    formatted: FormattedCell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisplayMode {
    Formatted,
    Raw,
}

type Highlights = Arc<[(Range<usize>, HighlightStyle)]>;

struct TextChunk {
    text: SharedString,
    range: Range<usize>,
    /// The 1-based number of the first line. Chunks hold whole lines.
    first_line: usize,
    highlights: Option<Highlights>,
}

struct HighlightedContent {
    chunks: Vec<TextChunk>,
    selections: Vec<TextSelectionHandle>,
    _selection_changes: Vec<Subscription>,
    highlighter: Option<SyntaxHighlighter>,
    theme: Option<Arc<HighlightTheme>>,
    /// Candidate widest lines (max conservative display columns and max char
    /// count) shaped in `render` to size the shared horizontal scroll range.
    width_candidates: Vec<SharedString>,
    /// The number of lines, which sets the width of the line numbers.
    line_count: usize,
}

impl HighlightedContent {
    fn new(text: &str, json_highlight: bool, cx: &mut Context<CellInspectorView>) -> Self {
        let normalized = text.replace("\r\n", "\n");
        let width_candidates = widest_line_candidates(&normalized);
        let highlighter = if json_highlight && normalized.len() <= MAX_HIGHLIGHT_BYTES {
            let mut hl = SyntaxHighlighter::new("json");
            hl.update(None, &Rope::from_str(&normalized), None);
            Some(hl)
        } else {
            None
        };
        let mut line = 1;
        let mut counted_to = 0;
        let chunks: Vec<TextChunk> = chunk_ranges(&normalized)
            .into_iter()
            .map(|range| {
                line += normalized[counted_to..range.start].matches('\n').count();
                counted_to = range.start;
                TextChunk {
                    text: normalized[range.clone()].to_owned().into(),
                    range,
                    first_line: line,
                    highlights: None,
                }
            })
            .collect();
        let line_count = normalized.matches('\n').count() + 1;
        let selections: Vec<TextSelectionHandle> = chunks
            .iter()
            .map(|chunk| TextSelectionHandle::new(chunk.text.clone(), cx))
            .collect();
        let view = cx.weak_entity();
        let selection_changes = selections
            .iter()
            .map(|selection| {
                let view = view.clone();
                selection.subscribe(
                    move |event, cx| {
                        if matches!(event, TextSelectionEvent::SelectionChanged(_)) {
                            let _ = view.update(cx, |_, cx| cx.notify());
                        }
                    },
                    cx,
                )
            })
            .collect();
        Self {
            chunks,
            selections,
            _selection_changes: selection_changes,
            highlighter,
            theme: None,
            width_candidates,
            line_count,
        }
    }

    fn highlights(&mut self, position: usize, theme: &Arc<HighlightTheme>) -> Option<Highlights> {
        let highlighter = self.highlighter.as_ref()?;
        if !self
            .theme
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, theme))
        {
            for chunk in &mut self.chunks {
                chunk.highlights = None;
            }
            self.theme = Some(theme.clone());
        }
        let chunk = &mut self.chunks[position];
        Some(
            chunk
                .highlights
                .get_or_insert_with(|| {
                    let styles = highlighter.styles(&chunk.range, theme.as_ref());
                    relative_highlights(styles, &chunk.range).into()
                })
                .clone(),
        )
    }
}

pub(super) struct CellInspectorView {
    snapshot: Option<CellSnapshot>,
    mode: DisplayMode,
    wrap: bool,
    code_font: SharedString,
    content: Option<HighlightedContent>,
    list: ListState,
    h_scroll: ScrollHandle,
    /// Width of the widest line without wrapping, measured once per content.
    max_line_width: Option<Pixels>,
    /// Width of the line numbers and their padding, set in `render`.
    gutter_width: Pixels,
    /// Width of the value area in the last frame. A new width renders the
    /// view again, so the Wrap button shows only when a line does not fit.
    viewport_width: Rc<Cell<Option<Pixels>>>,
    /// The space on the right of the code for the corner buttons.
    corner_reserve: Pixels,
    rem_size: Option<Pixels>,
    /// Last observed table selection `(tab_id, result_id, selection)` so
    /// inspecting a right-clicked cell inside a multi-cell/row selection stays
    /// on that cell until the user changes selection in the table.
    last_selection: Option<(Uuid, u64, results::Selection)>,
    /// Incremented whenever displayed content changes so `SelectableText` gets
    /// fresh IDs and does not reuse stale layout state.
    generation: u64,
}

impl CellInspectorView {
    fn new(
        snapshot: CellSnapshot,
        code_font: SharedString,
        last_selection: Option<(Uuid, u64, results::Selection)>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mode = if snapshot.formatted.has_formatted() {
            DisplayMode::Formatted
        } else {
            DisplayMode::Raw
        };
        // Long JSON strings and nested values read better wrapped, and the
        // line numbers show where each line starts.
        let wrap = true;
        let list = ListState::new(0, ListAlignment::Top, px(OVERDRAW)).measure_all();
        let mut view = Self {
            snapshot: Some(snapshot),
            mode,
            wrap,
            code_font,
            content: None,
            list,
            h_scroll: ScrollHandle::new(),
            max_line_width: None,
            gutter_width: px(0.),
            viewport_width: Rc::new(Cell::new(None)),
            corner_reserve: px(0.),
            rem_size: None,
            last_selection,
            generation: 0,
        };
        view.rebuild_content(cx);
        view
    }

    fn set_snapshot(&mut self, snapshot: Option<CellSnapshot>, cx: &mut Context<Self>) {
        if let (Some(current), Some(next)) = (&mut self.snapshot, &snapshot)
            && current.target == next.target
            && current.formatted == next.formatted
            && current.column_name == next.column_name
            && current.data_type == next.data_type
        {
            // Streaming batches append rows without changing the inspected cell;
            // update row_count in place so scroll position and text selection stay intact.
            if current.row_count != next.row_count {
                current.row_count = next.row_count;
                cx.notify();
            }
            return;
        }
        let had_formatted = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.formatted.has_formatted());
        let has_formatted = snapshot
            .as_ref()
            .is_some_and(|s| s.formatted.has_formatted());
        // Preserve the user's mode choice when moving between similarly
        // formattable cells; reset to Formatted when entering a structured cell.
        if !has_formatted {
            self.mode = DisplayMode::Raw;
        } else if !had_formatted {
            self.mode = DisplayMode::Formatted;
        }
        self.snapshot = snapshot;
        self.rebuild_content(cx);
        cx.notify();
    }

    fn set_code_font(&mut self, font: SharedString, cx: &mut Context<Self>) {
        if self.code_font != font {
            self.code_font = font;
            self.max_line_width = None;
            self.list.remeasure();
            cx.notify();
        }
    }

    fn set_mode(&mut self, mode: DisplayMode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.rebuild_content(cx);
        cx.notify();
    }

    fn toggle_wrap(&mut self, cx: &mut Context<Self>) {
        self.wrap = !self.wrap;
        self.h_scroll.set_offset(point(px(0.), px(0.)));
        self.list.remeasure();
        cx.notify();
    }

    fn displayed_text(&self) -> Option<&str> {
        let snapshot = self.snapshot.as_ref()?;
        if snapshot.formatted.is_null() {
            return None;
        }
        match self.mode {
            DisplayMode::Formatted => Some(
                snapshot
                    .formatted
                    .formatted
                    .as_deref()
                    .unwrap_or(&snapshot.formatted.raw),
            ),
            DisplayMode::Raw => Some(&snapshot.formatted.raw),
        }
    }

    fn copy_displayed(&self, cx: &mut App) {
        if let Some(text) = self.displayed_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        }
    }

    fn rebuild_content(&mut self, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        self.max_line_width = None;
        self.h_scroll.set_offset(point(px(0.), px(0.)));
        let Some(snapshot) = self.snapshot.as_ref() else {
            self.content = None;
            self.list.reset(0);
            return;
        };
        if snapshot.formatted.is_null() {
            self.content = None;
            self.list.reset(0);
            return;
        }
        let (text, json_highlight) = match self.mode {
            DisplayMode::Formatted => match snapshot.formatted.formatted.as_deref() {
                Some(formatted) => (formatted, snapshot.formatted.format.is_json()),
                None => (snapshot.formatted.raw.as_str(), false),
            },
            DisplayMode::Raw => (snapshot.formatted.raw.as_str(), false),
        };
        if text.is_empty() {
            self.content = None;
            self.list.reset(0);
            return;
        }
        let content = HighlightedContent::new(text, json_highlight, cx);
        let count = content.chunks.len();
        self.content = Some(content);
        self.list.reset(count);
    }

    fn header_info(&self) -> (SharedString, Option<SharedString>, Option<(usize, usize)>) {
        match &self.snapshot {
            Some(snapshot) => (
                snapshot.column_name.clone(),
                (!snapshot.data_type.is_empty()).then(|| snapshot.data_type.clone()),
                Some((snapshot.target.row, snapshot.row_count)),
            ),
            None => (SharedString::from("Cell Value"), None, None),
        }
    }

    fn target_and_count(&self) -> Option<(CellTarget, usize)> {
        self.snapshot
            .as_ref()
            .map(|snapshot| (snapshot.target, snapshot.row_count))
    }

    fn render_chunk(&mut self, position: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(content) = self.content.as_mut() else {
            return div().into_any_element();
        };
        let total_chunks = content.chunks.len();
        let Some(chunk) = content.chunks.get(position) else {
            return div().into_any_element();
        };
        let text = chunk.text.clone();
        let first_line = chunk.first_line;
        let selection = content.selections[position].clone();
        let theme = cx.theme().highlight_theme.clone();
        let highlights = content.highlights(position, &theme);
        let id = SharedString::from(format!(
            "cell-inspector-chunk-{}-{position}",
            self.generation
        ));
        let accessible = text.clone();
        let selectable = SelectableText::with_handle(id, selection, text.clone())
            .when_some(highlights, |el, styles| {
                el.highlights(styles.iter().cloned())
            })
            .document_order(position as u64);
        let numbers = (content.line_count > 1).then(|| LineNumbers {
            layout: selectable.text_layout(),
            text,
            first_line,
            width: self.gutter_width,
            // Without wrapping, the code scrolls sideways under the numbers.
            h_scroll: (!self.wrap).then(|| self.h_scroll.clone()),
            color: cx.theme().muted_foreground.opacity(0.7),
            background: cx.theme().tokens.background.into(),
        });

        div()
            .id(("cell-inspector-row", position))
            .test_support()
            .role(Role::Label)
            .aria_label(accessible)
            .relative()
            .w_full()
            .min_w_0()
            .pl(self.gutter_width)
            .pr(self.corner_reserve)
            .when(position == 0, |el| el.pt_2())
            .when(position + 1 == total_chunks, |el| el.pb_2())
            .font_family(self.code_font.clone())
            .text_xs()
            .text_color(cx.theme().foreground)
            .when(!self.wrap, |el| el.whitespace_nowrap())
            .child(selectable)
            // After the text, so the numbers paint over code that scrolls
            // under them.
            .when_some(numbers, |row, numbers| row.child(numbers.into_element()))
            .into_any_element()
    }

    /// The JSON / Raw toggle of a value with a formatted view. It sits in the
    /// footer, next to the size tags that change with it.
    fn render_mode_toggle(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let snapshot = self.snapshot.as_ref()?;
        if !snapshot.formatted.has_formatted() {
            return None;
        }
        let format_label = snapshot.formatted.format.label();
        Some(
            TabBar::new("cell-inspector-mode")
                .segmented()
                // The small size gives the labels the space of the size tags
                // next to it. The labels keep the extra-small text of the
                // footer.
                .small()
                .selected_index(match self.mode {
                    DisplayMode::Formatted => 0,
                    DisplayMode::Raw => 1,
                })
                .on_click(cx.listener(|this, index: &usize, _, cx| {
                    let mode = if *index == 0 {
                        DisplayMode::Formatted
                    } else {
                        DisplayMode::Raw
                    };
                    this.set_mode(mode, cx);
                }))
                .child(
                    Tab::new()
                        .focusable(true)
                        .aria_label(format!("Show formatted {format_label}"))
                        .child(
                            h_flex()
                                .id("cell-inspector-mode-formatted-content")
                                .test_support()
                                // Optical correction: the icon has
                                // ink space of its own, so the tab
                                // padding before it looks too big.
                                // Use the padding of a small icon
                                // button with a label.
                                .ml(px(-FORMATTED_TAB_ICON_PULL))
                                .gap_1()
                                .text_xs()
                                .items_center()
                                .child(Icon::new(AssetIconName::Braces).xsmall())
                                .child(
                                    div()
                                        .id("cell-inspector-mode-formatted")
                                        .test_support()
                                        .aria_label(format_label)
                                        .child(format_label),
                                ),
                        ),
                )
                .child(
                    Tab::new()
                        .focusable(true)
                        .aria_label("Show raw value")
                        .child(
                            div()
                                .id("cell-inspector-mode-raw")
                                .test_support()
                                .text_xs()
                                .aria_label("Raw")
                                .child("Raw"),
                        ),
                ),
        )
    }

    /// Records the width of the value area during layout. A new width, for
    /// example after a window resize, renders the view again, so the Wrap
    /// button and the space for the corner buttons follow the width.
    fn width_probe(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let viewport_width = self.viewport_width.clone();
        let view = cx.weak_entity();
        canvas(
            move |bounds, _, cx| {
                let width = bounds.size.width;
                if viewport_width.replace(Some(width)) != Some(width) {
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// Wrap and Copy in the top-right corner of the value, on the background
    /// color. Wrap shows only when a line does not fit.
    fn render_corner(&self, show_wrap: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let has_formatted = self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.formatted.has_formatted());
        let copy_label = if has_formatted && self.mode == DisplayMode::Formatted {
            "Copy formatted value"
        } else {
            "Copy value"
        };
        let wrap_label = if self.wrap {
            "Disable line wrap"
        } else {
            "Wrap lines"
        };
        h_flex()
            .id("cell-inspector-actions")
            .test_support()
            .absolute()
            .top(rems(CORNER_TOP))
            .right(rems(CORNER_INSET))
            .gap(rems(CORNER_GAP))
            .rounded(cx.theme().radius)
            .bg(cx.theme().background)
            .when(show_wrap, |bar| {
                bar.child(
                    Button::new("cell-inspector-wrap")
                        .small()
                        .ghost()
                        .icon(Icon::new(AssetIconName::TextWrap))
                        .selected(self.wrap)
                        .tooltip(wrap_label)
                        .accessibility_label(wrap_label)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_wrap(cx))),
                )
            })
            .child(
                Button::new("cell-inspector-copy")
                    .small()
                    .ghost()
                    .icon(IconName::Copy)
                    .tooltip(copy_label)
                    .accessibility_label(copy_label)
                    .on_click(cx.listener(|this, _, _, cx| this.copy_displayed(cx))),
            )
    }

    /// The JSON / Raw toggle and the size tags on the left, and the keys that
    /// step rows and close the sheet on the right, as in the Command Palette.
    fn render_footer(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode_toggle = self.render_mode_toggle(cx);
        let tags = self
            .snapshot
            .as_ref()
            .map(|snapshot| {
                snapshot
                    .formatted
                    .size_tags(self.mode == DisplayMode::Formatted)
            })
            .unwrap_or_default();
        let bound = |action: &dyn gpui_kit::Action| {
            let context = gpui_kit::KeyContext::parse(shortcuts::SHEET).ok()?;
            let binding =
                window.highest_precedence_binding_for_action_in_context(action, context)?;
            match binding.keystrokes() {
                [keystroke] => Some(keystroke.inner().clone()),
                _ => None,
            }
        };
        let row_keys: Vec<Keystroke> = [bound(&PreviousInspectedRow), bound(&NextInspectedRow)]
            .into_iter()
            .flatten()
            .collect();
        h_flex()
            .id("cell-inspector-footer")
            .test_support()
            .flex_shrink_0()
            // The height fits the JSON / Raw toggle, its padding, and the top
            // border, so the footer does not change height when rows change
            // between JSON and plain values.
            .min_h(px(MODE_TOGGLE_HEIGHT + 1.) + rems(1.).to_pixels(window.rem_size()))
            .items_center()
            .gap_3()
            .px_4()
            .py_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .children(mode_toggle)
            .child(
                h_flex()
                    .id("cell-inspector-size")
                    .test_support()
                    .role(Role::Label)
                    .aria_label(tags.join(", "))
                    .flex_shrink_0()
                    .gap_1()
                    .children(
                        tags.into_iter()
                            .map(|tag| ResultSummary::neutral_tag(cx).child(tag)),
                    ),
            )
            .child(div().flex_1())
            .when(!row_keys.is_empty(), |footer| {
                footer.child(key_hint("cell-inspector-row-keys", row_keys, "Row"))
            })
            // `esc` is not a key name, so `Kbd` prints it as written ("Esc"),
            // as in the Command Palette.
            .child(key_hint(
                "cell-inspector-close-keys",
                vec![Keystroke {
                    key: "esc".into(),
                    ..Keystroke::default()
                }],
                "Close",
            ))
    }

    /// A short title and one line for a cell without text to show.
    fn render_notice(
        id: &'static str,
        title: &'static str,
        description: &'static str,
        cx: &App,
    ) -> AnyElement {
        v_flex()
            .id(id)
            .test_support()
            .role(Role::Label)
            .aria_label(format!("{title}. {description}"))
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap_1()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(cx.theme().foreground)
                    .child(title),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(description),
            )
            .into_any_element()
    }
}

/// Keys and the action they do, as in the Command Palette footer.
fn key_hint(id: &'static str, keys: Vec<Keystroke>, action: &'static str) -> impl IntoElement {
    let names: Vec<String> = keys.iter().map(Kbd::format).collect();
    h_flex()
        .id(id)
        .test_support()
        .role(Role::Label)
        .aria_label(format!("{}: {action}", names.join(", ")))
        .flex_shrink_0()
        .gap_1p5()
        .items_center()
        .child(
            h_flex()
                .gap_0p5()
                .children(keys.into_iter().map(|key| Kbd::new(key).outline())),
        )
        .child(action)
}

/// The line numbers of one chunk. They are painted after the text, from its
/// layout, so each number sits on the first row of its line when lines wrap.
struct LineNumbers {
    layout: gpui_kit::TextLayout,
    text: SharedString,
    first_line: usize,
    width: Pixels,
    /// The horizontal scroll of the code when lines do not wrap. The numbers
    /// stay in place while the code scrolls.
    h_scroll: Option<ScrollHandle>,
    color: gpui_kit::Hsla,
    background: gpui_kit::Hsla,
}

impl LineNumbers {
    fn into_element(self) -> impl IntoElement {
        let width = self.width;
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let offset = self
                    .h_scroll
                    .as_ref()
                    .map_or(px(0.), |scroll| -scroll.offset().x);
                let left = bounds.origin.x + offset;
                window.paint_quad(fill(
                    Bounds::new(
                        point(left, bounds.origin.y),
                        size(width, bounds.size.height),
                    ),
                    self.background,
                ));
                let style = window.text_style();
                let font_size = style.font_size.to_pixels(window.rem_size());
                let line_height = self.layout.line_height();
                let starts = std::iter::once(0)
                    .chain(self.text.match_indices('\n').map(|(index, _)| index + 1));
                for (index, start) in starts.enumerate() {
                    let Some(position) = self.layout.position_for_index(start) else {
                        continue;
                    };
                    let number = SharedString::from((self.first_line + index).to_string());
                    let mut run = style.to_run(number.len());
                    run.color = self.color;
                    let shaped = window
                        .text_system()
                        .shape_line(number, font_size, &[run], None);
                    let x = left + width - px(GUTTER_PADDING) - shaped.width;
                    let _ = shaped.paint(
                        point(x, position.y),
                        line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            },
        )
        .absolute()
        .top_0()
        .bottom_0()
        .left_0()
        .w(width)
    }
}

impl Render for CellInspectorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rem_size = window.rem_size();
        if self
            .rem_size
            .replace(rem_size)
            .is_some_and(|old| old != rem_size)
        {
            self.max_line_width = None;
            self.list.remeasure();
        }

        let Some(snapshot) = &self.snapshot else {
            return Self::render_notice(
                "cell-inspector-empty",
                "Cell unavailable",
                "Select a cell in the result table to inspect its value.",
                cx,
            );
        };

        let is_null = snapshot.formatted.is_null();
        let is_empty_string = !is_null && snapshot.formatted.raw.is_empty();
        let skipped_for_size = snapshot.formatted.formatting_skipped_for_size;
        let has_text = !is_null && !is_empty_string;

        let code_font_size = rems(0.75).to_pixels(rem_size);
        let mut code_style = window.text_style();
        code_style.font_family = self.code_font.clone();
        if let Some(content) = &self.content {
            // A value of one line needs no line numbers, only the padding.
            let gutter_width = if content.line_count > 1 {
                let digits = content.line_count.to_string().len().max(2);
                let sample = SharedString::from("0".repeat(digits));
                let run = code_style.to_run(sample.len());
                let digits_width = window
                    .text_system()
                    .shape_line(sample, code_font_size, &[run], None)
                    .width;
                digits_width + px(GUTTER_PADDING * 2.)
            } else {
                rems(1.).to_pixels(rem_size)
            };
            if gutter_width != self.gutter_width {
                // The numbers take space from the code, so wrapped lines
                // change height.
                self.gutter_width = gutter_width;
                self.max_line_width = None;
                self.list.remeasure();
            }
        }

        let body = if is_null {
            Self::render_notice("cell-inspector-null", "NULL", "This cell has no value.", cx)
        } else if is_empty_string {
            Self::render_notice(
                "cell-inspector-empty-string",
                "Empty string",
                "This cell contains zero characters.",
                cx,
            )
        } else {
            let widest = *self.max_line_width.get_or_insert_with(|| {
                self.content
                    .as_ref()
                    .map(|c| c.width_candidates.as_slice())
                    .unwrap_or_default()
                    .iter()
                    .map(|line| measure_line_width(line, code_font_size, &code_style, window))
                    .fold(px(0.), Pixels::max)
            });
            // Before the first layout the width is not known, so the lines
            // count as fitting. The width probe then renders the view again.
            let fits = |reserve: Pixels| {
                self.viewport_width
                    .get()
                    .is_none_or(|width| widest + self.gutter_width + reserve <= width)
            };
            let show_wrap = !fits(corner_reserve(1, rem_size));
            let reserve = corner_reserve(if show_wrap { 2 } else { 1 }, rem_size);
            if reserve != self.corner_reserve {
                // The reserve changes where lines wrap.
                self.corner_reserve = reserve;
                self.list.remeasure();
            }
            let content_width = (!self.wrap).then(|| widest + self.gutter_width + reserve);
            let rows = list(
                self.list.clone(),
                cx.processor(|this, position, _, cx| this.render_chunk(position, cx)),
            )
            .size_full();
            let scroller = if let Some(width) = content_width {
                div()
                    .id("cell-inspector-hscroll")
                    .size_full()
                    .overflow_x_scroll()
                    .track_scroll(&self.h_scroll)
                    .child(div().min_w_full().w(width).h_full().child(rows))
                    .into_any_element()
            } else {
                rows.into_any_element()
            };
            div()
                .id("cell-inspector-content")
                .test_support()
                .role(Role::Region)
                .aria_label("Cell value")
                .flex_1()
                .min_h_0()
                .min_w_0()
                .relative()
                .border_t_1()
                .border_color(cx.theme().border)
                .overflow_hidden()
                .child(self.width_probe(cx))
                .child(scroller)
                .child(self.render_corner(show_wrap, cx))
                .vertical_scrollbar(&self.list)
                .when(!self.wrap, |el| el.horizontal_scrollbar(&self.h_scroll))
                .into_any_element()
        };

        v_flex()
            .id("cell-inspector")
            .test_support()
            .size_full()
            .min_h_0()
            .min_w_0()
            .when(skipped_for_size, |col| {
                col.child(
                    div()
                        .id("cell-inspector-size-notice")
                        .test_support()
                        .role(Role::Label)
                        .aria_label("Showing raw text because the value is larger than 1 MB.")
                        .px_4()
                        .pb_2()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("Showing raw text because the value is larger than 1 MB."),
                )
            })
            .child(body)
            .when(has_text, |col| col.child(self.render_footer(window, cx)))
            .into_any_element()
    }
}

impl Qrow {
    /// Open the Cell Value Inspector for the currently focused cell of the
    /// active result table.
    pub(super) fn inspect_selected_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open() {
            return;
        }
        if self.notify_unavailable("inspect_cell", window, cx) {
            return;
        }
        let tab = &self.tabs[self.active];
        let result = tab.shown_result();
        let Some(selection) = result.table.read(cx).delegate().selection else {
            return;
        };
        let target = CellTarget {
            tab_id: tab.saved.id,
            result_id: result.id,
            row: selection.focus.0,
            column: selection.focus.1,
        };
        self.open_cell_inspector(target, window, cx);
    }

    /// Open the Cell Value Inspector for the cell hit by the table context menu,
    /// falling back to the focused cell when the menu was opened on a row gutter.
    pub(super) fn inspect_menu_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open() {
            return;
        }
        if self.notify_unavailable("inspect_cell", window, cx) {
            return;
        }
        let tab = &self.tabs[self.active];
        let result = tab.shown_result();
        let coords = result.table.update(cx, |state, _| {
            let data = state.delegate_mut();
            data.menu_cell
                .take()
                .or_else(|| data.selection.map(|s| s.focus))
        });
        let Some((row, column)) = coords else {
            return;
        };
        let target = CellTarget {
            tab_id: tab.saved.id,
            result_id: result.id,
            row,
            column,
        };
        self.open_cell_inspector(target, window, cx);
    }

    /// Open (or update) the Cell Value Inspector sheet for `target`.
    pub(super) fn open_cell_inspector(
        &mut self,
        target: CellTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self.cell_snapshot(target, cx) else {
            return;
        };
        let active_selection = self.active_table_selection(cx);
        let code_font: SharedString = self.settings.editor_font_family.clone().into();
        if let Some(view) = self.cell_inspector.clone() {
            view.update(cx, |view, cx| {
                view.last_selection = active_selection;
                view.set_code_font(code_font, cx);
                view.set_snapshot(Some(snapshot), cx);
            });
            cx.notify();
            return;
        }
        let view = cx.new(|cx| CellInspectorView::new(snapshot, code_font, active_selection, cx));
        self.cell_inspector = Some(view.clone());
        // Opening the cell inspector replaces any open dbt details sheet so
        // sheet state stays unambiguous.
        self.dbt_details = None;
        self.open_cell_inspector_sheet(view, window, cx);
        cx.notify();
    }

    fn open_cell_inspector_sheet(
        &mut self,
        view: Entity<CellInspectorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.weak_entity();
        window.open_sheet(cx, move |sheet, window, cx| {
            let close = weak.clone();
            let (column_name, data_type, row_info) = view.read(cx).header_info();
            let code_font = view.read(cx).code_font.clone();
            let prev_disabled = row_info.is_none_or(|(row, _)| row == 0);
            let next_disabled = row_info.is_none_or(|(row, count)| row + 1 >= count);
            let prev_qrow = weak.clone();
            let next_qrow = weak.clone();
            let title_bar = h_flex()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .items_center()
                .gap_2()
                .pr_1()
                // The name keeps its width, up to a part of the header, so
                // a short name has no space after it. The type tag shrinks
                // first.
                .child(div().flex_shrink_0().min_w_0().max_w(relative(0.4)).child(
                    truncated_header_text(
                        "cell-inspector-title",
                        column_name,
                        px(0.),
                        None,
                        false,
                        None,
                        cx,
                    ),
                ))
                .when_some(data_type, |bar, data_type| {
                    bar.child(
                        ResultSummary::neutral_tag(cx)
                            .min_w_0()
                            .flex_shrink_1()
                            .font_family(code_font.clone())
                            .font_weight(FontWeight::NORMAL)
                            .child(truncated_header_text(
                                "cell-inspector-type",
                                data_type,
                                px(0.),
                                Some(px(200.)),
                                false,
                                Some(code_font),
                                cx,
                            )),
                    )
                })
                .child(div().flex_1().min_w_0())
                .when_some(row_info, |bar, (row, count)| {
                    let row_label = format!(
                        "Row {} of {}",
                        crate::logs::group_digits(row + 1),
                        crate::logs::group_digits(count)
                    );
                    bar.child(
                        div()
                            .id("cell-inspector-row-label")
                            .test_support()
                            .role(Role::Label)
                            .aria_label(row_label.clone())
                            .flex_shrink_0()
                            .text_sm()
                            .font_weight(FontWeight::NORMAL)
                            .text_color(cx.theme().muted_foreground)
                            .child(row_label),
                    )
                    .child(
                        ButtonGroup::new("cell-inspector-rows")
                            .outline()
                            .small()
                            .flex_shrink_0()
                            .child(
                                Button::new("cell-inspector-prev-row")
                                    .icon(IconName::ChevronUp)
                                    .disabled(prev_disabled)
                                    .accessibility_label("Previous row")
                                    .map(|mut button| {
                                        button.interactivity().tooltip(
                                            StatusTooltip::new("Previous row", "").for_action(
                                                &PreviousInspectedRow,
                                                Some(shortcuts::SHEET),
                                            ),
                                        );
                                        button
                                    })
                                    .on_click(move |_, window, cx| {
                                        let _ = prev_qrow.update(cx, |qrow, cx| {
                                            qrow.step_inspected_row(-1, window, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("cell-inspector-next-row")
                                    .icon(IconName::ChevronDown)
                                    .disabled(next_disabled)
                                    .accessibility_label("Next row")
                                    .map(|mut button| {
                                        button.interactivity().tooltip(
                                            StatusTooltip::new("Next row", "").for_action(
                                                &NextInspectedRow,
                                                Some(shortcuts::SHEET),
                                            ),
                                        );
                                        button
                                    })
                                    .on_click(move |_, window, cx| {
                                        let _ = next_qrow.update(cx, |qrow, cx| {
                                            qrow.step_inspected_row(1, window, cx)
                                        });
                                    }),
                            ),
                    )
                });
            let status_bar = close
                .read_with(cx, |this, _| this.status_bar_height.get())
                .unwrap_or_default();
            sheet
                .size(
                    (window.viewport_size().width * SHEET_WIDTH)
                        .clamp(px(MIN_SHEET_WIDTH), px(MAX_SHEET_WIDTH)),
                )
                .margin_bottom(status_bar)
                .overlay(false)
                // The view draws its own padding, so borders reach the edges.
                .p_0()
                .close_label("Close cell inspector")
                .title(title_bar)
                .child(view.clone())
                .on_close(move |_, window, cx| {
                    let _ = close.update(cx, |this, cx| this.cell_inspector_closed(window, cx));
                })
        });
    }

    /// Step rows with the keys of Previous and Next Inspected Row. Returns
    /// false when no Cell Value Inspector is open, so other sheets keep the
    /// keys.
    pub(super) fn step_inspected_row_from_sheet(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.cell_inspector.is_none() || self.dialog_open() {
            return false;
        }
        self.step_inspected_row(delta, window, cx);
        true
    }

    /// Step the inspected cell by `delta` rows inside its result table.
    fn step_inspected_row(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((target, row_count)) = self
            .cell_inspector
            .as_ref()
            .and_then(|view| view.read(cx).target_and_count())
        else {
            return;
        };
        let Some(next_row) = target.row.checked_add_signed(delta) else {
            return;
        };
        if next_row >= row_count {
            return;
        }
        self.select_and_inspect_cell(
            CellTarget {
                row: next_row,
                ..target
            },
            window,
            cx,
        );
    }

    /// Select `target` in its result table (advancing pagination if needed) and
    /// refresh the Cell Value Inspector.
    fn select_and_inspect_cell(
        &mut self,
        target: CellTarget,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.saved.id == target.tab_id) else {
            return;
        };
        let Some(result) = tab.result(target.result_id) else {
            return;
        };
        let table = result.table.clone();
        let (rows_len, cols_len, current_page) = {
            let data = table.read(cx).delegate();
            (data.rows.len(), data.columns.len(), data.pagination.page())
        };
        if target.row >= rows_len || target.column >= cols_len {
            return;
        }
        let desired_page = target.row / crate::model::PREVIEW_ROWS;
        if current_page != desired_page {
            results::select_page(&table, desired_page, cx);
        }
        table.update(cx, |state, cx| {
            state
                .delegate_mut()
                .select_cell(target.row, target.column, false);
            results::scroll_to_cell(state, (target.row, target.column), cx);
            cx.notify();
        });
        let active_selection = self.active_table_selection(cx);
        if let Some(snapshot) = self.cell_snapshot(target, cx)
            && let Some(view) = self.cell_inspector.clone()
        {
            view.update(cx, |view, cx| {
                view.last_selection = active_selection;
                view.set_snapshot(Some(snapshot), cx);
            });
        }
        cx.notify();
    }

    fn active_table_selection(&self, cx: &App) -> Option<(Uuid, u64, results::Selection)> {
        let tab = self.tabs.get(self.active)?;
        let result = tab.shown_result();
        if tab.panel.selected != Panel::Results {
            return None;
        }
        result
            .table
            .read(cx)
            .delegate()
            .selection
            .map(|sel| (tab.saved.id, result.id, sel))
    }

    /// Keep an open Cell Value Inspector synchronized with the active result
    /// table's focused cell (or refresh its existing target after new rows/clear).
    pub(super) fn sync_cell_inspector(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.cell_inspector.clone() else {
            return;
        };
        let code_font: SharedString = self.settings.editor_font_family.clone().into();
        let tab = &self.tabs[self.active];
        let result = tab.shown_result();
        let active_tab_id = tab.saved.id;
        let active_result_id = result.id;
        let active_selection = self.active_table_selection(cx);
        let (last_selection, current_target) = {
            let inspector = view.read(cx);
            (
                inspector.last_selection,
                inspector.snapshot.as_ref().map(|s| s.target),
            )
        };
        let target = if active_selection != last_selection {
            if let Some((tab_id, result_id, sel)) = active_selection {
                Some(CellTarget {
                    tab_id,
                    result_id,
                    row: sel.focus.0,
                    column: sel.focus.1,
                })
            } else {
                // Keep inspecting the existing cell only when it belongs to the
                // active tab and result (e.g. toggling Logs on the same
                // result); switching to a different tab without a selection
                // shows the unavailable state.
                current_target
                    .filter(|t| t.tab_id == active_tab_id && t.result_id == active_result_id)
            }
        } else {
            current_target.filter(|t| t.tab_id == active_tab_id && t.result_id == active_result_id)
        };
        let snapshot = target.and_then(|target| self.cell_snapshot(target, cx));
        view.update(cx, |view, cx| {
            view.last_selection = active_selection;
            view.set_code_font(code_font, cx);
            view.set_snapshot(snapshot, cx);
        });
    }

    pub(super) fn cell_inspector_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cell_inspector = None;
        let tab = &self.tabs[self.active];
        if tab.panel.selected == Panel::Results {
            let table = tab.shown_result().table.clone();
            cx.defer_in(window, move |_, window, cx| {
                if !table.read(cx).delegate().columns.is_empty() {
                    table.read(cx).focus_handle(cx).focus(window, cx);
                }
            });
        }
        cx.notify();
    }

    fn cell_snapshot(&self, target: CellTarget, cx: &App) -> Option<CellSnapshot> {
        let tab = self.tabs.iter().find(|tab| tab.saved.id == target.tab_id)?;
        let result = tab.result(target.result_id)?;
        let data = result.table.read(cx).delegate();
        let column = data.columns.get(target.column)?;
        let row = data.rows.get(target.row)?;
        let value = row.get(target.column).and_then(|cell| cell.as_deref());
        let formatted = FormattedCell::new(value, &column.data_type);
        Some(CellSnapshot {
            target,
            column_name: SharedString::from(column.name.clone()),
            data_type: SharedString::from(results::display_type(&column.data_type)),
            row_count: data.rows.len(),
            formatted,
        })
    }
}

/// Split `text` into byte ranges on newline boundaries only (never mid-line)
/// so virtualized chunks preserve exact lines and cross-chunk keyboard copy
/// never inserts spurious newlines.
fn chunk_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut lines = 0;
    let mut last_newline: Option<usize> = None;

    for (position, ch) in text.char_indices() {
        if ch != '\n' {
            continue;
        }
        if lines > 0
            && position.saturating_sub(start) > MAX_CHUNK_BYTES
            && let Some(prev_nl) = last_newline
        {
            ranges.push(start..prev_nl);
            start = prev_nl + 1;
            lines = 0;
        }
        lines += 1;
        last_newline = Some(position);
        if lines == CHUNK_LINES || position.saturating_sub(start) >= MAX_CHUNK_BYTES {
            ranges.push(start..position);
            start = position + 1;
            lines = 0;
            last_newline = None;
        }
    }
    if start < text.len() {
        if lines > 0
            && text.len().saturating_sub(start) > MAX_CHUNK_BYTES
            && let Some(prev_nl) = last_newline
        {
            ranges.push(start..prev_nl);
            start = prev_nl + 1;
        }
        if start < text.len() {
            ranges.push(start..text.len());
        }
    } else if start == text.len() && !ranges.is_empty() && text.ends_with('\n') {
        ranges.push(text.len()..text.len());
    }
    ranges
}

/// Header text that ends with an ellipsis when truncated and shows a plain
/// GPUI Kit tooltip only when the laid-out text is actually cut. The tooltip
/// uses `tooltip_font` when given, so code such as a type keeps its font.
fn truncated_header_text(
    id: &'static str,
    text: SharedString,
    min_width: Pixels,
    max_width: Option<Pixels>,
    muted_small: bool,
    tooltip_font: Option<SharedString>,
    cx: &App,
) -> impl IntoElement {
    let cut = Rc::new(Cell::new(false));
    let measure_text = text.clone();
    let tooltip_text = text.clone();
    div()
        .id(id)
        .role(Role::Label)
        .aria_label(text.clone())
        .min_w(min_width)
        .when_some(max_width, |el, w| el.max_w(w))
        .flex_shrink_1()
        .overflow_hidden()
        .when(muted_small, |el| {
            el.text_xs()
                .font_weight(FontWeight::NORMAL)
                .text_color(cx.theme().muted_foreground)
        })
        .managed_tooltip_when(
            {
                let cut = cut.clone();
                move || cut.get()
            },
            // A long type wraps in the tooltip instead of running past the
            // window.
            move |window, cx| {
                Tooltip::new(tooltip_text.clone())
                    .max_w(rems(32.))
                    .when_some(tooltip_font.clone(), |tooltip, font| {
                        tooltip.font_family(font)
                    })
                    .build(window, cx)
            },
        )
        .child(
            div()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(text)
                .on_prepaint(move |bounds, window, _| {
                    let style = window.text_style();
                    let font_size = style.font_size.to_pixels(window.rem_size());
                    let width = window
                        .text_system()
                        .shape_line(
                            measure_text.clone(),
                            font_size,
                            &[style.to_run(measure_text.len())],
                            None,
                        )
                        .width;
                    cut.set(bounds.size.width + px(0.5) < width);
                }),
        )
        .test_support()
}

/// Conservative monospace column estimate for selecting candidate widest lines
/// without shaping every line in a large payload.
fn estimated_columns(line: &str) -> usize {
    line.chars()
        .map(|ch| match ch {
            '\t' => 4,
            // Treat CJK, Hangul, fullwidth forms, and emoji as double-width.
            c if c >= '\u{1100}' => 2,
            _ => 1,
        })
        .sum()
}

/// Return up to two candidate widest lines (max display columns and max char
/// count) so mixed-script payloads (e.g. Cyrillic + long ASCII, or CJK) never
/// clip the widest unwrapped line.
fn widest_line_candidates(text: &str) -> Vec<SharedString> {
    let mut best_cols: Option<(&str, usize)> = None;
    let mut best_chars: Option<(&str, usize)> = None;
    for line in text.split('\n') {
        if line.is_empty() {
            continue;
        }
        let cols = estimated_columns(line);
        if best_cols.is_none_or(|(_, b)| cols > b) {
            best_cols = Some((line, cols));
        }
        let chars = line.chars().count();
        if best_chars.is_none_or(|(_, b)| chars > b) {
            best_chars = Some((line, chars));
        }
    }
    let mut out = Vec::new();
    if let Some((line, _)) = best_cols {
        out.push(SharedString::from(line.to_owned()));
    }
    if let Some((line, _)) = best_chars
        && best_cols.is_none_or(|(other, _)| other != line)
    {
        out.push(SharedString::from(line.to_owned()));
    }
    out
}

/// Shape `line` directly up to 16 KB; for huge single-line blobs, shape real
/// prefix and suffix slices from `line` itself and scale by total columns so
/// wide CJK/emoji lines keep their full scroll width.
fn measure_line_width(
    line: &SharedString,
    font_size: Pixels,
    style: &gpui_kit::TextStyle,
    window: &Window,
) -> Pixels {
    const DIRECT_SHAPE_LIMIT: usize = 16 * 1024;
    if line.len() <= DIRECT_SHAPE_LIMIT {
        let run = style.to_run(line.len());
        return window
            .text_system()
            .shape_line(line.clone(), font_size, &[run], None)
            .width;
    }
    let total_cols = estimated_columns(line.as_ref()).max(1) as f32;
    let prefix: String = line.chars().take(512).collect();
    let suffix: String = line
        .chars()
        .rev()
        .take(512)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let sample_rate = |slice: String| -> Pixels {
        let cols = estimated_columns(&slice).max(1) as f32;
        let shared: SharedString = slice.into();
        let run = style.to_run(shared.len());
        let width = window
            .text_system()
            .shape_line(shared, font_size, &[run], None)
            .width;
        width / cols
    };
    let max_col_width = sample_rate(prefix).max(sample_rate(suffix));
    max_col_width * total_cols * 1.05
}

fn relative_highlights(
    styles: Vec<(Range<usize>, HighlightStyle)>,
    range: &Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    styles
        .into_iter()
        .filter_map(|(style_range, style)| {
            let start = style_range.start.max(range.start);
            let end = style_range.end.min(range.end);
            (start < end).then(|| (start - range.start..end - range.start, style))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        CellInspectorView, CellSnapshot, CellTarget, MAX_CHUNK_BYTES, chunk_ranges,
        widest_line_candidates,
    };
    use crate::cell_format::FormattedCell;
    use gpui_kit::{AppContext as _, SharedString, point, px};
    use uuid::Uuid;

    #[gpui_kit::test]
    fn streaming_row_count_update_preserves_inspector_content_and_scroll(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let target = CellTarget {
            tab_id: Uuid::new_v4(),
            result_id: 1,
            row: 0,
            column: 0,
        };
        let make_snapshot = |row_count: usize| CellSnapshot {
            target,
            column_name: SharedString::from("body"),
            data_type: SharedString::from("varchar"),
            row_count,
            formatted: FormattedCell::new(Some("long line content"), "varchar"),
        };
        let view = cx.new(|cx| {
            CellInspectorView::new(make_snapshot(1), SharedString::from("monospace"), None, cx)
        });
        let (initial_gen, initial_offset) = view.update(cx, |v, _| {
            let offset = point(px(-42.), px(0.));
            v.h_scroll.set_offset(offset);
            (v.generation, v.h_scroll.offset())
        });
        view.update(cx, |v, cx| v.set_snapshot(Some(make_snapshot(50)), cx));
        view.read_with(cx, |v, _| {
            assert_eq!(v.generation, initial_gen);
            assert_eq!(v.h_scroll.offset(), initial_offset);
            assert_eq!(v.snapshot.as_ref().unwrap().row_count, 50);
        });
    }

    #[test]
    fn widest_line_candidates_handles_mixed_scripts_and_cjk() {
        let cyrillic = "П".repeat(160); // 320 bytes, 160 cols
        let ascii = "a".repeat(300); // 300 bytes, 300 cols
        let text = format!("{cyrillic}\n{ascii}");
        let candidates = widest_line_candidates(&text);
        assert!(
            candidates.iter().any(|c| c.as_ref() == ascii.as_str()),
            "wider ASCII line must be included even when Cyrillic line has more bytes"
        );

        let cjk = "漢".repeat(200); // 400 display cols
        let mixed = format!("{ascii}\n{cjk}");
        let mixed_candidates = widest_line_candidates(&mixed);
        assert!(mixed_candidates.iter().any(|c| c.as_ref() == cjk.as_str()));
        assert!(
            mixed_candidates
                .iter()
                .any(|c| c.as_ref() == ascii.as_str())
        );
    }

    #[test]
    fn chunk_ranges_never_split_mid_line_and_round_trip() {
        let long_line = "x".repeat(MAX_CHUNK_BYTES * 2 + 17);
        let ranges = chunk_ranges(&long_line);
        assert_eq!(ranges.len(), 1);
        assert_eq!(&long_line[ranges[0].clone()], long_line);

        let mixed = format!("head\n{long_line}\ntail");
        let mixed_ranges = chunk_ranges(&mixed);
        let joined: String = mixed_ranges
            .iter()
            .map(|r| &mixed[r.clone()])
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(joined, mixed);
        assert!(
            mixed_ranges
                .iter()
                .any(|r| &mixed[r.clone()] == long_line.as_str())
        );

        let many_lines = (0..65)
            .map(|i| format!("line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let many_ranges = chunk_ranges(&many_lines);
        assert_eq!(many_ranges.len(), 3);
        let rejoined: String = many_ranges
            .iter()
            .map(|r| &many_lines[r.clone()])
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(rejoined, many_lines);
    }
}
