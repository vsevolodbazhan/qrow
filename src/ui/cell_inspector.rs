//! Right-side sheet for inspecting the full value of a selected result cell.
//!
//! Automatically pretty-prints JSON and Spark/Trino/Postgres nested values
//! (`STRUCT`, `MAP`, `ARRAY`, `ROW`), highlights JSON with tree-sitter, and
//! stays in sync as the user navigates cells in the active result grid.

use super::result_toolbar::ResultSummary;
use super::*;
use crate::cell_format::{FormattedCell, MAX_HIGHLIGHT_BYTES};
use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::base::{SelectableText, TextSelectionEvent, TextSelectionHandle, input::Rope};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    highlighter::{HighlightTheme, SyntaxHighlighter},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, Entity, HighlightStyle, IntoElement, ListAlignment, ListState,
    Render, Role, ScrollHandle, SharedString, Subscription, TestSupportExt as _, Window, div, list,
    point, px, rems,
};
use std::{ops::Range, sync::Arc};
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
        let chunks: Vec<TextChunk> = chunk_ranges(&normalized)
            .into_iter()
            .map(|range| TextChunk {
                text: normalized[range.clone()].to_owned().into(),
                range,
                highlights: None,
            })
            .collect();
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
    max_line_width: Option<Pixels>,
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
        let wrap = !snapshot.formatted.has_formatted();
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
            rem_size: None,
            last_selection,
            generation: 0,
        };
        view.rebuild_content(cx);
        view
    }

    fn set_snapshot(&mut self, snapshot: Option<CellSnapshot>, cx: &mut Context<Self>) {
        if let (Some(current), Some(next)) = (&self.snapshot, &snapshot)
            && current.target == next.target
            && current.row_count == next.row_count
            && current.formatted == next.formatted
            && current.column_name == next.column_name
            && current.data_type == next.data_type
        {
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
        let selection = content.selections[position].clone();
        let theme = cx.theme().highlight_theme.clone();
        let highlights = content.highlights(position, &theme);
        let id = SharedString::from(format!(
            "cell-inspector-chunk-{}-{position}",
            self.generation
        ));
        let selectable = SelectableText::with_handle(id, selection, text)
            .when_some(highlights, |el, styles| {
                el.highlights(styles.iter().cloned())
            })
            .document_order(position as u64);

        div()
            .id(("cell-inspector-row", position))
            .w_full()
            .min_w_0()
            .px_3()
            .when(position == 0, |el| el.pt_2())
            .when(position + 1 == total_chunks, |el| el.pb_2())
            .font_family(self.code_font.clone())
            .text_xs()
            .text_color(cx.theme().foreground)
            .when(!self.wrap, |el| el.whitespace_nowrap())
            .child(selectable)
            .into_any_element()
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
            return v_flex()
                .id("cell-inspector-empty")
                .test_support()
                .size_full()
                .items_center()
                .justify_center()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(cx.theme().foreground)
                        .child("Cell unavailable"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("Select a cell in the result table to inspect its value."),
                )
                .into_any_element();
        };

        let is_null = snapshot.formatted.is_null();
        let is_empty_string = !is_null && snapshot.formatted.raw.is_empty();
        let has_formatted = snapshot.formatted.has_formatted();
        let skipped_for_size = snapshot.formatted.formatting_skipped_for_size;
        let format_label = snapshot.formatted.format.label();
        let size_summary = snapshot
            .formatted
            .size_summary(self.mode == DisplayMode::Formatted);
        let has_size = !size_summary.is_empty();
        let copy_label = if has_formatted && self.mode == DisplayMode::Formatted {
            "Copy formatted value"
        } else {
            "Copy value"
        };

        let body = if is_null {
            v_flex()
                .id("cell-inspector-null")
                .test_support()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(cx.theme().muted_foreground)
                        .child("NULL"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("This cell has no value."),
                )
                .into_any_element()
        } else if is_empty_string {
            v_flex()
                .id("cell-inspector-empty-string")
                .test_support()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(cx.theme().muted_foreground)
                        .child("Empty string"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("This cell contains zero characters."),
                )
                .into_any_element()
        } else {
            let content_width = if !self.wrap {
                Some(*self.max_line_width.get_or_insert_with(|| {
                    let candidates = self
                        .content
                        .as_ref()
                        .map(|c| c.width_candidates.clone())
                        .unwrap_or_default();
                    if candidates.is_empty() {
                        return px(0.);
                    }
                    let font_size = rems(0.75).to_pixels(rem_size);
                    let mut style = window.text_style();
                    style.font_family = self.code_font.clone();
                    let measured = candidates
                        .iter()
                        .map(|line| measure_line_width(line, font_size, &style, window))
                        .fold(px(0.), Pixels::max);
                    measured + px(40.)
                }))
            } else {
                None
            };
            let rows = list(
                self.list.clone(),
                cx.processor(|this, position, _, cx| {
                    div()
                        .w_full()
                        .min_w_0()
                        .when(this.wrap, |el| el.pr_3())
                        .child(this.render_chunk(position, cx))
                        .into_any_element()
                }),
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
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().secondary.opacity(0.35))
                .overflow_hidden()
                .child(scroller)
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
            .gap_3()
            .pb_2()
            .child(
                h_flex()
                    .id("cell-inspector-toolbar")
                    .test_support()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("cell-inspector-format")
                            .test_support()
                            .role(Role::Label)
                            .aria_label(format_label)
                            .child(ResultSummary::neutral_tag(cx).child(format_label)),
                    )
                    .when(has_formatted, |bar| {
                        bar.child(
                            h_flex()
                                .gap_1()
                                .child(
                                    Button::new("cell-inspector-mode-formatted")
                                        .small()
                                        .ghost()
                                        .label("Formatted")
                                        .selected(self.mode == DisplayMode::Formatted)
                                        .accessibility_label("Show formatted value")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_mode(DisplayMode::Formatted, cx)
                                        })),
                                )
                                .child(
                                    Button::new("cell-inspector-mode-raw")
                                        .small()
                                        .ghost()
                                        .label("Raw")
                                        .selected(self.mode == DisplayMode::Raw)
                                        .accessibility_label("Show raw value")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.set_mode(DisplayMode::Raw, cx)
                                        })),
                                ),
                        )
                    })
                    .when(has_size, |bar| {
                        bar.child(
                            div()
                                .id("cell-inspector-size")
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(size_summary),
                        )
                    })
                    .when(!has_size, |bar| bar.child(div().flex_1()))
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .when(!is_null && !is_empty_string, |actions| {
                                actions.child(
                                    Button::new("cell-inspector-wrap")
                                        .small()
                                        .ghost()
                                        .icon(Icon::new(AssetIconName::TextWrap))
                                        .selected(self.wrap)
                                        .tooltip(if self.wrap {
                                            "Disable line wrap"
                                        } else {
                                            "Wrap lines"
                                        })
                                        .accessibility_label(if self.wrap {
                                            "Disable line wrap"
                                        } else {
                                            "Wrap lines"
                                        })
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.toggle_wrap(cx)),
                                        ),
                                )
                            })
                            .child(
                                Button::new("cell-inspector-copy")
                                    .small()
                                    .ghost()
                                    .icon(IconName::Copy)
                                    .disabled(is_null)
                                    .tooltip(copy_label)
                                    .accessibility_label(copy_label)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.copy_displayed(cx)),
                                    ),
                            ),
                    ),
            )
            .when(skipped_for_size, |col| {
                col.child(
                    div()
                        .id("cell-inspector-size-notice")
                        .test_support()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("Showing raw text because the value is larger than 1 MB."),
                )
            })
            .child(body)
            .into_any_element()
    }
}

impl Qrow {
    /// Open the Cell Value Inspector for the currently focused cell of the
    /// active result table.
    pub(super) fn inspect_selected_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                .child(
                    div()
                        .id("cell-inspector-title")
                        .test_support()
                        .truncate()
                        .min_w(px(48.))
                        .flex_shrink_1()
                        .child(column_name),
                )
                .when_some(data_type, |bar, data_type| {
                    let full_type = data_type.clone();
                    bar.child(
                        div()
                            .id("cell-inspector-type")
                            .test_support()
                            .min_w_0()
                            .flex_shrink_1()
                            .max_w(px(160.))
                            .truncate()
                            .text_xs()
                            .font_weight(FontWeight::NORMAL)
                            .text_color(cx.theme().muted_foreground)
                            .tooltip(move |window, cx| {
                                StatusTooltip::new(full_type.clone(), "").build(None, window, cx)
                            })
                            .child(data_type),
                    )
                })
                .when_some(row_info, |bar, (row, _)| {
                    bar.child(
                        div()
                            .id("cell-inspector-row-label")
                            .test_support()
                            .flex_shrink_0()
                            .text_xs()
                            .font_weight(FontWeight::NORMAL)
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("Row {}", crate::logs::group_digits(row + 1))),
                    )
                })
                .child(div().flex_1().min_w_0())
                .when(row_info.is_some(), |bar| {
                    bar.child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1()
                            .child(
                                Button::new("cell-inspector-prev-row")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ChevronUp)
                                    .disabled(prev_disabled)
                                    .tooltip("Previous row")
                                    .accessibility_label("Previous row")
                                    .on_click(move |_, window, cx| {
                                        let _ = prev_qrow.update(cx, |qrow, cx| {
                                            qrow.step_inspected_row(-1, window, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("cell-inspector-next-row")
                                    .ghost()
                                    .small()
                                    .icon(IconName::ChevronDown)
                                    .disabled(next_disabled)
                                    .tooltip("Next row")
                                    .accessibility_label("Next row")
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
                .title(title_bar)
                .child(view.clone())
                .on_close(move |_, window, cx| {
                    let _ = close.update(cx, |this, cx| this.cell_inspector_closed(window, cx));
                })
        });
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
        if tab.panel.selected != Panel::Results || result.chart_open {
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
                // active tab and result (e.g. toggling Chart or Logs on the same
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
        if tab.panel.selected == Panel::Results && !tab.shown_result().chart_open {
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
    use super::{MAX_CHUNK_BYTES, chunk_ranges, widest_line_candidates};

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
