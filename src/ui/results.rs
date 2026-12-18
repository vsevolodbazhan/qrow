use crate::{
    model::{Column as DataColumn, CopyFormat},
    pagination::Pagination,
    worker::Event,
};
use gpui_kit::base::actions::{
    Cancel, SelectDown, SelectFirst, SelectLast, SelectNextColumn, SelectPageDown, SelectPageUp,
    SelectPrevColumn, SelectUp,
};
use gpui_kit::component::{
    ActiveTheme, ElementExt as _, Sizable, WindowExt,
    input::{Copy, SelectAll},
    menu::{PopupMenu, PopupMenuItem},
    table::{Column, DataTable, TableDelegate, TableState},
    tooltip::ManagedTooltipExt as _,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::{
    borrow::Cow,
    cell::Cell,
    ops::{Range, RangeInclusive},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

// The table binds the plain arrow keys; the results view handles these
// actions before the table does. Shortcuts lists their default keys.
actions!(
    qrow_results,
    [
        ExtendSelectionUp,
        ExtendSelectionDown,
        ExtendSelectionLeft,
        ExtendSelectionRight,
        SelectFirstRow,
        SelectLastRow
    ]
);

/// The key context around the results table.
const CONTEXT: &str = "Results";

/// A rectangle of result cells. Rows are indices into all downloaded rows.
/// Columns are indices into the result columns, without the row number column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    /// The cell where the selection started. Shift extends from it.
    pub anchor: (usize, usize),
    /// The cell that moves with the keyboard, the pointer, or Shift-click.
    pub focus: (usize, usize),
}
impl Selection {
    pub fn cell(row: usize, column: usize) -> Self {
        Self {
            anchor: (row, column),
            focus: (row, column),
        }
    }
    pub fn rows(&self) -> RangeInclusive<usize> {
        self.anchor.0.min(self.focus.0)..=self.anchor.0.max(self.focus.0)
    }
    pub fn columns(&self) -> RangeInclusive<usize> {
        self.anchor.1.min(self.focus.1)..=self.anchor.1.max(self.focus.1)
    }
    pub fn contains(&self, row: usize, column: usize) -> bool {
        self.rows().contains(&row) && self.columns().contains(&column)
    }
    pub fn is_cell(&self) -> bool {
        self.anchor == self.focus
    }
}

/// A copy command with the data that it copies. A menu command copies the
/// cells that were selected when the menu opened.
fn format_plain_text(
    rows: &crate::export::Rows,
    selection: Selection,
    transposed: bool,
) -> std::io::Result<String> {
    use std::io::Write as _;
    let cell = |row: usize, column: usize| {
        rows.get(row)
            .and_then(|values| values.get(column))
            .and_then(|value| value.as_deref())
    };
    let mut out = crate::export::LimitedWriter::new(crate::export::CLIPBOARD_BYTES);
    if selection.is_cell() {
        let (row, column) = selection.focus;
        out.write_all(cell(row, column).unwrap_or("NULL").as_bytes())?;
    } else {
        // The lines and the values of a line follow the layout.
        let (lines, values) = if transposed {
            (selection.columns(), selection.rows())
        } else {
            (selection.rows(), selection.columns())
        };
        for line in lines.clone() {
            if line != *lines.start() {
                out.write_all(b"\n")?;
            }
            for value in values.clone() {
                if value != *values.start() {
                    out.write_all(b"\t")?;
                }
                let (row, column) = if transposed {
                    (value, line)
                } else {
                    (line, value)
                };
                let value = tsv_field(cell(row, column).unwrap_or("NULL"));
                out.write_all(value.as_bytes())?;
            }
        }
    }
    Ok(out.into_text()?.into_string())
}

#[derive(Clone)]
enum ClipboardCopy {
    Text(String),
    PlainText {
        source: Arc<crate::export::Snapshot>,
        selection: Selection,
        transposed: bool,
    },
    Export {
        source: Arc<crate::export::Snapshot>,
        range: (Range<usize>, RangeInclusive<usize>),
        options: crate::export::Settings,
        profile: Option<(uuid::Uuid, u8)>,
        transposed: bool,
    },
    Failed(String),
}
impl ClipboardCopy {
    fn run(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Text(text) => super::export_dialog::copy_text(text.clone(), cx),
            Self::PlainText {
                source,
                selection,
                transposed,
            } => match format_plain_text(source.rows(), *selection, *transposed) {
                Ok(text) => super::export_dialog::copy_text(text, cx),
                Err(error) => super::toast::report_failure(
                    super::export_dialog::copy_failure("Could not copy cells", &error.to_string()),
                    window,
                    cx,
                ),
            },
            Self::Export {
                source,
                range,
                options,
                profile,
                transposed,
            } => super::export_dialog::copy_format(
                source.clone(),
                Some(range.clone()),
                options.clone(),
                *profile,
                *transposed,
                window,
                cx,
            ),
            Self::Failed(error) => super::toast::report_failure(
                super::export_dialog::copy_failure("Could not copy cells", error),
                window,
                cx,
            ),
        }
    }
}

pub struct Results {
    pub columns: Vec<DataColumn>,
    pub rows: crate::export::Rows,
    pub pagination: Pagination,
    pub export: crate::export::Settings,
    pub copy_format: CopyFormat,
    export_profile: Option<(uuid::Uuid, u8)>,
    pub empty_message: Option<SharedString>,
    /// The number of rows that the last statement without a result set changed.
    row_count: Option<u64>,
    headers: Vec<Column>,
    /// Freeze the sample at the first nonempty delivery, even on a font change.
    sample_rows: usize,
    /// Initial standard widths, independent of manual resizing.
    widths: Vec<Pixels>,
    /// The width of the column names of the transposed layout.
    names_width: Pixels,
    /// The rows that the headers of the transposed layout show.
    laid_out: Range<usize>,
    /// The width of each column name in the header font, and whether the
    /// last frame cut the name to fit its column.
    names: Vec<(Pixels, Rc<Cell<bool>>)>,
    /// Whether each column holds numbers, which align on the trailing edge.
    numeric: Vec<bool>,
    /// Whether the table shows each result column as a row and each result
    /// row as a column. The selection keeps result coordinates.
    pub transposed: bool,
    /// The result row of the cell that the last right-click hit, or `None`
    /// for a column name of the transposed layout.
    menu_row: Option<usize>,
    /// The result cell `(row, column)` that the last right-click hit, if any.
    pub menu_cell: Option<(usize, usize)>,
    pub selection: Option<Selection>,
    /// Monotonic counter bumped whenever schema or rows change (including
    /// `clear`), so views like `ResultChartView` detect same-shape reruns.
    pub data_revision: u64,
    drag: Option<Point<Pixels>>,
    drag_hitbox: Option<HitboxId>,
    drag_task: Option<Task<()>>,
    ui_scale: f32,
}
impl Default for Results {
    fn default() -> Self {
        Self {
            columns: vec![],
            rows: crate::export::Rows::default(),
            pagination: Pagination::default(),
            export: crate::export::Settings::default(),
            copy_format: CopyFormat::default(),
            export_profile: None,
            empty_message: None,
            headers: vec![],
            widths: vec![],
            sample_rows: 0,
            names_width: px(0.),
            laid_out: 0..0,
            names: vec![],
            numeric: vec![],
            transposed: false,
            menu_row: None,
            menu_cell: None,
            selection: None,
            data_revision: 0,
            drag: None,
            drag_hitbox: None,
            drag_task: None,
            ui_scale: 1.,
            row_count: None,
        }
    }
}
impl Results {
    pub(super) fn set_export_profile(&mut self, profile: &crate::model::Profile) {
        self.export_profile = Some((profile.id, profile.transfer.settings().concurrent_exports));
    }
    fn px(&self, value: f32) -> Pixels {
        px(self.ui_scale * value)
    }
    /// Set the interface scale and size the columns again. Call this also
    /// after a change of the interface font.
    pub fn set_ui_scale(&mut self, scale: f32, cx: &App) {
        self.ui_scale = scale;
        if !self.columns.is_empty() {
            self.schema(self.columns.clone(), cx);
        }
    }
    pub fn query_event(&mut self, event: &Event, cancelling: bool, statement_count: usize) -> bool {
        let message: Option<SharedString> = match event {
            Event::ResultFinished { partial: true, .. } if self.rows.is_empty() => {
                Some("No rows fit within the preview limit".into())
            }
            Event::ResultFinished { .. } if !self.columns.is_empty() && self.rows.is_empty() => {
                Some("Query returned no rows".into())
            }
            Event::Ready { limited: true, .. } => {
                Some("No rows fit within the preview limit".into())
            }
            Event::Ready { .. } if cancelling => {
                Some("Fetching stopped before any rows arrived".into())
            }
            Event::RowCount(rows) => {
                self.row_count = Some(*rows);
                None
            }
            Event::Ready { .. } if self.columns.is_empty() => Some(if statement_count > 1 {
                format!("{statement_count} statements completed without a result set").into()
            } else if let Some(rows) = self.row_count {
                crate::logs::row_count_label(rows).into()
            } else {
                "Statement completed without a result set".into()
            }),
            Event::Ready { .. } => Some("Query returned no rows".into()),
            Event::Downloaded { .. } => Some("Query returned no rows".into()),
            Event::DownloadFailed { .. } => {
                Some("Export download stopped before any rows arrived".into())
            }
            Event::Cancelled => Some("Query cancelled before any rows arrived".into()),
            Event::Error { .. } => Some("Query failed before any rows arrived".into()),
            _ => None,
        };
        if let Some(message) = message {
            self.empty_message = Some(message);
            return true;
        }
        false
    }

    pub fn schema(&mut self, columns: Vec<DataColumn>, cx: &App) {
        let scale = self.ui_scale;
        let header = ColumnMeasure::new(scale, cx);
        let least = px(scale * MIN_COLUMN_WIDTH);
        self.widths = columns
            .iter()
            .map(|column| least.max(header.width(column)))
            .collect();
        // The column names of the transposed layout use the header layout.
        // A long name is cut at the widest standard width.
        self.names_width = self
            .widths
            .iter()
            .copied()
            .fold(least, Pixels::max)
            .min(px(scale * MAX_NAMES_WIDTH));
        self.names = columns
            .iter()
            .map(|c| (header.text(&c.name, false), Rc::default()))
            .collect();
        self.numeric = columns
            .iter()
            .map(|column| is_numeric(&column.data_type))
            .collect();
        self.columns = columns;
        if self.sample_rows > 0 {
            self.fit_values(&header);
        }
        self.data_revision = self.data_revision.wrapping_add(1);
        self.layout(cx);
    }

    fn fit_values(&mut self, measure: &ColumnMeasure) {
        for (column, width) in self.widths.iter_mut().enumerate() {
            let values =
                (0..self.sample_rows).map(|i| self.rows[i].get(column).and_then(|v| v.as_deref()));
            *width = measure.fit(*width, values);
        }
    }

    /// Append only the new columns when a transposed page is still loading.
    /// Existing columns keep their measured or manually adjusted widths.
    fn append_transposed(&mut self, measure: &ColumnMeasure, padding: Edges<Pixels>) {
        let page = self.page();
        let least = self.px(MIN_COLUMN_WIDTH);
        for row in self.laid_out.end.max(page.start)..page.end {
            let name = (row + 1).to_string();
            let header = measure.text(&name, false) + self.px(18.);
            let values = self.rows[row]
                .iter()
                .take(SAMPLE_SIZE)
                .map(Option::as_deref);
            let width = measure.fit(least.max(header), values);
            self.headers.push(
                Column::new(format!("row-{row}"), name)
                    .min_width(least)
                    .width(width)
                    .paddings(padding)
                    .movable(false),
            );
        }
        self.laid_out = page;
    }

    fn padding(&self) -> Edges<Pixels> {
        // At 100% scale, the inner 4px inset keeps the original 6px text offset.
        Edges {
            top: self.px(3.),
            bottom: self.px(3.),
            left: self.px(2.),
            right: self.px(2.),
        }
    }

    fn layout(&mut self, cx: &App) {
        let padding = self.padding();
        let least = self.px(MIN_COLUMN_WIDTH);
        let measure = ColumnMeasure::new(self.ui_scale, cx);
        if self.sample_rows == 0 && !self.rows.is_empty() {
            self.sample_rows = self.rows.len().min(SAMPLE_SIZE);
            self.fit_values(&measure);
        }
        self.headers.clear();
        self.laid_out = 0..0;
        if self.columns.is_empty() {
            return;
        }
        // Both layouts number their table rows in a fixed first column.
        self.headers.push(
            Column::new("row", "#")
                .width(self.px(48.))
                .paddings(padding)
                .fixed_left()
                .movable(false),
        );
        if self.transposed {
            self.headers.push(
                Column::new("names", "Column")
                    .width(self.names_width)
                    .paddings(padding)
                    .fixed_left()
                    .movable(false),
            );
            self.append_transposed(&measure, padding);
        } else {
            self.headers
                .extend(self.columns.iter().zip(&self.widths).enumerate().map(
                    |(i, (c, width))| {
                        Column::new(i.to_string(), c.name.clone())
                            .min_width(least)
                            .width(*width)
                            .paddings(padding)
                            .movable(false)
                    },
                ));
        }
    }

    /// Whether the table columns no longer match the rows of the page.
    /// Only the transposed layout has a column for each row.
    fn layout_stale(&self) -> bool {
        (self.sample_rows == 0 && !self.rows.is_empty())
            || (self.transposed && self.laid_out != self.page())
    }

    /// The number of fixed table columns: the row numbers, and the column
    /// names of the transposed layout.
    fn fixed_columns(&self) -> usize {
        if self.transposed { 2 } else { 1 }
    }

    /// The result cell of a table cell, or `None` for the row numbers or
    /// the column names. `r` and `c` are table indices.
    fn data_cell(&self, r: usize, c: usize) -> Option<(usize, usize)> {
        let c = c.checked_sub(self.fixed_columns())?;
        let start = self.page().start;
        Some(if self.transposed {
            (start + c, r)
        } else {
            (start + r, c)
        })
    }

    /// The table row and column of a result cell.
    fn table_cell(&self, (row, column): (usize, usize)) -> (usize, usize) {
        let start = self.page().start;
        let fixed = self.fixed_columns();
        if self.transposed {
            (column, row.saturating_sub(start) + fixed)
        } else {
            (row.saturating_sub(start), column + fixed)
        }
    }

    /// Whether a value aligns on the trailing edge: row numbers, and the
    /// numbers of the standard layout. The transposed layout reads as
    /// name and value, so all its values start at the left, next to the
    /// name. `None` is the row number column.
    fn aligns_end(&self, cell: Option<(usize, usize)>) -> bool {
        match cell {
            None => true,
            Some(_) if self.transposed => false,
            Some((_, column)) => self.numeric.get(column).copied().unwrap_or(false),
        }
    }

    /// Whether the selection has a cell in the table row `r`. The other
    /// cells of that row get a tint.
    fn line_selected(&self, r: usize) -> bool {
        self.selection.is_some_and(|selection| {
            if self.transposed {
                selection.columns().contains(&r)
            } else {
                selection.rows().contains(&(self.page().start + r))
            }
        })
    }
    pub fn clear(&mut self) {
        // The next timer turn releases this gesture's capture after a reset.
        let drag_task = self.drag_task.take();
        *self = Self {
            ui_scale: self.ui_scale,
            // A rerun in the same result tab keeps the layout.
            transposed: self.transposed,
            export: self.export.clone(),
            copy_format: self.copy_format,
            export_profile: self.export_profile,
            data_revision: self.data_revision.wrapping_add(1),
            drag_task,
            ..Self::default()
        };
    }

    /// The rows of the current page.
    fn page(&self) -> std::ops::Range<usize> {
        self.pagination.range(self.rows.len())
    }

    /// Select one cell, or extend the selection to it from the anchor.
    pub fn select_cell(&mut self, row: usize, column: usize, extend: bool) {
        self.selection = Some(match self.selection {
            Some(selection) if extend => Selection {
                anchor: selection.anchor,
                focus: (row, column),
            },
            _ => Selection::cell(row, column),
        });
    }

    /// Select whole rows: one row, or the rows from the anchor to `row`.
    pub fn select_rows(&mut self, row: usize, extend: bool) {
        let Some(last) = self.columns.len().checked_sub(1) else {
            return;
        };
        let anchor = match self.selection {
            Some(selection) if extend => selection.anchor.0,
            _ => row,
        };
        self.selection = Some(Selection {
            anchor: (anchor, 0),
            focus: (row, last),
        });
    }

    /// Select whole columns of the current page: one column, or the columns
    /// from the anchor to `column`.
    pub fn select_columns(&mut self, column: usize, extend: bool) {
        let page = self.page();
        if page.is_empty() {
            return;
        }
        let anchor = match self.selection {
            Some(selection) if extend => selection.anchor.1,
            _ => column,
        };
        self.selection = Some(Selection {
            anchor: (page.start, anchor),
            focus: (page.end - 1, column),
        });
    }

    /// Select all cells of the current page.
    pub fn select_page(&mut self) {
        let page = self.page();
        if let (false, Some(last)) = (page.is_empty(), self.columns.len().checked_sub(1)) {
            self.selection = Some(Selection {
                anchor: (page.start, 0),
                focus: (page.end - 1, last),
            });
        }
    }

    /// Move the focus cell within the current page and return it. Without
    /// `extend`, the selection becomes the focus cell. Without a selection,
    /// the first cell of the page becomes selected.
    pub fn move_focus(
        &mut self,
        rows: isize,
        columns: isize,
        extend: bool,
    ) -> Option<(usize, usize)> {
        let page = self.page();
        let last = self.columns.len().checked_sub(1)?;
        if page.is_empty() {
            return None;
        }
        let Some(selection) = self.selection else {
            self.selection = Some(Selection::cell(page.start, 0));
            return Some((page.start, 0));
        };
        let row = selection
            .focus
            .0
            .saturating_add_signed(rows)
            .clamp(page.start, page.end - 1);
        let column = selection.focus.1.saturating_add_signed(columns).min(last);
        self.select_cell(row, column, extend);
        Some((row, column))
    }

    /// The stored value of a cell, or `None` for a null.
    fn value(&self, row: usize, column: usize) -> Option<&str> {
        self.rows
            .get(row)
            .and_then(|values| values.get(column))
            .and_then(|value| value.as_deref())
    }

    /// The plain text of a rectangle. One cell copies its value. A range
    /// copies tab-separated values without a header, which pastes into a
    /// spreadsheet as cells. Values with a tab, a line break, or a quote are
    /// quoted, as spreadsheets expect. The text has the clipboard limit of
    /// the other formats.
    pub fn plain_text(&self, selection: Selection) -> std::io::Result<String> {
        format_plain_text(&self.rows, selection, self.transposed)
    }

    /// The options of **Copy as** in `format`, or `None` for plain text.
    fn copy_as_options(&self, format: CopyFormat) -> Option<crate::export::Settings> {
        use crate::export::{Format, Settings, csv};
        Some(match format {
            CopyFormat::PlainText => return None,
            // The saved CSV options, with column names and a separator that
            // differs from TSV.
            CopyFormat::Csv => {
                let mut csv = self.export.csv.clone();
                csv.header = true;
                if csv.separator == csv::Separator::Tab {
                    csv.separator = csv::Separator::Comma;
                }
                let mut settings = self.export.clone();
                settings.format = Format::Csv;
                settings.csv = csv;
                settings
            }
            CopyFormat::Tsv => {
                let mut settings = Settings::default();
                settings.csv = csv::Preset::Tsv.options();
                settings
            }
            CopyFormat::Markdown => {
                let mut settings = self.export.clone();
                settings.format = Format::Markdown;
                settings
            }
            CopyFormat::Json => {
                let mut settings = self.export.clone();
                settings.format = Format::Json;
                settings
            }
        })
    }

    /// The options of ⌘C and the Copy commands of the menu. Markdown is an
    /// aligned table, independent of the saved Markdown options.
    fn copy_options(&self) -> Option<crate::export::Settings> {
        match self.copy_format {
            CopyFormat::Markdown => {
                let mut settings = crate::export::Settings::default();
                settings.format = crate::export::Format::Markdown;
                settings.markdown.pretty = true;
                Some(settings)
            }
            format => self.copy_as_options(format),
        }
    }

    /// Copy `selection` in the copy format.
    fn clipboard_copy(&self, selection: Selection) -> ClipboardCopy {
        self.clipboard_copy_with_source(selection, None)
    }

    fn clipboard_copy_with_source(
        &self,
        selection: Selection,
        shared_source: Option<&Result<Arc<crate::export::Snapshot>, &std::io::Error>>,
    ) -> ClipboardCopy {
        let Some(options) = self.copy_options() else {
            if let Some(Ok(source)) = shared_source {
                return ClipboardCopy::PlainText {
                    source: source.clone(),
                    selection,
                    transposed: self.transposed,
                };
            }
            return match self.plain_text(selection) {
                Ok(text) => ClipboardCopy::Text(text),
                Err(error) => ClipboardCopy::Failed(error.to_string()),
            };
        };
        let source = match shared_source {
            Some(Ok(source)) => Ok(source.clone()),
            Some(Err(error)) => Err(error.to_string()),
            None => crate::export::Snapshot::new(&self.columns, &self.rows)
                .map(Arc::new)
                .map_err(|error| error.to_string()),
        };
        match source {
            Ok(source) => ClipboardCopy::Export {
                source,
                range: (
                    *selection.rows().start()..selection.rows().end() + 1,
                    selection.columns(),
                ),
                options,
                profile: self.export_profile,
                transposed: self.transposed,
            },
            Err(error) => ClipboardCopy::Failed(error),
        }
    }

    fn empty_state(&self, cx: &App) -> Div {
        let message: SharedString = match &self.empty_message {
            Some(message) => message.clone(),
            None => match super::shortcuts::action_display(&super::RunQuery, cx) {
                Some(keys) => format!("Press {keys} to run a query and preview its results").into(),
                None => "Run a query to preview its results".into(),
            },
        };
        super::panel_empty_state(message, cx)
    }
}
/// Measure headers and cell previews with the fonts used in the grid.
struct ColumnMeasure {
    // A cache of its own, because the measure runs outside a window.
    text: WindowTextSystem,
    font: Font,
    /// The font of the column name, which the header shows in medium weight.
    name_font: Font,
    value_font: Font,
    rem: Pixels,
    scale: f32,
}
impl ColumnMeasure {
    fn new(scale: f32, cx: &App) -> Self {
        let font = font(cx.theme().font_family.clone());
        Self {
            text: WindowTextSystem::new(cx.text_system().clone()),
            value_font: Font {
                features: tabular_numbers(),
                ..font.clone()
            },
            name_font: Font {
                weight: FontWeight::MEDIUM,
                ..font.clone()
            },
            font,
            rem: px(14. * scale),
            scale,
        }
    }
    /// The width of the text at 12/14 rem, or at 10/14 rem when `small`.
    fn text(&self, text: &str, small: bool) -> Pixels {
        let size = self.rem * if small { 10. / 14. } else { 12. / 14. };
        self.measure(text, size, if small { &self.font } else { &self.name_font })
    }

    fn measure(&self, text: &str, size: Pixels, font: &Font) -> Pixels {
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color: Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        self.text.layout_line(text, size, &[run], None).width
    }
    fn fit<'a>(&self, mut width: Pixels, values: impl Iterator<Item = Option<&'a str>>) -> Pixels {
        let limit = px(MAX_VALUE_WIDTH * self.scale);
        for value in values {
            if width >= limit {
                break;
            }
            let text = cell_preview(value.unwrap_or("NULL"));
            let value_width = self.measure(text, self.rem * (12. / 14.), &self.value_font);
            // Column padding, inner text insets and room for rounding.
            width = width.max((value_width + px(14. * self.scale)).min(limit));
        }
        width
    }

    /// The column width that shows the full header, including the paddings
    /// of the table cell and of `render_th`.
    fn width(&self, column: &DataColumn) -> Pixels {
        let scale = self.scale;
        let name = self.text(&column.name, false);
        let data_type = self.text(&display_type(&column.data_type), true);
        // Two `px_1` insets and one `gap_2` are 1 rem, the column paddings
        // are 4px, and the table keeps 6px less the right padding for its
        // sort icon. Two more pixels absorb the cell border and rounding.
        let cell = px(scale * 4.) + (px(6.) - px(scale * 2.)).max(px(0.)) + px(2.);
        name + data_type + self.rem + cell
    }
}

impl Results {
    /// The name and the type of the result column in the table row `r` of
    /// the transposed layout. A click selects that column on the page.
    fn render_name(
        &self,
        r: usize,
        line_selected: bool,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement + use<> {
        let (name, data_type) = self
            .columns
            .get(r)
            .map(|column| {
                (
                    SharedString::from(column.name.clone()),
                    display_type(&column.data_type),
                )
            })
            .unwrap_or_default();
        let measured = self.names.get(r).map(|(width, cut)| (*width, cut.clone()));
        div()
            .id(("cell", 1usize))
            .test_support()
            .role(Role::RowHeader)
            .aria_label(name.clone())
            .size_full()
            .px_1()
            .rounded_sm()
            .flex()
            .items_center()
            .gap_2()
            .overflow_hidden()
            .text_size(rems(12. / 14.))
            .when(line_selected, |el| {
                el.bg(cx.theme().selection.opacity(SELECTED_ROW_TINT))
            })
            // A name that its column cuts shows in full in a tooltip.
            .when_some(measured.clone(), |el, (_, cut)| {
                let name = name.clone();
                el.managed_tooltip_when(
                    move || cut.get(),
                    move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx)
                    },
                )
            })
            .child(
                div()
                    .id(("column-name-cell", r))
                    .test_support()
                    .truncate()
                    .text_color(cx.theme().foreground)
                    .font_weight(FontWeight::MEDIUM)
                    .when_some(measured, |el, (width, cut)| {
                        el.on_prepaint(move |bounds, _, _| {
                            cut.set(bounds.size.width + px(0.5) < width)
                        })
                    })
                    .child(name),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(rems(10. / 14.))
                    .text_color(cx.theme().muted_foreground)
                    .child(data_type),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |state, event: &MouseDownEvent, window, cx| {
                    state
                        .delegate_mut()
                        .select_columns(r, event.modifiers.shift);
                    window.focus(&state.focus_handle(cx), cx);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |state, _, window, cx| {
                    let data = state.delegate_mut();
                    // A column name is not a result row.
                    data.menu_row = None;
                    data.menu_cell = None;
                    if !data.line_selected(r) {
                        data.select_columns(r, false);
                    }
                    window.focus(&state.focus_handle(cx), cx);
                    cx.notify();
                }),
            )
    }
}

/// Automatic sizing samples only the first batch. Manual resizing can
/// go below the header width or above the value cap.
const SAMPLE_SIZE: usize = 32;
const MIN_COLUMN_WIDTH: f32 = 48.;
const MAX_VALUE_WIDTH: f32 = 320.;

/// The most width of the column names of the transposed layout, in points
/// of the 100% scale. A longer name is cut and shows in full in a tooltip.
const MAX_NAMES_WIDTH: f32 = 320.;

/// The share of the selection color in the other cells of a selected row.
const SELECTED_ROW_TINT: f32 = 0.35;

/// Whether a column of `data_type` holds numbers.
fn is_numeric(data_type: &str) -> bool {
    let base = data_type
        .split(['(', ' '])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "tinyint"
            | "smallint"
            | "int"
            | "integer"
            | "bigint"
            | "int2"
            | "int4"
            | "int8"
            | "float"
            | "float4"
            | "float8"
            | "real"
            | "double"
            | "decimal"
            | "numeric"
            | "number"
            | "money"
    )
}

/// The most characters of a value that a cell shows.
const CELL_PREVIEW_CHARS: usize = 500;

/// The start of `value` that a cell shows.
fn cell_preview(value: &str) -> &str {
    // A character has at least one byte.
    if value.len() <= CELL_PREVIEW_CHARS {
        return value;
    }
    match value.char_indices().nth(CELL_PREVIEW_CHARS) {
        Some((end, _)) => &value[..end],
        None => value,
    }
}

/// The data type as the catalog tree shows it: drivers report some types in
/// uppercase.
/// The short type shown next to a column name in the table header and
/// inspector header.
pub(super) fn display_type(data_type: &str) -> String {
    data_type.to_lowercase()
}

/// Digits of equal width, so that numbers in a column line up.
fn tabular_numbers() -> FontFeatures {
    thread_local! {
        static FEATURES: FontFeatures = FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));
    }
    FEATURES.with(Clone::clone)
}

impl TableDelegate for Results {
    fn columns_count(&self, _: &App) -> usize {
        self.headers.len()
    }
    fn rows_count(&self, _: &App) -> usize {
        if self.transposed {
            // Without table columns for the rows, the table is empty.
            if self.laid_out.is_empty() {
                0
            } else {
                self.columns.len()
            }
        } else {
            self.pagination.range(self.rows.len()).len()
        }
    }
    fn column(&self, c: usize, _: &App) -> Column {
        self.headers[c].clone()
    }
    fn render_tr(
        &mut self,
        row: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        // The first row's outline sits inside the row; later outlines overlap
        // the preceding border. Reserve that pixel below the header as well.
        div().id(("row", row)).when(row == 0, |el| el.pt(px(1.)))
    }
    fn render_th(
        &mut self,
        c: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let transposed = self.transposed;
        // The header of a result column: its name, which a narrow column
        // can cut, and its type.
        let column = (!transposed)
            .then(|| c.checked_sub(1))
            .flatten()
            .and_then(|i| Some((i, self.names.get(i)?)));
        div()
            .id(("column-header", c))
            .test_support()
            .role(Role::ColumnHeader)
            .flex()
            .items_center()
            .gap_2()
            .size_full()
            .px_1()
            .overflow_hidden()
            .text_size(rems(12. / 14.))
            .rounded_sm()
            // A click selects the column, so the header shows that it reacts.
            .hover(|el| el.bg(cx.theme().table_hover))
            .aria_label(self.headers[c].name.clone())
            .on_click(cx.listener(move |state, event: &ClickEvent, window, cx| {
                let data = state.delegate_mut();
                let extend = event.modifiers().shift;
                match (c, data.transposed) {
                    (0, _) | (1, true) => data.select_page(),
                    // A row number selects that result row.
                    (c, true) => data.select_rows(data.laid_out.start + c - 2, extend),
                    (c, false) => data.select_columns(c - 1, extend),
                }
                window.focus(&state.focus_handle(cx), cx);
                cx.notify();
            }))
            // Column names start at the left, also over numbers, which align
            // on the right in the cells. The row-number header stays over its
            // numbers.
            .when(c == 0, |el| el.justify_end())
            // A column name that its column cuts shows in full in a tooltip.
            .when_some(column, |el, (_, (_, cut))| {
                let name = self.headers[c].name.clone();
                let cut = cut.clone();
                el.managed_tooltip_when(
                    move || cut.get(),
                    move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(name.clone()).build(window, cx)
                    },
                )
            })
            .child(
                div()
                    .id(("column-name", c))
                    .test_support()
                    .truncate()
                    .text_color(cx.theme().foreground)
                    .font_weight(FontWeight::MEDIUM)
                    .when(transposed, |el| el.font_features(tabular_numbers()))
                    .when_some(column, |el, (_, (width, cut))| {
                        let (width, cut) = (*width, cut.clone());
                        el.on_prepaint(move |bounds, _, _| {
                            cut.set(bounds.size.width + px(0.5) < width)
                        })
                    })
                    .child(self.headers[c].name.clone()),
            )
            .when_some(column, |el, (i, _)| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_size(rems(10. / 14.))
                        .text_color(cx.theme().muted_foreground)
                        .child(display_type(&self.columns[i].data_type)),
                )
            })
    }
    fn cell_background(&self, r: usize, c: usize, cx: &App) -> Option<Hsla> {
        let cell = self.data_cell(r, c)?;
        let selection = self.selection?;
        if selection.contains(cell.0, cell.1) {
            Some(cx.theme().selection)
        } else if self.line_selected(r) {
            Some(cx.theme().selection.opacity(SELECTED_ROW_TINT))
        } else {
            None
        }
    }
    fn render_td(
        &mut self,
        r: usize,
        c: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let transposed = self.transposed;
        let line_selected = self.line_selected(r);
        if transposed && c == 1 {
            return self.render_name(r, line_selected, cx).into_any_element();
        }
        let cell = self.data_cell(r, c);
        let value = cell.and_then(|(row, column)| self.value(row, column));
        let null = cell.is_some() && value.is_none();
        // One shared copy of the preview serves the label and the text.
        // A row number counts the table rows: the result rows, or the
        // result columns of the transposed layout.
        let number = if transposed {
            r + 1
        } else {
            self.page().start + r + 1
        };
        let display = match cell {
            None => SharedString::from(number.to_string()),
            Some(_) => SharedString::new(cell_preview(value.unwrap_or("NULL"))),
        };
        let numeric = self.aligns_end(cell);
        let selection = self.selection.filter(|_| cell.is_some());
        let selected = selection
            .zip(cell)
            .is_some_and(|(s, (row, column))| s.contains(row, column));
        // The focus cell shows a ring, also when it is the only selected cell.
        let focus = selection.zip(cell).is_some_and(|(s, cell)| s.focus == cell);
        // The other cells of a selected line, and its row number, get a
        // faint tint, so the line of the selection is easy to follow.
        let row_selected = !selected && line_selected;
        div()
            .id(("cell", c))
            .test_support()
            .role(Role::Cell)
            .aria_label(display.clone())
            .size_full()
            .px_1()
            .rounded_sm()
            .flex()
            .items_center()
            .text_size(rems(12. / 14.))
            .font_features(tabular_numbers())
            .when(numeric && !null, |el| el.justify_end())
            .overflow_hidden()
            .text_color(cx.theme().foreground)
            .when(cell.is_none() || null, |el| {
                el.text_color(cx.theme().muted_foreground)
            })
            .when(row_selected, |el| {
                el.bg(cx.theme().selection.opacity(SELECTED_ROW_TINT))
            })
            .when(selected, |el| {
                el.bg(cx.theme().selection)
                    .text_color(cx.theme().foreground)
            })
            .when(focus, |el| el.border_1().border_color(cx.theme().ring))
            .child(div().truncate().child(display))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |state, event: &MouseDownEvent, window, cx| {
                    let data = state.delegate_mut();
                    match cell {
                        // The row number of the transposed layout selects
                        // that result column, as its name does.
                        None if data.transposed => data.select_columns(r, event.modifiers.shift),
                        None => {
                            let row = data.page().start + r;
                            data.select_rows(row, event.modifiers.shift)
                        }
                        Some((row, column)) => {
                            data.menu_cell = None;
                            data.select_cell(row, column, event.modifiers.shift);
                            if event.click_count >= 2 && !event.modifiers.shift {
                                data.drag = None;
                                window.dispatch_action(Box::new(super::InspectCell), cx);
                            } else {
                                data.drag = Some(event.position);
                                if let Some(hitbox) = data.drag_hitbox {
                                    window.capture_pointer(hitbox);
                                }
                                start_drag(state, window, cx);
                            }
                        }
                    }
                    window.focus(&state.focus_handle(cx), cx);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |state, _, window, cx| {
                    let data = state.delegate_mut();
                    if cell.is_none() && data.transposed {
                        // A result column is not a result row.
                        data.menu_row = None;
                        data.menu_cell = None;
                        if !data.line_selected(r) {
                            data.select_columns(r, false);
                        }
                        window.focus(&state.focus_handle(cx), cx);
                        cx.notify();
                        return;
                    }
                    let row = match cell {
                        Some((row, _)) => row,
                        None => data.page().start + r,
                    };
                    data.menu_row = Some(row);
                    data.menu_cell = cell;
                    // A right-click inside the selection keeps it for the menu.
                    let inside = data.selection.is_some_and(|s| match cell {
                        Some((row, column)) => s.contains(row, column),
                        None => s.rows().contains(&row),
                    });
                    if !inside {
                        match cell {
                            Some((row, column)) => data.select_cell(row, column, false),
                            None => data.select_rows(row, false),
                        }
                    }
                    window.focus(&state.focus_handle(cx), cx);
                    cx.notify();
                }),
            )
            .into_any_element()
    }
    fn context_menu(
        &mut self,
        row: usize,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        // The table row of the transposed layout is a result column, so the
        // result row comes from the right-clicked cell.
        let result_row = if self.transposed {
            self.menu_row
        } else {
            Some(self.page().start + row)
        };
        let in_line = self.line_selected(row);
        let label = match self.selection {
            Some(selection) if selection.is_cell() && in_line => "Copy cell",
            Some(selection) if !selection.is_cell() && in_line => "Copy selection",
            _ => "",
        };
        let source =
            crate::export::Snapshot::new(&self.columns, &self.rows).map(std::sync::Arc::new);
        let shared_source = match &source {
            Ok(source) => Ok(source.clone()),
            Err(error) => Err(error),
        };
        let selection = self
            .selection
            .filter(|_| !label.is_empty())
            .map(|selection| self.clipboard_copy_with_source(selection, Some(&shared_source)));
        let last = self.columns.len().saturating_sub(1);
        let row_copy = result_row.map(|row| {
            let label = if self.transposed {
                SharedString::from(format!("Copy row {}", row + 1))
            } else {
                SharedString::from("Copy row")
            };
            let copy = self.clipboard_copy_with_source(
                Selection {
                    anchor: (row, 0),
                    focus: (row, last),
                },
                Some(&shared_source),
            );
            (label, copy)
        });
        let range = self.selection.map(|selection| {
            (
                *selection.rows().start()..selection.rows().end() + 1,
                selection.columns(),
            )
        });
        let plain_selection = self.selection;
        let formats = [
            CopyFormat::Csv,
            CopyFormat::Tsv,
            CopyFormat::Markdown,
            CopyFormat::Json,
        ]
        .map(|format| (format.label(), self.copy_as_options(format)));
        let export_profile = self.export_profile;
        let transposed = self.transposed;
        let can_inspect = (self.menu_cell.is_some() || self.selection.is_some()) && in_line;
        let menu = menu.when(can_inspect, |menu| {
            menu.item(
                PopupMenuItem::new("Inspect cell…")
                    .action(Box::new(super::InspectCell))
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(super::InspectMenuCell), cx);
                    }),
            )
            .separator()
        });
        let menu = if let Ok(source) = source {
            let submenu = PopupMenu::build(window, cx, move |menu, _, _| {
                let menu = menu.when_some(plain_selection, |menu, selection| {
                    let source = source.clone();
                    menu.item(PopupMenuItem::new(CopyFormat::PlainText.label()).on_click(
                        move |_, window, cx| {
                            ClipboardCopy::PlainText {
                                source: source.clone(),
                                selection,
                                transposed,
                            }
                            .run(window, cx)
                        },
                    ))
                });
                formats
                    .iter()
                    .filter_map(|(label, options)| Some((*label, options.clone()?)))
                    .fold(menu, |menu, (label, options)| {
                        let source = source.clone();
                        let range = range.clone();
                        menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                            super::export_dialog::copy_format(
                                source.clone(),
                                range.clone(),
                                options.clone(),
                                export_profile,
                                transposed,
                                window,
                                cx,
                            );
                        }))
                    })
            });
            menu.item(PopupMenuItem::submenu("Copy as", submenu))
        } else {
            menu
        };
        menu.when_some(selection, |menu, copy| {
            // The action only shows the shortcut: a click runs the handler.
            menu.item(
                PopupMenuItem::new(label)
                    .action(Box::new(Copy))
                    .on_click(move |_, window, cx| copy.run(window, cx)),
            )
        })
        .when_some(row_copy, |menu, (label, copy)| {
            menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| copy.run(window, cx)))
        })
    }
    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        self.empty_state(cx)
    }
}

/// Clear the cell selection after a click outside the results area.
pub fn selection_boundary(table: &Entity<TableState<Results>>) -> Div {
    let table = table.clone();
    div().on_mouse_down_out(move |_, window, cx| {
        if window.has_active_dialog(cx) || window.has_active_sheet(cx) {
            return;
        }
        table.update(cx, |state, cx| {
            if state.delegate().selection.is_some() || state.selected_row().is_some() {
                state.delegate_mut().selection = None;
                state.delegate_mut().drag = None;
                state.clear_selection(cx);
            }
        });
    })
}

/// Handle horizontal wheel motion before the row list consumes the event.
/// Vertical motion stays with the virtual list; Shift-wheel also scrolls columns.
pub fn horizontal_scroll(table: &Entity<TableState<Results>>, scale: f32) -> impl IntoElement {
    let table = table.clone();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            window.on_mouse_event(move |event: &ScrollWheelEvent, phase, _, cx| {
                if !phase.capture() || !bounds.contains(&event.position) {
                    return;
                }
                let delta = event.delta.pixel_delta(px(24. * scale));
                let dx = if event.modifiers.shift && delta.x == px(0.) {
                    delta.y
                } else {
                    delta.x
                };
                if dx == px(0.) || (!event.modifiers.shift && dx.abs() < delta.y.abs()) {
                    return;
                }
                table.update(cx, |state, cx| {
                    let handle = &state.horizontal_scroll_handle;
                    let mut offset = handle.offset();
                    offset.x += dx;
                    handle.set_offset(offset);
                    cx.notify();
                });
                cx.stop_propagation();
            });
        },
    )
    .absolute()
    .size_full()
    .inset_0()
}

/// Capture moves and release even after the pointer leaves a virtualized cell.
fn drag_selection(table: &Entity<TableState<Results>>) -> impl IntoElement {
    let geometry = table.downgrade();
    let events = table.downgrade();
    canvas(
        move |bounds, window, cx| {
            let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
            let _ = geometry.update(cx, |state, _| {
                state.delegate_mut().drag_hitbox = Some(hitbox.id)
            });
        },
        move |_, _, window, _| {
            let moves = events.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if !phase.capture() {
                    return;
                }
                let _ = moves.update(cx, |state, cx| {
                    if state.delegate().drag.is_none() {
                        return;
                    }
                    if event.pressed_button != Some(MouseButton::Left) {
                        state.delegate_mut().drag = None;
                        window.release_pointer();
                        return;
                    }
                    state.delegate_mut().drag = Some(event.position);
                    update_drag(state, event.position, cx);
                    cx.stop_propagation();
                });
            });
            let release = events;
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase.capture() && event.button == MouseButton::Left {
                    let _ = release.update(cx, |state, cx| {
                        if state.delegate_mut().drag.take().is_some() {
                            update_drag(state, event.position, cx);
                            state.delegate_mut().drag_task = None;
                            window.release_pointer();
                        }
                    });
                }
            });
        },
    )
    .absolute()
    .size_full()
    .inset_0()
}

fn update_drag(
    state: &mut TableState<Results>,
    position: Point<Pixels>,
    cx: &mut Context<TableState<Results>>,
) {
    if let Some((row, column)) = state.cell_at_position(position, cx) {
        let data = state.delegate_mut();
        // The pointer over the row numbers or the column names extends to
        // the first result cell of its line.
        let Some(focus) = data.data_cell(row, column.max(data.fixed_columns())) else {
            return;
        };
        if let Some(selection) = data.selection.as_mut()
            && selection.focus != focus
        {
            selection.focus = focus;
            cx.notify();
        }
    }
}

/// Keep scrolling while a held pointer stays at an edge, even without new moves.
fn start_drag(
    state: &mut TableState<Results>,
    window: &mut Window,
    cx: &mut Context<TableState<Results>>,
) {
    let capture = window.captured_hitbox();
    state.delegate_mut().drag_task = Some(cx.spawn_in(window, async move |weak, cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(16))
                .await;
            let keep = weak.update_in(cx, |state, window, cx| {
                let Some(position) = state.delegate().drag else {
                    if capture.is_some() && window.captured_hitbox() == capture {
                        window.release_pointer();
                    }
                    return false;
                };
                if window.captured_hitbox() != capture {
                    state.delegate_mut().drag = None;
                    return false;
                }
                if !state.focus_handle(cx).contains_focused(window, cx)
                    || window.has_active_dialog(cx)
                    || window.has_modal_sheet(cx)
                    || !window.is_window_active()
                {
                    state.delegate_mut().drag = None;
                    window.release_pointer();
                    return false;
                }
                let bounds = state.body_bounds();
                // Match the table's zoom: a row-height edge band, with a bounded step.
                let row_height = state.row_height();
                let edge = |value: Pixels, low: Pixels, high: Pixels| {
                    if value < low + row_height {
                        1.
                    } else if value > high - row_height {
                        -1.
                    } else {
                        0.
                    }
                };
                let delta = point(
                    row_height * 0.5 * edge(position.x, bounds.left(), bounds.right()),
                    row_height * 0.3 * edge(position.y, bounds.top(), bounds.bottom()),
                );
                if state.scroll_by(delta, cx) {
                    update_drag(state, position, cx);
                    cx.notify();
                }
                true
            });
            if !matches!(keep, Ok(true)) {
                break;
            }
        }
    }));
}

pub(super) fn view(
    table: &Entity<TableState<Results>>,
    modal: bool,
    scale: f32,
    cx: &App,
) -> AnyElement {
    let data = table.read(cx).delegate();
    if data.columns.is_empty() {
        return data.empty_state(cx).into_any_element();
    }

    let keys = keyboard(table);
    keys.size_full()
        .min_h_0()
        .min_w_0()
        .relative()
        .overflow_hidden()
        .child(
            DataTable::new(table)
                .small()
                .stripe(true)
                .bordered(false)
                .scrollbar_visible(true, true),
        )
        .when(!modal, |el| {
            el.child(horizontal_scroll(table, scale))
                .child(drag_selection(table))
        })
        .into_any_element()
}

/// Quote a value for tab-separated text when it contains a separator.
fn tsv_field(value: &str) -> Cow<'_, str> {
    if value.contains(['\t', '\n', '\r', '"']) {
        Cow::Owned(format!("\"{}\"", value.replace('"', "\"\"")))
    } else {
        Cow::Borrowed(value)
    }
}

/// Move the focus cell and scroll it into view.
fn move_focus(
    table: &Entity<TableState<Results>>,
    rows: isize,
    columns: isize,
    extend: bool,
    cx: &mut App,
) {
    table.update(cx, |state, cx| {
        // The keys move on screen: down goes to the next result column of
        // the transposed layout.
        let (rows, columns) = if state.delegate().transposed {
            (columns, rows)
        } else {
            (rows, columns)
        };
        if let Some(focus) = state.delegate_mut().move_focus(rows, columns, extend) {
            scroll_to_cell(state, focus, cx);
        }
        cx.notify();
    });
}

/// Scroll the table so that a result cell is in view.
pub(super) fn scroll_to_cell(
    state: &mut TableState<Results>,
    cell: (usize, usize),
    cx: &mut Context<TableState<Results>>,
) {
    let (row, column) = state.delegate().table_cell(cell);
    state
        .vertical_scroll_handle
        .scroll_to_item(row, ScrollStrategy::Nearest);
    state.scroll_to_col(column, cx);
}

/// The rows that Page Up and Page Down move: the visible rows less one.
fn page_step(table: &Entity<TableState<Results>>, cx: &App) -> isize {
    let rows = table.read(cx).visible_range().rows().len();
    rows.saturating_sub(1).max(1) as isize
}

/// Whether the keys belong to the table. The open context menu of the table
/// is inside the results view too; while it has the focus, its keys stay
/// with the menu.
fn table_keys(window: &Window) -> bool {
    !window
        .context_stack()
        .iter()
        .any(|context| context.contains("PopupMenu"))
}

/// The keyboard of the results table. The handlers run before the table's
/// own handlers, so the table keeps no row or column selection of its own.
fn keyboard(table: &Entity<TableState<Results>>) -> Div {
    macro_rules! step {
        ($action:ty, $rows:expr, $columns:expr, $extend:expr) => {{
            let table = table.clone();
            move |_: &$action, window: &mut Window, cx: &mut App| {
                if table_keys(window) {
                    cx.stop_propagation();
                    move_focus(&table, $rows, $columns, $extend, cx);
                }
            }
        }};
    }
    let far = isize::MAX / 2;
    let page_up = table.clone();
    let page_down = table.clone();
    let cancel = table.clone();
    let copy = table.clone();
    let all = table.clone();
    div()
        .key_context(CONTEXT)
        .capture_action(step!(SelectUp, -1, 0, false))
        .capture_action(step!(SelectDown, 1, 0, false))
        .capture_action(step!(SelectPrevColumn, 0, -1, false))
        .capture_action(step!(SelectNextColumn, 0, 1, false))
        .capture_action(step!(SelectFirst, 0, -far, false))
        .capture_action(step!(SelectLast, 0, far, false))
        .capture_action(step!(SelectFirstRow, -far, 0, false))
        .capture_action(step!(SelectLastRow, far, 0, false))
        .capture_action(step!(ExtendSelectionUp, -1, 0, true))
        .capture_action(step!(ExtendSelectionDown, 1, 0, true))
        .capture_action(step!(ExtendSelectionLeft, 0, -1, true))
        .capture_action(step!(ExtendSelectionRight, 0, 1, true))
        .capture_action(move |_: &SelectPageUp, window, cx| {
            if table_keys(window) {
                cx.stop_propagation();
                let step = page_step(&page_up, cx);
                move_focus(&page_up, -step, 0, false, cx);
            }
        })
        .capture_action(move |_: &SelectPageDown, window, cx| {
            if table_keys(window) {
                cx.stop_propagation();
                let step = page_step(&page_down, cx);
                move_focus(&page_down, step, 0, false, cx);
            }
        })
        .capture_action(move |_: &Cancel, window, cx| {
            // Escape closes an open side sheet first; otherwise it clears a
            // cell selection or goes on to the window.
            if !table_keys(window) || window.has_active_sheet(cx) {
                return;
            }
            cancel.update(cx, |state, cx| {
                if state.delegate_mut().selection.take().is_some() {
                    state.delegate_mut().drag = None;
                    state.delegate_mut().drag_task = None;
                    window.release_pointer();
                    cx.stop_propagation();
                    cx.notify();
                }
            });
        })
        .on_action(move |_: &Copy, window, cx| {
            if !table_keys(window) {
                return;
            }
            let data = copy.read(cx).delegate();
            let Some(selection) = data.selection else {
                return;
            };
            let copy = data.clipboard_copy(selection);
            cx.stop_propagation();
            copy.run(window, cx);
        })
        .on_action(move |_: &SelectAll, window, cx| {
            if !table_keys(window) {
                return;
            }
            all.update(cx, |state, cx| {
                state.delegate_mut().select_page();
                cx.notify();
            });
        })
}

/// Move within downloaded results and reset selection and vertical position.
pub fn select_page(table: &Entity<TableState<Results>>, page: usize, cx: &mut App) {
    table.update(cx, |state, cx| {
        let data = state.delegate_mut();
        if data.pagination.select(page, data.rows.len()) {
            data.selection = None;
            data.drag = None;
            state.clear_selection(cx);
            if state.delegate().transposed {
                // The rows of the new page are new table columns.
                state
                    .horizontal_scroll_handle
                    .set_offset(point(px(0.), px(0.)));
                refresh(state, cx);
            }
            state.scroll_to_row(0, cx);
            cx.notify();
        }
    });
}

/// Build the table columns again, for example after a new schema, a scale
/// change, or a new layout.
pub fn refresh(state: &mut TableState<Results>, cx: &mut Context<TableState<Results>>) {
    state.delegate_mut().layout(cx);
    state.refresh(cx);
}

/// Keep manual widths when another batch extends a transposed page.
pub fn remember_resize(
    state: &mut TableState<Results>,
    event: &gpui_kit::component::table::TableEvent,
    _: &mut Context<TableState<Results>>,
) {
    if let gpui_kit::component::table::TableEvent::ColumnWidthsChanged(widths) = event {
        for (header, width) in state.delegate_mut().headers.iter_mut().zip(widths) {
            header.width = *width;
        }
    }
}

/// Fit the first batch and add transposed columns as rows arrive.
pub fn rows_changed(state: &mut TableState<Results>, cx: &mut Context<TableState<Results>>) {
    let data = state.delegate_mut();
    data.data_revision = data.data_revision.wrapping_add(1);
    if data.layout_stale() {
        if data.transposed && !data.laid_out.is_empty() {
            data.append_transposed(&ColumnMeasure::new(data.ui_scale, cx), data.padding());
            state.refresh(cx);
        } else {
            refresh(state, cx);
        }
    }
    cx.notify();
}

/// Show the result in the transposed or the standard layout. The selection
/// keeps its cells and stays in view.
pub fn set_transposed(table: &Entity<TableState<Results>>, transposed: bool, cx: &mut App) {
    table.update(cx, |state, cx| {
        if state.delegate().transposed == transposed {
            return;
        }
        let fixed = |state: &TableState<Results>| {
            let data = state.delegate();
            data.headers
                .iter()
                .take(data.fixed_columns())
                .map(|column| column.width)
                .sum::<Pixels>()
        };
        // Measure the old layout before the change: the scrolled columns
        // get the width that the fixed column and the room for the vertical
        // scrollbar leave. `None` before the first layout.
        let old_fixed = fixed(state);
        let old_room = state.vertical_scrollbar_room(cx);
        let viewport = Some(state.horizontal_scroll_handle.bounds().size.width)
            .filter(|width| *width > px(0.));
        let data = state.delegate_mut();
        data.transposed = transposed;
        // The drag task releases the pointer on its next turn.
        data.drag = None;
        data.menu_row = None;
        data.menu_cell = None;
        let focus = data.selection.map(|selection| selection.focus);
        state
            .horizontal_scroll_handle
            .set_offset(point(px(0.), px(0.)));
        refresh(state, cx);
        let viewport = viewport.map(|width| {
            width + old_fixed + old_room - fixed(state) - state.vertical_scrollbar_room(cx)
        });
        match focus {
            Some(focus) => {
                let (row, column) = state.delegate().table_cell(focus);
                state
                    .vertical_scroll_handle
                    .scroll_to_item(row, ScrollStrategy::Nearest);
                // The last frame measured the old fixed column, so compute
                // the offset from the new widths.
                let data = state.delegate();
                let offset = viewport.and_then(|viewport| {
                    column_offset(&data.headers, data.fixed_columns(), column, viewport)
                });
                match offset {
                    Some(x) => state.horizontal_scroll_handle.set_offset(point(x, px(0.))),
                    None => state.scroll_to_col(column, cx),
                }
            }
            None => state.scroll_to_row(0, cx),
        }
        cx.notify();
    });
}

/// The horizontal offset, from the start, that shows the table column
/// `column` fully in a viewport of `viewport` after the `fixed` columns.
/// `None` before the first layout.
fn column_offset(
    headers: &[Column],
    fixed: usize,
    column: usize,
    viewport: Pixels,
) -> Option<Pixels> {
    if viewport <= px(0.) {
        return None;
    }
    let scrolled = headers.get(fixed..)?;
    let index = column.checked_sub(fixed)?;
    let left: Pixels = scrolled.get(..index)?.iter().map(|c| c.width).sum();
    let right = left + scrolled.get(index)?.width;
    // A column wider than the viewport shows its start.
    Some(-(right - viewport).max(px(0.)).min(left))
}

#[cfg(test)]
mod tests {
    use super::{CELL_PREVIEW_CHARS, DataColumn, Event, Results, cell_preview};
    use gpui_kit::{TestAppContext, px};

    fn column(name: &str, data_type: &str) -> DataColumn {
        DataColumn {
            name: name.into(),
            data_type: data_type.into(),
        }
    }

    #[gpui_kit::test]
    fn scaling_preserves_page_and_query_state_and_clear_preserves_scale(cx: &mut TestAppContext) {
        cx.update(crate::ui::init);
        cx.update(|cx| {
            let mut results = Results::default();
            results.schema(vec![column("value", "STRING")], cx);
            results.rows = vec![vec![Some("value".into())]; 1250].into();
            assert!(results.pagination.select(1, results.rows.len()));
            results.selection = Some(super::Selection::cell(1000, 0));
            results.query_event(&Event::Cancelled, false, 1);

            results.set_ui_scale(1.5, cx);
            assert_eq!(results.pagination.range(results.rows.len()), 1000..1250);
            assert_eq!(results.selection, Some(super::Selection::cell(1000, 0)));
            assert_eq!(
                results.empty_message.as_deref(),
                Some("Query cancelled before any rows arrived")
            );
            assert_eq!(results.px(48.), px(72.));

            results.copy_format = crate::model::CopyFormat::PlainText;
            results.clear();
            assert_eq!(results.ui_scale, 1.5);
            assert_eq!(results.copy_format, crate::model::CopyFormat::PlainText);
            assert_eq!(results.pagination.page(), 0);
            assert!(results.rows.is_empty());
            assert!(results.empty_message.is_none());
            assert!(results.selection.is_none());
        });
    }

    #[test]
    fn a_statement_without_a_result_set_shows_its_row_count() {
        let ready = Event::Ready {
            more: false,
            limited: false,
        };
        let mut results = Results::default();
        assert!(!results.query_event(&Event::RowCount(50_000), false, 1));
        assert!(results.query_event(&ready, false, 1));
        assert_eq!(
            results.empty_message.as_deref(),
            Some("50,000 rows affected")
        );

        results.clear();
        results.query_event(&ready, false, 1);
        assert_eq!(
            results.empty_message.as_deref(),
            Some("Statement completed without a result set")
        );

        results.clear();
        results.query_event(&Event::RowCount(1), false, 2);
        results.query_event(&ready, false, 2);
        assert_eq!(
            results.empty_message.as_deref(),
            Some("2 statements completed without a result set")
        );
    }

    #[test]
    fn a_cell_shows_the_first_characters_of_a_long_value() {
        assert_eq!(cell_preview("short"), "short");
        let long = "日".repeat(CELL_PREVIEW_CHARS + 10);
        assert_eq!(cell_preview(&long).chars().count(), CELL_PREVIEW_CHARS);
        let exact = "é".repeat(CELL_PREVIEW_CHARS);
        assert_eq!(cell_preview(&exact), exact);
    }

    #[test]
    fn tab_separated_fields_are_quoted_only_when_needed() {
        assert_eq!(super::tsv_field("plain"), "plain");
        assert_eq!(super::tsv_field("a\tb"), "\"a\tb\"");
        assert_eq!(super::tsv_field("two\nlines"), "\"two\nlines\"");
        assert_eq!(super::tsv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
    }

    #[gpui_kit::test]
    fn selection_moves_and_extends_within_the_page(cx: &mut TestAppContext) {
        cx.update(crate::ui::init);
        cx.update(|cx| {
            let mut results = Results::default();
            results.schema(vec![column("a", "STRING"), column("b", "STRING")], cx);
            results.rows = (0..1250)
                .map(|i| vec![Some(format!("a{i}")), (i % 2 == 0).then(|| format!("b{i}"))])
                .collect();
            assert!(results.pagination.select(1, results.rows.len()));

            // Without a selection, a move selects the first cell of the page.
            assert_eq!(results.move_focus(1, 0, false), Some((1000, 0)));
            // Moves stop at the page and column edges.
            assert_eq!(results.move_focus(-5, -5, false), Some((1000, 0)));
            assert_eq!(results.move_focus(1000, 1000, false), Some((1249, 1)));
            assert_eq!(results.selection, Some(super::Selection::cell(1249, 1)));

            results.select_cell(1001, 0, false);
            results.move_focus(1, 1, true);
            let selection = results.selection.unwrap();
            assert_eq!(selection.anchor, (1001, 0));
            assert_eq!(selection.rows(), 1001..=1002);
            assert_eq!(selection.columns(), 0..=1);
            assert_eq!(
                results.plain_text(results.selection.unwrap()).unwrap(),
                "a1001\tNULL\na1002\tb1002"
            );

            // Whole columns and the page stay within the current page.
            results.select_columns(1, false);
            assert_eq!(results.selection.unwrap().rows(), 1000..=1249);
            results.select_columns(0, true);
            assert_eq!(results.selection.unwrap().columns(), 0..=1);
            results.select_rows(1005, false);
            results.select_rows(1003, true);
            let selection = results.selection.unwrap();
            assert_eq!(selection.rows(), 1003..=1005);
            assert_eq!(selection.columns(), 0..=1);
            results.select_page();
            assert_eq!(
                results
                    .plain_text(results.selection.unwrap())
                    .unwrap()
                    .lines()
                    .count(),
                250
            );

            // One cell copies its raw value, and a null copies NULL.
            results.select_cell(1001, 1, false);
            assert_eq!(
                results.plain_text(results.selection.unwrap()).unwrap(),
                "NULL"
            );

            // Plain text has the clipboard limit.
            results.rows = vec![vec![
                Some("x".repeat(crate::export::CLIPBOARD_BYTES + 1)),
                None,
            ]]
            .into();
            assert!(results.plain_text(super::Selection::cell(0, 0)).is_err());
        });
    }

    #[gpui_kit::test]
    fn the_transposed_layout_maps_cells_and_copies_lines_of_columns(cx: &mut TestAppContext) {
        cx.update(crate::ui::init);
        cx.update(|cx| {
            let mut results = Results {
                transposed: true,
                ..Results::default()
            };
            results.schema(vec![column("a", "STRING"), column("b", "BIGINT")], cx);
            // Without rows, the layout has only the row numbers and the
            // column names.
            assert_eq!(results.headers.len(), 2);
            results.rows = (0..1250)
                .map(|i| vec![Some(format!("a{i}")), Some(i.to_string())])
                .collect();
            assert!(results.layout_stale());
            assert!(results.pagination.select(1, results.rows.len()));
            results.layout(cx);
            assert!(!results.layout_stale());
            // A table column for each row of the page, named by its number.
            assert_eq!(results.headers.len(), 252);
            assert_eq!(results.headers[0].name.to_string(), "#");
            assert_eq!(results.headers[2].name.to_string(), "1001");

            // Table row 1 shows result column b; table column 3 shows row 1001.
            assert_eq!(results.data_cell(1, 3), Some((1001, 1)));
            assert_eq!(results.table_cell((1001, 1)), (1, 3));
            assert_eq!(results.data_cell(1, 0), None);
            assert_eq!(results.data_cell(1, 1), None);
            // All values start at the left, also the numbers of column b.
            assert!(!results.aligns_end(Some((1001, 1))));

            // Plain text writes a line for each result column.
            let selection = super::Selection {
                anchor: (1000, 0),
                focus: (1001, 1),
            };
            assert_eq!(
                results.plain_text(selection).unwrap(),
                "a1000\ta1001\n1000\t1001"
            );
            results.selection = Some(selection);
            assert!(results.line_selected(1));

            // The standard layout aligns numbers on the right.
            results.transposed = false;
            assert!(results.aligns_end(Some((1001, 1))));
            assert!(!results.aligns_end(Some((1001, 0))));
            results.transposed = true;

            // A new query in the same result tab keeps the layout.
            results.clear();
            assert!(results.transposed);
        });
    }

    #[gpui_kit::test]
    fn fit_uses_the_first_batch_and_keeps_long_values_bounded(cx: &mut TestAppContext) {
        cx.update(crate::ui::init);
        cx.update(|cx| {
            let mut results = Results::default();
            results.schema(
                vec![
                    column("id", "INT"),
                    column("a", "TEXT"),
                    column("b", "TEXT"),
                ],
                cx,
            );
            let id = results.headers[1].width;
            results.rows.extend(vec![
                vec![Some("42".into()), None, Some("界".repeat(800))],
                vec![Some("43".into()), Some("Singapore Airlines".into()), None],
            ]);
            results.layout(cx);
            assert_eq!(results.headers[1].width, id);
            assert!(results.headers[2].width > id);
            assert_eq!(results.headers[3].width, px(super::MAX_VALUE_WIDTH));
            results
                .rows
                .extend(vec![vec![Some("9".repeat(100)), None, None]]);
            assert!(!results.layout_stale());
            results.set_ui_scale(1.2, cx);
            assert!(results.headers[1].width < id * 1.5);
            assert_eq!(results.headers[3].width, px(super::MAX_VALUE_WIDTH * 1.2));
            results.clear();
            results.schema(vec![column("id", "INT")], cx);
            results.rows.extend(vec![vec![None]; super::SAMPLE_SIZE]);
            results.rows.extend(vec![vec![Some("9".repeat(100))]]);
            results.layout(cx);
            assert!(results.headers[1].width < id * 1.5);
        });
    }

    #[gpui_kit::test]
    fn transposed_values_fit_independently_and_keep_manual_widths(cx: &mut TestAppContext) {
        cx.update(crate::ui::init);
        cx.update(|cx| {
            let mut results = Results {
                transposed: true,
                ..Results::default()
            };
            results.schema(vec![column("s", "TEXT")], cx);
            results.rows.extend(vec![
                vec![Some("X".into())],
                vec![Some("Singapore Airlines".into())],
            ]);
            results.layout(cx);
            assert!(results.headers[2].width < results.headers[3].width);
            assert_eq!(results.headers[2].min_width, px(super::MIN_COLUMN_WIDTH));
            results.headers[2].width = px(401.);
            results.rows.extend(vec![vec![Some("W".repeat(200))]]);
            results.append_transposed(&super::ColumnMeasure::new(1., cx), results.padding());
            assert_eq!(results.headers[2].width, px(401.));
            assert_eq!(results.headers[4].width, px(super::MAX_VALUE_WIDTH));
            assert!(!results.layout_stale());
        });
    }

    #[gpui_kit::test]
    fn columns_widen_to_show_the_full_header(cx: &mut TestAppContext) {
        cx.update(crate::ui::init);
        cx.update(|cx| {
            let mut results = Results::default();
            results.schema(
                vec![
                    column("id", "INT"),
                    column("paid_bookings", "BIGINT"),
                    column("a_much_longer_column_name", "BIGINT"),
                    column("booking_reference_", "STRING"),
                ],
                cx,
            );
            let widths: Vec<_> = results.headers.iter().map(|c| c.width).collect();
            assert!(widths[1] < widths[2]);
            assert!(widths[3] > widths[2]);
            assert!(widths[4] > widths[2]);

            let header = super::ColumnMeasure::new(1., cx);
            let text =
                header.text("a_much_longer_column_name", false) + header.text("BIGINT", true);
            assert!(widths[3] > text);

            results.set_ui_scale(2., cx);
            assert!(results.headers[3].width > widths[3] * 1.5);
        });
    }
}
