//! Pure data classification, auto-detection, aggregation, binning, and
//! downsampling for lightweight query result charts.

use crate::export::Rows;
use crate::model::Column;
use std::collections::{HashMap, HashSet};

/// Maximum plotted points in a line chart before uniform downsampling applies.
pub const MAX_LINE_POINTS: usize = 500;

/// Maximum categories shown in a bar chart.
pub const MAX_BAR_CATEGORIES: usize = 30;

/// Maximum plotted points in a scatter plot before deterministic stride
/// sampling applies.
pub const MAX_SCATTER_POINTS: usize = 4_000;

/// Maximum characters kept in a category or X-axis label before ellipsis.
const MAX_LABEL_CHARS: usize = 24;

/// Supported chart types for result visualization.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChartKind {
    Line,
    Bar,
    Scatter,
    Histogram,
}

impl ChartKind {
    pub const ALL: [Self; 4] = [Self::Line, Self::Bar, Self::Scatter, Self::Histogram];

    pub fn label(self) -> &'static str {
        match self {
            Self::Line => "Line",
            Self::Bar => "Bar",
            Self::Scatter => "Scatter",
            Self::Histogram => "Histogram",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Line => "line",
            Self::Bar => "bar",
            Self::Scatter => "scatter",
            Self::Histogram => "histogram",
        }
    }
}

/// How multiple rows sharing an X key are combined in Bar and Line charts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Aggregation {
    Sum,
    Average,
    Count,
    Min,
    Max,
}

impl Aggregation {
    pub const ALL: [Self; 5] = [Self::Sum, Self::Average, Self::Count, Self::Min, Self::Max];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sum => "Sum",
            Self::Average => "Average",
            Self::Count => "Count",
            Self::Min => "Min",
            Self::Max => "Max",
        }
    }
}

/// Histogram bin count mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinCount {
    Auto,
    Fixed(usize),
}

impl BinCount {
    pub const CHOICES: [Self; 4] = [
        Self::Auto,
        Self::Fixed(10),
        Self::Fixed(20),
        Self::Fixed(30),
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Fixed(10) => "10 bins",
            Self::Fixed(20) => "20 bins",
            Self::Fixed(30) => "30 bins",
            Self::Fixed(_) => "Custom",
        }
    }
}

/// Coarse column role derived from SQL metadata and sample values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColumnRole {
    Numeric,
    Temporal,
    Categorical,
}

/// Active chart configuration for one result tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartConfig {
    pub kind: ChartKind,
    /// Primary axis column (X for Line/Bar/Scatter, Value for Histogram).
    pub x_column: Option<usize>,
    /// Value axis column (Y for Line/Bar/Scatter; `None` in Bar means Row count).
    pub y_column: Option<usize>,
    pub aggregation: Aggregation,
    pub bins: BinCount,
}

impl ChartConfig {
    /// Pick a sensible default chart and axes directly from the result schema
    /// and loaded rows so one click shows a useful chart immediately.
    pub fn auto_detect(columns: &[Column], rows: &Rows) -> Self {
        let roles = classify_columns(columns, rows);
        let first_temporal = roles.iter().position(|&r| r == ColumnRole::Temporal);
        let first_categorical = roles.iter().position(|&r| r == ColumnRole::Categorical);
        let numerics: Vec<usize> = roles
            .iter()
            .enumerate()
            .filter_map(|(ix, &r)| (r == ColumnRole::Numeric).then_some(ix))
            .collect();

        if let (Some(x), Some(&y)) = (first_temporal, numerics.first()) {
            return Self {
                kind: ChartKind::Line,
                x_column: Some(x),
                y_column: Some(y),
                aggregation: Aggregation::Sum,
                bins: BinCount::Auto,
            };
        }
        if let (Some(x), Some(&y)) = (first_categorical, numerics.first()) {
            return Self {
                kind: ChartKind::Bar,
                x_column: Some(x),
                y_column: Some(y),
                aggregation: Aggregation::Sum,
                bins: BinCount::Auto,
            };
        }
        if numerics.len() >= 2 {
            return Self {
                kind: ChartKind::Scatter,
                x_column: Some(numerics[0]),
                y_column: Some(numerics[1]),
                aggregation: Aggregation::Sum,
                bins: BinCount::Auto,
            };
        }
        if let Some(&only_num) = numerics.first() {
            return Self {
                kind: ChartKind::Histogram,
                x_column: Some(only_num),
                y_column: None,
                aggregation: Aggregation::Count,
                bins: BinCount::Auto,
            };
        }
        if let Some(x) = first_categorical.or(first_temporal) {
            return Self {
                kind: ChartKind::Bar,
                x_column: Some(x),
                y_column: None,
                aggregation: Aggregation::Count,
                bins: BinCount::Auto,
            };
        }
        Self {
            kind: ChartKind::Bar,
            x_column: None,
            y_column: None,
            aggregation: Aggregation::Count,
            bins: BinCount::Auto,
        }
    }

    /// Adjust `x_column` and `y_column` when the user switches chart type so
    /// valid columns for the new chart kind are picked automatically.
    pub fn switch_kind(&mut self, kind: ChartKind, columns: &[Column], rows: &Rows) {
        self.kind = kind;
        let roles = classify_columns(columns, rows);
        let numerics: Vec<usize> = roles
            .iter()
            .enumerate()
            .filter_map(|(ix, &r)| (r == ColumnRole::Numeric).then_some(ix))
            .collect();
        let is_numeric =
            |col: Option<usize>| col.is_some_and(|c| roles.get(c) == Some(&ColumnRole::Numeric));

        match kind {
            ChartKind::Line => {
                let had_no_y = self.y_column.is_none();
                if self.x_column.is_none_or(|c| c >= columns.len()) {
                    self.x_column = roles
                        .iter()
                        .position(|&r| r == ColumnRole::Temporal)
                        .or_else(|| (!columns.is_empty()).then_some(0));
                }
                if !is_numeric(self.y_column) {
                    self.y_column = numerics
                        .iter()
                        .copied()
                        .find(|&c| Some(c) != self.x_column)
                        .or_else(|| numerics.first().copied());
                }
                // Switching from Bar (Row count) or Histogram where Y was None
                // resets the implicit Count aggregation back to Sum.
                if had_no_y && self.y_column.is_some() && self.aggregation == Aggregation::Count {
                    self.aggregation = Aggregation::Sum;
                }
            }
            ChartKind::Bar => {
                if self.x_column.is_none_or(|c| c >= columns.len()) {
                    self.x_column = roles
                        .iter()
                        .position(|&r| r == ColumnRole::Categorical)
                        .or_else(|| (!columns.is_empty()).then_some(0));
                }
                if self.y_column.is_some() && !is_numeric(self.y_column) {
                    self.y_column = numerics
                        .iter()
                        .copied()
                        .find(|&c| Some(c) != self.x_column)
                        .or_else(|| numerics.first().copied());
                }
                if self.y_column.is_none() {
                    self.aggregation = Aggregation::Count;
                }
            }
            ChartKind::Scatter => {
                if !is_numeric(self.x_column) {
                    self.x_column = numerics.first().copied();
                }
                if !is_numeric(self.y_column) || self.y_column == self.x_column {
                    self.y_column = numerics
                        .iter()
                        .copied()
                        .find(|&c| Some(c) != self.x_column)
                        .or_else(|| numerics.first().copied());
                }
            }
            ChartKind::Histogram => {
                if !is_numeric(self.x_column) {
                    self.x_column = self
                        .y_column
                        .filter(|&c| roles.get(c) == Some(&ColumnRole::Numeric))
                        .or_else(|| numerics.first().copied());
                }
            }
        }
    }
}

/// Prepared chart payload ready for rendering.
#[derive(Clone, Debug)]
pub enum ChartDataset {
    Line(LineSeries),
    Bar(BarSeries),
    Scatter(ScatterSeries),
    Histogram(HistogramSeries),
    Empty(EmptyReason),
}

/// What a chart summary tag counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SummaryKind {
    /// Rows of the result that the chart reads.
    Rows,
    /// Line points left after downsampling, of all points.
    Sampled,
    /// Bars shown, of all categories.
    Categories,
    /// Scatter points drawn, of all valid points.
    Points,
    /// Values that a histogram counts.
    Values,
    /// Histogram bins.
    Bins,
    /// Rows with NULL or non-numeric values in a charted column.
    Skipped,
}

/// One count of the chart scope, shown as a tag on the chart controls bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryTag {
    pub kind: SummaryKind,
    /// The tag text, for example "7 rows".
    pub label: String,
    /// The count without its noun, for example "7", for a label-value list.
    pub value: String,
}

impl SummaryTag {
    fn new(kind: SummaryKind, label: String, value: String) -> Self {
        Self { kind, label, value }
    }

    fn count(kind: SummaryKind, count: usize, one: &str, many: &str) -> Self {
        let value = crate::logs::group_digits(count);
        let noun = if count == 1 { one } else { many };
        Self::new(kind, format!("{value} {noun}"), value)
    }

    fn part(kind: SummaryKind, label: String, shown: usize, total: usize) -> Self {
        let value = format!(
            "{} of {}",
            crate::logs::group_digits(shown),
            crate::logs::group_digits(total)
        );
        Self::new(kind, label, value)
    }

    fn skipped(null_rows: usize) -> Option<Self> {
        (null_rows > 0).then(|| {
            let value = crate::logs::group_digits(null_rows);
            Self::new(SummaryKind::Skipped, format!("{value} skipped"), value)
        })
    }
}

impl ChartDataset {
    /// The scope of the chart, one tag for each count.
    pub fn summary(&self) -> Vec<SummaryTag> {
        let (mut tags, null_rows) = match self {
            Self::Line(s) => {
                let mut tags = vec![SummaryTag::count(
                    SummaryKind::Rows,
                    s.total_rows,
                    "row",
                    "rows",
                )];
                if let Some(original) = s.downsampled_from {
                    tags.push(SummaryTag::part(
                        SummaryKind::Sampled,
                        format!(
                            "Sampled {} of {}",
                            crate::logs::group_digits(s.points.len()),
                            crate::logs::group_digits(original)
                        ),
                        s.points.len(),
                        original,
                    ));
                }
                (tags, s.null_rows)
            }
            Self::Bar(s) => {
                let tag = if s.truncated_categories {
                    SummaryTag::part(
                        SummaryKind::Categories,
                        format!(
                            "Top {} of {} categories",
                            s.bars.len(),
                            crate::logs::group_digits(s.total_categories)
                        ),
                        s.bars.len(),
                        s.total_categories,
                    )
                } else {
                    SummaryTag::count(SummaryKind::Rows, s.total_rows, "row", "rows")
                };
                (vec![tag], s.null_rows)
            }
            Self::Scatter(s) => {
                let tag = if s.sampled {
                    SummaryTag::part(
                        SummaryKind::Points,
                        format!(
                            "Sampled {} of {} points",
                            crate::logs::group_digits(s.points.len()),
                            crate::logs::group_digits(s.valid_points)
                        ),
                        s.points.len(),
                        s.valid_points,
                    )
                } else {
                    SummaryTag::count(SummaryKind::Points, s.points.len(), "point", "points")
                };
                (vec![tag], s.null_rows)
            }
            Self::Histogram(s) => (
                vec![
                    SummaryTag::count(SummaryKind::Values, s.valid_rows, "value", "values"),
                    SummaryTag::count(SummaryKind::Bins, s.bin_count, "bin", "bins"),
                ],
                s.null_rows,
            ),
            Self::Empty(_) => return Vec::new(),
        };
        tags.extend(SummaryTag::skipped(null_rows));
        tags
    }
}

/// Reason a chart cannot be rendered for the current result/configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmptyReason {
    NoRows,
    NoNumericColumns(ChartKind),
    NeedTwoNumericColumns,
    NoPlottableValues,
}

impl EmptyReason {
    pub fn title(&self) -> &'static str {
        match self {
            Self::NoRows => "No rows to chart",
            Self::NoNumericColumns(ChartKind::Line) => "Line chart needs a numeric Y column",
            Self::NoNumericColumns(ChartKind::Histogram) => "Histogram needs a numeric column",
            Self::NoNumericColumns(_) => "No numeric columns",
            Self::NeedTwoNumericColumns => "Scatter plot needs two numeric columns",
            Self::NoPlottableValues => "No plottable values",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            Self::NoRows => "Run a query that returns rows to view a chart.",
            Self::NoNumericColumns(ChartKind::Line) => {
                "Switch to a Bar chart to count categories, or select a numeric column."
            }
            Self::NoNumericColumns(ChartKind::Histogram) => {
                "Switch to a Bar chart or run a query with a numeric column."
            }
            Self::NoNumericColumns(_) => "Run a query with numeric columns to plot values.",
            Self::NeedTwoNumericColumns => {
                "Choose another chart type or run a query with two numeric columns."
            }
            Self::NoPlottableValues => "All rows in the selected column are NULL or non-numeric.",
        }
    }
}

#[derive(Clone, Debug)]
pub struct LinePoint {
    pub label: String,
    pub value: f64,
}

#[derive(Clone, Debug)]
pub struct LineSeries {
    pub points: Vec<LinePoint>,
    pub y_label: String,
    pub y_min: f64,
    pub y_max: f64,
    pub total_rows: usize,
    pub null_rows: usize,
    pub downsampled_from: Option<usize>,
    pub aggregated: bool,
}

#[derive(Clone, Debug)]
pub struct BarDatum {
    pub label: String,
    pub value: f64,
}

#[derive(Clone, Debug)]
pub struct BarSeries {
    pub bars: Vec<BarDatum>,
    pub value_label: String,
    pub total_rows: usize,
    pub total_categories: usize,
    pub null_rows: usize,
    pub truncated_categories: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ScatterPoint {
    pub x: f64,
    pub y: f64,
    pub row_index: usize,
}

#[derive(Clone, Debug)]
pub struct ScatterSeries {
    pub points: Vec<ScatterPoint>,
    pub x_label: String,
    pub y_label: String,
    pub x_min: f64,
    pub x_max: f64,
    pub y_min: f64,
    pub y_max: f64,
    pub total_rows: usize,
    pub valid_points: usize,
    pub null_rows: usize,
    pub sampled: bool,
}

#[derive(Clone, Debug)]
pub struct HistogramBin {
    pub label: String,
    pub count: usize,
}

#[derive(Clone, Debug)]
pub struct HistogramSeries {
    pub bins: Vec<HistogramBin>,
    pub column_label: String,
    pub total_rows: usize,
    pub valid_rows: usize,
    pub null_rows: usize,
    pub bin_count: usize,
}

/// Classify each column in `columns` using SQL type names and a lightweight
/// sample of up to 10 non-null values for temporal strings.
pub fn classify_columns(columns: &[Column], rows: &Rows) -> Vec<ColumnRole> {
    columns
        .iter()
        .enumerate()
        .map(|(col_ix, col)| classify_column(col, col_ix, rows))
        .collect()
}

/// The role that a server type declares, or `None` for text and other types.
pub(crate) fn declared_role(data_type: &str) -> Option<ColumnRole> {
    let lower = data_type.trim().to_ascii_lowercase();
    let base = lower
        .split(['(', '<', '['])
        .next()
        .unwrap_or_default()
        .trim();
    if matches!(
        base,
        "tinyint"
            | "smallint"
            | "int"
            | "integer"
            | "bigint"
            | "int2"
            | "int4"
            | "int8"
            | "float"
            | "real"
            | "double"
            | "double precision"
            | "float4"
            | "float8"
            | "decimal"
            | "numeric"
            | "number"
            | "hugeint"
            | "utinyint"
            | "usmallint"
            | "uinteger"
            | "ubigint"
    ) {
        return Some(ColumnRole::Numeric);
    }
    if matches!(
        base,
        "date"
            | "timestamp"
            | "timestamptz"
            | "timestamp with time zone"
            | "timestamp without time zone"
            | "timestamp_ntz"
            | "timestamp_ltz"
            | "datetime"
            | "time"
            | "time with time zone"
            | "time without time zone"
    ) {
        return Some(ColumnRole::Temporal);
    }
    None
}

fn classify_column(column: &Column, col_ix: usize, rows: &Rows) -> ColumnRole {
    if let Some(role) = declared_role(&column.data_type) {
        return role;
    }
    // Check up to 10 non-null sample values for ISO dates/timestamps in
    // string columns (common when queries format dates with `DATE_FORMAT`).
    let mut sampled = 0usize;
    let mut all_temporal = true;
    for row_ix in 0..rows.len().min(64) {
        let Some(cell) = rows
            .get(row_ix)
            .and_then(|r| r.get(col_ix))
            .and_then(|c| c.as_deref())
        else {
            continue;
        };
        sampled += 1;
        if !looks_like_iso_temporal(cell.trim()) {
            all_temporal = false;
            break;
        }
        if sampled >= 10 {
            break;
        }
    }
    if sampled > 0 && all_temporal {
        return ColumnRole::Temporal;
    }

    ColumnRole::Categorical
}

fn looks_like_iso_temporal(s: &str) -> bool {
    let bytes = s.as_bytes();
    // YYYY-MM-DD (minimum 10 bytes)
    if bytes.len() < 10 {
        return false;
    }
    bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
        && (bytes.len() == 10 || matches!(bytes[10], b'T' | b' '))
}

/// Parse a cell string into a finite `f64`, rejecting `NaN` and infinities.
pub fn parse_finite_f64(raw: &str) -> Option<f64> {
    let value: f64 = raw.trim().parse().ok()?;
    value.is_finite().then_some(value)
}

/// Build a render-ready [`ChartDataset`] from `columns`, `rows`, and `config`.
pub fn build_dataset(columns: &[Column], rows: &Rows, config: &ChartConfig) -> ChartDataset {
    if rows.is_empty() || columns.is_empty() {
        return ChartDataset::Empty(EmptyReason::NoRows);
    }
    let roles = classify_columns(columns, rows);
    match config.kind {
        ChartKind::Line => build_line(columns, &roles, rows, config),
        ChartKind::Bar => build_bar(columns, rows, config),
        ChartKind::Scatter => build_scatter(columns, &roles, rows, config),
        ChartKind::Histogram => build_histogram(columns, &roles, rows, config),
    }
}

#[derive(Clone, Debug)]
struct Accumulator {
    sum: f64,
    mean: f64,
    count: usize,
    min: f64,
    max: f64,
}

impl Accumulator {
    fn new(v: f64) -> Self {
        Self {
            sum: v,
            mean: v,
            count: 1,
            min: v,
            max: v,
        }
    }

    fn push(&mut self, v: f64) {
        self.sum += v;
        self.count += 1;
        let n = self.count as f64;
        let delta = v - self.mean;
        if delta.is_finite() {
            self.mean += delta / n;
        } else {
            self.mean = self.mean * ((n - 1.0) / n) + v / n;
        }
        if v < self.min {
            self.min = v;
        }
        if v > self.max {
            self.max = v;
        }
    }

    fn finish(&self, agg: Aggregation) -> f64 {
        match agg {
            Aggregation::Sum => self.sum,
            Aggregation::Average => self.mean,
            Aggregation::Count => self.count as f64,
            Aggregation::Min => self.min,
            Aggregation::Max => self.max,
        }
    }
}

fn build_line(
    columns: &[Column],
    roles: &[ColumnRole],
    rows: &Rows,
    config: &ChartConfig,
) -> ChartDataset {
    let Some(x_col) = config.x_column.filter(|&c| c < columns.len()) else {
        return ChartDataset::Empty(EmptyReason::NoPlottableValues);
    };
    let Some(y_col) = config
        .y_column
        .filter(|&c| c < columns.len() && roles[c] == ColumnRole::Numeric)
    else {
        return ChartDataset::Empty(EmptyReason::NoNumericColumns(ChartKind::Line));
    };

    let x_role = roles[x_col];
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Accumulator> = HashMap::new();
    let mut null_rows = 0usize;
    let mut had_duplicates = false;

    for row_ix in 0..rows.len() {
        let Some(row) = rows.get(row_ix) else {
            continue;
        };
        let x_val = row.get(x_col).and_then(|c| c.as_deref());
        let y_val = row
            .get(y_col)
            .and_then(|c| c.as_deref())
            .and_then(parse_finite_f64);
        let (Some(x_raw), Some(y_num)) = (x_val, y_val) else {
            null_rows += 1;
            continue;
        };
        let key = if x_role == ColumnRole::Categorical {
            x_raw.to_owned()
        } else {
            x_raw.trim().to_owned()
        };
        match groups.get_mut(&key) {
            Some(acc) => {
                had_duplicates = true;
                acc.push(y_num);
            }
            None => {
                order.push(key.clone());
                groups.insert(key, Accumulator::new(y_num));
            }
        }
    }

    if order.is_empty() {
        return ChartDataset::Empty(EmptyReason::NoPlottableValues);
    }

    // Sort chronologically for temporal columns or numerically for numeric X.
    match x_role {
        ColumnRole::Temporal => {
            let mut keyed: Vec<(Option<i128>, String)> = order
                .into_iter()
                .map(|s| (parse_temporal_sort_key(&s), s))
                .collect();
            keyed.sort_by(|(ka, sa), (kb, sb)| match (ka, kb) {
                (Some(a), Some(b)) => a.cmp(b).then_with(|| sa.cmp(sb)),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => sa.cmp(sb),
            });
            order = keyed.into_iter().map(|(_, s)| s).collect();
        }
        ColumnRole::Numeric => {
            let mut keyed: Vec<(Option<f64>, String)> = order
                .into_iter()
                .map(|s| (parse_finite_f64(&s), s))
                .collect();
            keyed.sort_by(|(ka, sa), (kb, sb)| match (ka, kb) {
                (Some(a), Some(b)) => a.total_cmp(b).then_with(|| sa.cmp(sb)),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => sa.cmp(sb),
            });
            order = keyed.into_iter().map(|(_, s)| s).collect();
        }
        ColumnRole::Categorical => {}
    }

    let mut points: Vec<LinePoint> = Vec::with_capacity(order.len());
    for key in order {
        let Some(acc) = groups.get(&key) else {
            continue;
        };
        let value = acc.finish(config.aggregation);
        if !value.is_finite() {
            null_rows += acc.count;
            continue;
        }
        points.push(LinePoint {
            label: shorten_label(&key),
            value,
        });
    }

    if points.is_empty() {
        return ChartDataset::Empty(EmptyReason::NoPlottableValues);
    }

    let downsampled_from = if points.len() > MAX_LINE_POINTS {
        let original = points.len();
        points = downsample_preserving_endpoints(points, MAX_LINE_POINTS);
        Some(original)
    } else {
        None
    };

    // ScalePoint::tick matches by label string, so disambiguate shortened
    // labels (e.g. microsecond timestamps sharing a 24-character prefix).
    disambiguate_labels(points.iter_mut().map(|p| &mut p.label));

    // GPUI Kit's LineChart chains 0.0 into its Y ScaleLinear domain (and adds
    // 1.0 when every value is 0), so mirror that exact range for our left
    // Y-axis labels.
    let (mut y_min, mut y_max) = (0.0_f64, 0.0_f64);
    for p in &points {
        y_min = y_min.min(p.value);
        y_max = y_max.max(p.value);
    }
    if y_max == y_min {
        y_max = y_min + 1.0;
    }

    let show_agg_label = had_duplicates || config.aggregation == Aggregation::Count;
    let y_label = if show_agg_label {
        format!("{} ({})", columns[y_col].name, config.aggregation.label())
    } else {
        columns[y_col].name.clone()
    };

    ChartDataset::Line(LineSeries {
        points,
        y_label,
        y_min,
        y_max,
        total_rows: rows.len(),
        null_rows,
        downsampled_from,
        aggregated: had_duplicates,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum CategoryKey {
    Null,
    Empty,
    Value(String),
}

impl CategoryKey {
    fn display_label(&self, has_sql_null: bool, has_empty: bool, has_whitespace: bool) -> String {
        match self {
            Self::Null => "NULL".to_owned(),
            Self::Empty => "(empty)".to_owned(),
            Self::Value(s) if s.trim().is_empty() => "(whitespace)".to_owned(),
            Self::Value(s)
                if (has_sql_null && s == "NULL")
                    || (has_empty && s == "(empty)")
                    || (has_whitespace && s == "(whitespace)") =>
            {
                format!("\"{s}\"")
            }
            Self::Value(s) => shorten_label(s),
        }
    }
}

fn build_bar(columns: &[Column], rows: &Rows, config: &ChartConfig) -> ChartDataset {
    let Some(x_col) = config.x_column.filter(|&c| c < columns.len()) else {
        return ChartDataset::Empty(EmptyReason::NoPlottableValues);
    };
    let y_col = config.y_column.filter(|&c| c < columns.len());
    let mut order: Vec<CategoryKey> = Vec::new();
    let mut groups: HashMap<CategoryKey, Accumulator> = HashMap::new();
    let mut null_rows = 0usize;

    for row_ix in 0..rows.len() {
        let Some(row) = rows.get(row_ix) else {
            continue;
        };
        let key = match row.get(x_col).and_then(|c| c.as_deref()) {
            None => CategoryKey::Null,
            Some("") => CategoryKey::Empty,
            Some(s) => CategoryKey::Value(s.to_owned()),
        };
        let val = match y_col {
            Some(col) if config.aggregation != Aggregation::Count => {
                match row
                    .get(col)
                    .and_then(|c| c.as_deref())
                    .and_then(parse_finite_f64)
                {
                    Some(v) => v,
                    None => {
                        null_rows += 1;
                        continue;
                    }
                }
            }
            Some(col) => {
                // Count non-null values in Y column.
                if row.get(col).and_then(|c| c.as_deref()).is_none() {
                    null_rows += 1;
                    continue;
                }
                1.0
            }
            None => 1.0,
        };
        match groups.get_mut(&key) {
            Some(acc) => acc.push(val),
            None => {
                order.push(key.clone());
                groups.insert(key, Accumulator::new(val));
            }
        }
    }

    if order.is_empty() {
        return ChartDataset::Empty(EmptyReason::NoPlottableValues);
    }

    let total_categories = order.len();
    let agg = if y_col.is_none() {
        Aggregation::Count
    } else {
        config.aggregation
    };

    let has_sql_null = groups.contains_key(&CategoryKey::Null);
    let has_empty = groups.contains_key(&CategoryKey::Empty);
    let has_whitespace = groups
        .keys()
        .any(|k| matches!(k, CategoryKey::Value(s) if s.trim().is_empty()));

    let mut bars: Vec<BarDatum> = Vec::with_capacity(order.len());
    for key in order {
        let Some(acc) = groups.get(&key) else {
            continue;
        };
        let value = acc.finish(agg);
        if !value.is_finite() {
            null_rows += acc.count;
            continue;
        }
        bars.push(BarDatum {
            label: key.display_label(has_sql_null, has_empty, has_whitespace),
            value,
        });
    }

    if bars.is_empty() {
        return ChartDataset::Empty(EmptyReason::NoPlottableValues);
    }

    let truncated_categories = bars.len() > MAX_BAR_CATEGORIES;
    if truncated_categories {
        bars.sort_by(|a, b| b.value.abs().total_cmp(&a.value.abs()));
        bars.truncate(MAX_BAR_CATEGORIES);
    }

    // Deduplicate shortened labels so ScaleBand keys remain unique.
    disambiguate_labels(bars.iter_mut().map(|b| &mut b.label));

    let value_label = match y_col {
        Some(col) => format!("{} ({})", columns[col].name, agg.label()),
        None => "Row count".to_owned(),
    };

    ChartDataset::Bar(BarSeries {
        bars,
        value_label,
        total_rows: rows.len(),
        total_categories,
        null_rows,
        truncated_categories,
    })
}

fn build_scatter(
    columns: &[Column],
    roles: &[ColumnRole],
    rows: &Rows,
    config: &ChartConfig,
) -> ChartDataset {
    let numeric_count = roles.iter().filter(|&&r| r == ColumnRole::Numeric).count();
    if numeric_count < 2 {
        return ChartDataset::Empty(EmptyReason::NeedTwoNumericColumns);
    }
    let Some(x_col) = config
        .x_column
        .filter(|&c| c < columns.len() && roles[c] == ColumnRole::Numeric)
    else {
        return ChartDataset::Empty(EmptyReason::NeedTwoNumericColumns);
    };
    let Some(y_col) = config
        .y_column
        .filter(|&c| c < columns.len() && roles[c] == ColumnRole::Numeric)
    else {
        return ChartDataset::Empty(EmptyReason::NeedTwoNumericColumns);
    };

    let mut all_points: Vec<ScatterPoint> = Vec::new();
    let mut null_rows = 0usize;

    for row_ix in 0..rows.len() {
        let Some(row) = rows.get(row_ix) else {
            continue;
        };
        let x = row
            .get(x_col)
            .and_then(|c| c.as_deref())
            .and_then(parse_finite_f64);
        let y = row
            .get(y_col)
            .and_then(|c| c.as_deref())
            .and_then(parse_finite_f64);
        match (x, y) {
            (Some(x), Some(y)) => all_points.push(ScatterPoint {
                x,
                y,
                row_index: row_ix,
            }),
            _ => null_rows += 1,
        }
    }

    if all_points.is_empty() {
        return ChartDataset::Empty(EmptyReason::NoPlottableValues);
    }

    let valid_points = all_points.len();
    let sampled = valid_points > MAX_SCATTER_POINTS;
    let points = if sampled {
        downsample_preserving_endpoints(all_points, MAX_SCATTER_POINTS)
    } else {
        all_points
    };

    let (mut x_min, mut x_max) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut y_min, mut y_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in &points {
        x_min = x_min.min(p.x);
        x_max = x_max.max(p.x);
        y_min = y_min.min(p.y);
        y_max = y_max.max(p.y);
    }
    let (x_min, x_max) = pad_domain(x_min, x_max);
    let (y_min, y_max) = pad_domain(y_min, y_max);

    ChartDataset::Scatter(ScatterSeries {
        points,
        x_label: columns[x_col].name.clone(),
        y_label: columns[y_col].name.clone(),
        x_min,
        x_max,
        y_min,
        y_max,
        total_rows: rows.len(),
        valid_points,
        null_rows,
        sampled,
    })
}

fn build_histogram(
    columns: &[Column],
    roles: &[ColumnRole],
    rows: &Rows,
    config: &ChartConfig,
) -> ChartDataset {
    let Some(col) = config
        .x_column
        .filter(|&c| c < columns.len() && roles[c] == ColumnRole::Numeric)
    else {
        return ChartDataset::Empty(EmptyReason::NoNumericColumns(ChartKind::Histogram));
    };

    let mut values: Vec<f64> = Vec::new();
    let mut null_rows = 0usize;
    let (mut min, mut max) = (f64::INFINITY, f64::NEG_INFINITY);

    for row_ix in 0..rows.len() {
        let Some(row) = rows.get(row_ix) else {
            continue;
        };
        match row
            .get(col)
            .and_then(|c| c.as_deref())
            .and_then(parse_finite_f64)
        {
            Some(v) => {
                min = min.min(v);
                max = max.max(v);
                values.push(v);
            }
            None => null_rows += 1,
        }
    }

    if values.is_empty() {
        return ChartDataset::Empty(EmptyReason::NoPlottableValues);
    }

    let valid_rows = values.len();
    let bins = if min == max {
        vec![HistogramBin {
            label: format_compact_number(min),
            count: valid_rows,
        }]
    } else {
        let bin_count = match config.bins {
            BinCount::Auto => ((valid_rows as f64).log2().ceil() as usize + 1).clamp(5, 24),
            BinCount::Fixed(n) => n.clamp(2, 60),
        };
        let n = bin_count as f64;
        // Compute `width = (max - min) / n` as `max / n - min / n` so extreme
        // spans such as `[-1e308, 1e308]` stay finite.
        let span = max - min;
        let width = if span.is_finite() {
            span / n
        } else {
            max / n - min / n
        };
        let bound = |i: usize| {
            if i == 0 {
                min
            } else if i == bin_count {
                max
            } else if span.is_finite() {
                min + width * i as f64
            } else {
                let t = i as f64 / n;
                min * (1.0 - t) + max * t
            }
        };
        let mut edges: Vec<f64> = Vec::with_capacity(bin_count + 1);
        for i in 0..=bin_count {
            let raw = bound(i).clamp(min, max);
            let monotonic = edges.last().map_or(raw, |&prev| raw.max(prev));
            edges.push(monotonic);
        }
        // Collapse consecutive identical representable f64 edges (e.g. adjacent
        // doubles or subnormals) so every bin spans a real non-empty interval.
        edges.dedup();
        let actual_bins = edges.len().saturating_sub(1);
        if actual_bins == 0 {
            vec![HistogramBin {
                label: format_compact_number(min),
                count: valid_rows,
            }]
        } else {
            let mut counts = vec![0usize; actual_bins];
            for v in &values {
                // Assign each value using the exact same bin edges that are
                // displayed: `[edges[i], edges[i + 1])`, with the last bin
                // closed `[edges[actual_bins - 1], edges[actual_bins]]`.
                let ix = edges[1..actual_bins].partition_point(|&edge| *v >= edge);
                counts[ix] += 1;
            }
            (0..actual_bins)
                .map(|i| {
                    let lo = edges[i];
                    let hi = edges[i + 1];
                    let step = {
                        let d = hi - lo;
                        if d.is_finite() && d > 0.0 { d } else { width }
                    };
                    let label = format!(
                        "{}–{}",
                        format_bin_bound(lo, step),
                        format_bin_bound(hi, step)
                    );
                    HistogramBin {
                        label,
                        count: counts[i],
                    }
                })
                .collect()
        }
    };

    let mut bins = bins;
    // ScaleBand requires unique keys even when compact labels round identically.
    disambiguate_labels(bins.iter_mut().map(|b| &mut b.label));

    let bin_count = bins.len();
    ChartDataset::Histogram(HistogramSeries {
        bins,
        column_label: columns[col].name.clone(),
        total_rows: rows.len(),
        valid_rows,
        null_rows,
        bin_count,
    })
}

fn pad_domain(min: f64, max: f64) -> (f64, f64) {
    if min == max {
        let delta = if min == 0.0 { 1.0 } else { min.abs() * 0.1 };
        let lo = min - delta;
        let hi = max + delta;
        if lo.is_finite() && hi.is_finite() {
            (lo, hi)
        } else {
            (min, max)
        }
    } else {
        let span = max - min;
        if span.is_finite() {
            let pad = span * 0.05;
            let lo = min - pad;
            let hi = max + pad;
            if lo.is_finite() && hi.is_finite() {
                return (lo, hi);
            }
        }
        (min, max)
    }
}

fn downsample_preserving_endpoints<T>(mut items: Vec<T>, max: usize) -> Vec<T> {
    if items.len() <= max || max < 2 {
        return items;
    }
    let last_ix = items.len() - 1;
    let mut keep = vec![false; items.len()];
    for i in 0..max {
        let ix = (i * last_ix) / (max - 1);
        keep[ix] = true;
    }
    let mut i = 0;
    items.retain(|_| {
        let retain = keep[i];
        i += 1;
        retain
    });
    items
}

fn shorten_label(label: &str) -> String {
    let mut chars = label.chars();
    let prefix: String = chars.by_ref().take(MAX_LABEL_CHARS).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

fn disambiguate_labels<'a>(labels: impl Iterator<Item = &'a mut String>) {
    let mut used: HashSet<String> = HashSet::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for label in labels {
        let base = label.clone();
        if used.insert(base.clone()) {
            counts.entry(base).or_insert(1);
            continue;
        }
        let mut n = counts.get(&base).copied().unwrap_or(1) + 1;
        let mut candidate = format!("{base} ({n})");
        while !used.insert(candidate.clone()) {
            n += 1;
            candidate = format!("{base} ({n})");
        }
        counts.insert(base, n);
        *label = candidate;
    }
}

/// Format a histogram bin endpoint with enough precision to distinguish
/// adjacent bins separated by `step` (e.g. `1000–1000.025`,
/// `1–1.0000001`, `1,000,000–1,005,000`, or `1e-18–1.2e-18`).
fn format_bin_bound(v: f64, step: f64) -> String {
    if !v.is_finite() {
        return v.to_string();
    }
    if v == 0.0 {
        return "0".to_owned();
    }
    if !step.is_finite() || step <= 0.0 {
        return format_exact_number(v);
    }
    let abs = v.abs();
    let scientific_for_step = || {
        let v_exp = abs.log10().floor();
        let step_exp = step.log10().floor();
        let sig_decimals = ((v_exp - step_exp).max(0.0) as usize + 1).clamp(2, 15);
        format_scientific(v, sig_decimals)
    };
    // Very large or very small scales use scientific notation sized from the
    // ratio of endpoint magnitude to bin width.
    if abs >= 1e12 || step >= 1e12 || (abs < 1e-4 && step < 1e-4) {
        return scientific_for_step();
    }
    if step >= 1.0 {
        if abs >= 10_000.0 {
            let (unit, suffix) = if abs >= 1_000_000_000.0 {
                (1_000_000_000.0, 'B')
            } else if abs >= 1_000_000.0 {
                (1_000_000.0, 'M')
            } else {
                (1_000.0, 'k')
            };
            // Use compact notation only when a 1-decimal suffix represents the
            // actual bin edge without rounding error relative to `step`.
            if step >= unit * 0.1 {
                let rounded = ((v / unit) * 10.0).round() * (unit * 0.1);
                if (v - rounded).abs() <= step * 1e-4 {
                    return trim_decimal(format!("{:.1}{suffix}", v / unit), suffix);
                }
            }
            return format_exact_number(v);
        }
        if v.fract().abs() < 1e-9 {
            return format!("{:.0}", v);
        }
        for decimals in 1..=4 {
            let scale = 10_f64.powi(decimals as i32);
            let rounded = (v * scale).round() / scale;
            if (v - rounded).abs() <= step * 1e-4 {
                return trim_trailing_zeros(format!("{v:.decimals$}"));
            }
        }
        return trim_trailing_zeros(format!("{v:.4}"));
    }
    // For fractional bin widths on ordinary-magnitude endpoints, start from the
    // decimals needed to resolve `step` and add digits when the edge itself
    // carries finer fractional precision (e.g. `0.04–0.14` with step `0.1`).
    let base_decimals = (-step.log10()).ceil().max(1.0) as usize;
    if base_decimals > 12 {
        return scientific_for_step();
    }
    let scaled = step * 10_f64.powi(base_decimals as i32);
    let extra = usize::from((scaled - scaled.round()).abs() > 1e-6);
    let min_decimals = (base_decimals + extra).clamp(1, 12);
    for decimals in min_decimals..=12 {
        let scale = 10_f64.powi(decimals as i32);
        let rounded = (v * scale).round() / scale;
        if (v - rounded).abs() <= step * 1e-4 {
            return trim_trailing_zeros(format!("{v:.decimals$}"));
        }
    }
    trim_trailing_zeros(format!("{v:.12}"))
}

/// Compact scientific notation (`1.25e-7`, `2e-18`), trimming trailing zeros
/// from the mantissa while keeping `0` as `"0"`.
fn format_scientific(v: f64, decimals: usize) -> String {
    if v == 0.0 {
        return "0".to_owned();
    }
    let raw = format!("{v:.decimals$e}");
    if let Some((mantissa, exp)) = raw.split_once('e') {
        format!("{}e{exp}", trim_trailing_zeros(mantissa.to_owned()))
    } else {
        raw
    }
}

/// Axis tick label sized from the tick interval `step` so narrow ranges at
/// larger magnitudes (e.g. `100.10–100.20`, GPS coordinates, or epoch seconds)
/// display distinct, informative tick labels instead of colliding.
pub fn format_axis_tick(v: f64, step: f64) -> String {
    if !v.is_finite() {
        return v.to_string();
    }
    if v == 0.0 {
        return "0".to_owned();
    }
    if !step.is_finite() || step <= 0.0 {
        return format_compact_number(v);
    }
    let abs = v.abs();
    let scientific_for_step = || {
        let v_exp = abs.log10().floor();
        let step_exp = step.log10().floor();
        let sig_decimals = ((v_exp - step_exp).max(0.0) as usize + 1).clamp(2, 15);
        format_scientific(v, sig_decimals)
    };
    if abs >= 1e15 || step >= 1e12 || (abs < 1e-3 && step < 1e-3) {
        return scientific_for_step();
    }
    if abs >= 10_000.0 && step >= 1.0 {
        let (unit, suffix) = if abs >= 1_000_000_000.0 {
            (1_000_000_000.0, 'B')
        } else if abs >= 1_000_000.0 {
            (1_000_000.0, 'M')
        } else {
            (1_000.0, 'k')
        };
        if step >= unit * 0.1 {
            return trim_decimal(format!("{:.1}{suffix}", v / unit), suffix);
        }
        return format_exact_number(v);
    }
    if step >= 10.0 {
        format!("{:.0}", v)
    } else if step >= 1.0 {
        trim_trailing_zeros(format!("{v:.1}"))
    } else {
        let base_decimals = (-step.log10()).ceil().max(1.0) as usize;
        if base_decimals > 11 {
            return scientific_for_step();
        }
        let decimals = (base_decimals + 1).clamp(1, 12);
        trim_trailing_zeros(format!("{v:.decimals$}"))
    }
}

/// Compact axis tick label (`1.2M`, `42.5k`, `128`, `0.04`, `2e-18`).
pub fn format_compact_number(v: f64) -> String {
    if !v.is_finite() {
        return v.to_string();
    }
    let abs = v.abs();
    if abs == 0.0 {
        return "0".to_owned();
    }
    if !(1e-3..1e15).contains(&abs) {
        return format_scientific(v, 2);
    }
    if abs >= 1_000_000_000.0 {
        trim_decimal(format!("{:.1}B", v / 1_000_000_000.0), 'B')
    } else if abs >= 1_000_000.0 {
        trim_decimal(format!("{:.1}M", v / 1_000_000.0), 'M')
    } else if abs >= 10_000.0 {
        trim_decimal(format!("{:.1}k", v / 1_000.0), 'k')
    } else if abs >= 100.0 || (v.fract().abs() < 1e-9 && abs < 10_000.0) {
        format!("{:.0}", v)
    } else if abs >= 1.0 {
        trim_trailing_zeros(format!("{:.2}", v))
    } else if abs >= 0.01 {
        trim_trailing_zeros(format!("{:.3}", v))
    } else {
        trim_trailing_zeros(format!("{:.4}", v))
    }
}

/// Readable number for tooltips and bin ranges.
pub fn format_exact_number(v: f64) -> String {
    if !v.is_finite() {
        return v.to_string();
    }
    if v == 0.0 {
        return "0".to_owned();
    }
    let abs = v.abs();
    if !(1e-4..1e15).contains(&abs) {
        return format_scientific(v, 4);
    }
    if v.fract().abs() < 1e-9 {
        let rounded = v.round() as i64;
        if rounded < 0 {
            format!(
                "-{}",
                crate::logs::group_digits(rounded.unsigned_abs() as usize)
            )
        } else {
            crate::logs::group_digits(rounded as usize)
        }
    } else {
        trim_trailing_zeros(format!("{:.4}", v))
    }
}

/// Parse a temporal cell string into a chronological nanosecond key (`i128`)
/// so Line charts sort instants accurately across DST overlaps, mixed time
/// zones, and BC dates while keeping the original server text as the label.
fn parse_temporal_sort_key(text: &str) -> Option<i128> {
    use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeZone as _};

    let mut s = text.trim();
    if s.is_empty() {
        return None;
    }
    if s.eq_ignore_ascii_case("-infinity") {
        return Some(i128::MIN);
    }
    if s.eq_ignore_ascii_case("infinity") || s.eq_ignore_ascii_case("+infinity") {
        return Some(i128::MAX);
    }
    let is_bc = if let Some(stripped) = s.strip_suffix(" BC") {
        s = stripped.trim_end();
        true
    } else if let Some(stripped) = s.strip_suffix(" bc") {
        s = stripped.trim_end();
        true
    } else {
        false
    };

    if let Some((day_str, rest)) = s.split_once([' ', 'T'])
        && let Some(date) = parse_iso_date(day_str, is_bc)
    {
        let zone_at = rest
            .char_indices()
            .find_map(|(ix, ch)| {
                (matches!(ch, '+' | '-' | 'Z' | 'z' | ' ') && ix >= 5).then_some(ix)
            })
            .unwrap_or(rest.len());
        let (clock, zone) = rest.split_at(zone_at);
        if let Ok(time) = NaiveTime::parse_from_str(clock, "%H:%M:%S%.f")
            .or_else(|_| NaiveTime::parse_from_str(clock, "%H:%M"))
        {
            let local = NaiveDateTime::new(date, time);
            let zone = zone.trim();
            let utc = if zone.is_empty()
                || zone.eq_ignore_ascii_case("Z")
                || zone.eq_ignore_ascii_case("UTC")
            {
                local.and_utc()
            } else if zone.starts_with(['+', '-']) {
                let off = parse_fixed_offset(zone)?;
                off.from_local_datetime(&local).single()?.to_utc()
            } else if let Ok(tz) = zone.parse::<chrono_tz::Tz>() {
                tz.from_local_datetime(&local).earliest()?.to_utc()
            } else {
                return None;
            };
            return Some(
                i128::from(utc.timestamp()) * 1_000_000_000
                    + i128::from(utc.timestamp_subsec_nanos()),
            );
        }
    }

    if let Some(date) = parse_iso_date(s, is_bc) {
        let utc = date.and_hms_opt(0, 0, 0)?.and_utc();
        return Some(i128::from(utc.timestamp()) * 1_000_000_000);
    }

    let zone_at = s
        .char_indices()
        .find_map(|(ix, ch)| (matches!(ch, '+' | '-' | 'Z' | 'z') && ix >= 5).then_some(ix))
        .unwrap_or(s.len());
    let (clock, zone) = s.split_at(zone_at);
    if let Ok(time) = NaiveTime::parse_from_str(clock.trim(), "%H:%M:%S%.f")
        .or_else(|_| NaiveTime::parse_from_str(clock.trim(), "%H:%M"))
    {
        let base = NaiveDate::from_ymd_opt(1970, 1, 1)?.and_time(time);
        let zone = zone.trim();
        let utc = if zone.is_empty() || zone.eq_ignore_ascii_case("Z") {
            base.and_utc()
        } else if zone.starts_with(['+', '-']) {
            let off = parse_fixed_offset(zone)?;
            off.from_local_datetime(&base).single()?.to_utc()
        } else {
            return None;
        };
        return Some(
            i128::from(utc.timestamp()) * 1_000_000_000 + i128::from(utc.timestamp_subsec_nanos()),
        );
    }

    None
}

fn parse_iso_date(s: &str, is_bc: bool) -> Option<chrono::NaiveDate> {
    let mut parts = s.split('-');
    let y_str = parts.next()?;
    let m_str = parts.next()?;
    let d_str = parts.next()?;
    if parts.next().is_some()
        || y_str.len() < 4
        || m_str.len() != 2
        || d_str.len() != 2
        || !y_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
        || !d_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let raw_year: i32 = y_str.parse().ok()?;
    let year = if is_bc {
        1i32.checked_sub(raw_year)?
    } else {
        raw_year
    };
    chrono::NaiveDate::from_ymd_opt(year, m_str.parse().ok()?, d_str.parse().ok()?)
}

fn parse_fixed_offset(text: &str) -> Option<chrono::FixedOffset> {
    let sign = if text.starts_with('-') {
        -1
    } else if text.starts_with('+') {
        1
    } else {
        return None;
    };
    let rest = &text[1..];
    if !rest.bytes().all(|b| b.is_ascii_digit() || b == b':') {
        return None;
    }
    let (hour, minute, second) = if rest.contains(':') {
        let mut parts = rest.split(':');
        let h: i32 = parts.next()?.parse().ok()?;
        let m: i32 = parts.next().map_or(Ok(0), str::parse).ok()?;
        let s: i32 = parts.next().map_or(Ok(0), str::parse).ok()?;
        if parts.next().is_some() {
            return None;
        }
        (h, m, s)
    } else if rest.len() == 2 {
        (rest.parse().ok()?, 0, 0)
    } else if rest.len() == 4 {
        (rest[..2].parse().ok()?, rest[2..4].parse().ok()?, 0)
    } else {
        return None;
    };
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    chrono::FixedOffset::east_opt(sign * (hour * 3600 + minute * 60 + second))
}

fn trim_decimal(s: String, suffix: char) -> String {
    if let Some(stem) = s.strip_suffix(&format!(".0{suffix}")) {
        format!("{stem}{suffix}")
    } else {
        s
    }
}

fn trim_trailing_zeros(mut s: String) -> String {
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols(spec: &[(&str, &str)]) -> Vec<Column> {
        spec.iter()
            .map(|(name, data_type)| Column {
                name: (*name).into(),
                data_type: (*data_type).into(),
            })
            .collect()
    }

    fn make_rows(data: Vec<Vec<Option<&str>>>) -> Rows {
        Rows::from(
            data.into_iter()
                .map(|r| r.into_iter().map(|c| c.map(str::to_owned)).collect())
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn auto_detect_picks_line_for_temporal_and_numeric() {
        let columns = cols(&[("day", "DATE"), ("revenue", "DOUBLE")]);
        let rows = make_rows(vec![
            vec![Some("2026-01-02"), Some("200")],
            vec![Some("2026-01-01"), Some("100")],
        ]);
        let cfg = ChartConfig::auto_detect(&columns, &rows);
        assert_eq!(cfg.kind, ChartKind::Line);
        assert_eq!(cfg.x_column, Some(0));
        assert_eq!(cfg.y_column, Some(1));

        let ChartDataset::Line(series) = build_dataset(&columns, &rows, &cfg) else {
            panic!("expected line series");
        };
        assert_eq!(series.points[0].label, "2026-01-01");
        assert_eq!(series.points[0].value, 100.0);
        assert_eq!(series.points[1].label, "2026-01-02");
        assert_eq!(series.points[1].value, 200.0);
    }

    #[test]
    fn auto_detect_picks_bar_for_categorical_and_numeric_with_aggregation() {
        let columns = cols(&[("route", "STRING"), ("fare", "DOUBLE")]);
        let rows = make_rows(vec![
            vec![Some("BKK"), Some("100")],
            vec![Some("BKK"), Some("150")],
            vec![Some("LHR"), Some("300")],
            vec![Some("LHR"), None],
        ]);
        let cfg = ChartConfig::auto_detect(&columns, &rows);
        assert_eq!(cfg.kind, ChartKind::Bar);

        let ChartDataset::Bar(series) = build_dataset(&columns, &rows, &cfg) else {
            panic!("expected bar series");
        };
        assert_eq!(series.bars.len(), 2);
        assert_eq!(series.bars[0].label, "BKK");
        assert_eq!(series.bars[0].value, 250.0);
        assert_eq!(series.bars[1].label, "LHR");
        assert_eq!(series.bars[1].value, 300.0);
        assert_eq!(series.null_rows, 1);
    }

    #[test]
    fn summary_gives_one_tag_for_each_count() {
        let columns = cols(&[("route", "STRING"), ("fare", "DOUBLE")]);
        let rows = make_rows(vec![
            vec![Some("BKK"), Some("100")],
            vec![Some("LHR"), Some("300")],
            vec![Some("LHR"), None],
        ]);
        let cfg = ChartConfig::auto_detect(&columns, &rows);
        let tags = build_dataset(&columns, &rows, &cfg).summary();
        let parts: Vec<_> = tags
            .iter()
            .map(|tag| (tag.kind, tag.label.as_str(), tag.value.as_str()))
            .collect();
        assert_eq!(
            parts,
            [
                (SummaryKind::Rows, "3 rows", "3"),
                (SummaryKind::Skipped, "1 skipped", "1"),
            ]
        );
        assert!(tags.iter().all(|tag| !tag.label.contains('·')));
    }

    #[test]
    fn auto_detect_picks_scatter_for_two_numeric_columns() {
        let columns = cols(&[("x", "DOUBLE"), ("y", "BIGINT")]);
        let rows = make_rows(vec![
            vec![Some("1.5"), Some("10")],
            vec![Some("3.5"), Some("20")],
            vec![Some("NaN"), Some("30")],
        ]);
        let cfg = ChartConfig::auto_detect(&columns, &rows);
        assert_eq!(cfg.kind, ChartKind::Scatter);

        let ChartDataset::Scatter(series) = build_dataset(&columns, &rows, &cfg) else {
            panic!("expected scatter series");
        };
        assert_eq!(series.points.len(), 2);
        assert_eq!(series.null_rows, 1);
        assert!(series.x_min < 1.5 && series.x_max > 3.5);
        assert!(series.y_min < 10.0 && series.y_max > 20.0);
    }

    #[test]
    fn auto_detect_picks_histogram_for_single_numeric_column() {
        let columns = cols(&[("latency_ms", "DOUBLE")]);
        let rows = make_rows(
            (0..20)
                .map(|i| vec![Some(Box::leak(i.to_string().into_boxed_str()) as &str)])
                .collect(),
        );
        let cfg = ChartConfig::auto_detect(&columns, &rows);
        assert_eq!(cfg.kind, ChartKind::Histogram);

        let ChartDataset::Histogram(series) = build_dataset(&columns, &rows, &cfg) else {
            panic!("expected histogram");
        };
        let total: usize = series.bins.iter().map(|b| b.count).sum();
        assert_eq!(total, 20);
        assert!(series.bin_count >= 5);
    }

    #[test]
    fn constant_histogram_creates_single_bin() {
        let columns = cols(&[("v", "INT")]);
        let rows = make_rows(vec![vec![Some("7")], vec![Some("7")], vec![None]]);
        let cfg = ChartConfig::auto_detect(&columns, &rows);
        let ChartDataset::Histogram(series) = build_dataset(&columns, &rows, &cfg) else {
            panic!("expected histogram");
        };
        assert_eq!(series.bins.len(), 1);
        assert_eq!(series.bins[0].count, 2);
        assert_eq!(series.null_rows, 1);
    }

    #[test]
    fn categorical_only_table_defaults_to_bar_row_count() {
        let columns = cols(&[("status", "STRING")]);
        let rows = make_rows(vec![vec![Some("ok")], vec![Some("ok")], vec![Some("err")]]);
        let cfg = ChartConfig::auto_detect(&columns, &rows);
        assert_eq!(cfg.kind, ChartKind::Bar);
        assert_eq!(cfg.y_column, None);
        assert_eq!(cfg.aggregation, Aggregation::Count);

        let ChartDataset::Bar(series) = build_dataset(&columns, &rows, &cfg) else {
            panic!("expected bar");
        };
        assert_eq!(series.value_label, "Row count");
        assert_eq!(series.bars[0].value, 2.0);
        assert_eq!(series.bars[1].value, 1.0);
    }

    #[test]
    fn bar_chart_caps_to_top_categories() {
        let columns = cols(&[("k", "STRING"), ("v", "INT")]);
        let data: Vec<Vec<Option<String>>> = (0..50)
            .map(|i| vec![Some(format!("cat_{i}")), Some(i.to_string())])
            .collect();
        let rows = Rows::from(data);
        let cfg = ChartConfig::auto_detect(&columns, &rows);
        let ChartDataset::Bar(series) = build_dataset(&columns, &rows, &cfg) else {
            panic!("expected bar");
        };
        assert!(series.truncated_categories);
        assert_eq!(series.bars.len(), MAX_BAR_CATEGORIES);
        assert_eq!(series.total_categories, 50);
        assert_eq!(series.bars[0].value, 49.0);
    }

    #[test]
    fn scatter_and_line_downsample_large_inputs() {
        let columns = cols(&[("x", "INT"), ("y", "INT")]);
        let data: Vec<Vec<Option<String>>> = (0..5_000)
            .map(|i| vec![Some(i.to_string()), Some((i * 2).to_string())])
            .collect();
        let rows = Rows::from(data);

        let scatter_cfg = ChartConfig::auto_detect(&columns, &rows);
        let ChartDataset::Scatter(scatter) = build_dataset(&columns, &rows, &scatter_cfg) else {
            panic!("expected scatter");
        };
        assert!(scatter.sampled);
        assert_eq!(scatter.points.len(), MAX_SCATTER_POINTS);

        let mut line_cfg = scatter_cfg;
        line_cfg.kind = ChartKind::Line;
        let ChartDataset::Line(line) = build_dataset(&columns, &rows, &line_cfg) else {
            panic!("expected line");
        };
        assert_eq!(line.downsampled_from, Some(5_000));
        assert_eq!(line.points.len(), MAX_LINE_POINTS);
    }

    #[test]
    fn compact_number_formatting_is_clean() {
        assert_eq!(format_compact_number(0.0), "0");
        assert_eq!(format_compact_number(42.0), "42");
        assert_eq!(format_compact_number(12_500.0), "12.5k");
        assert_eq!(format_compact_number(2_000_000.0), "2M");
        assert_eq!(format_compact_number(-1_500_000_000.0), "-1.5B");
    }

    #[test]
    fn line_disambiguates_long_timestamps_and_handles_count_and_all_zero_consistently() {
        let columns = cols(&[("ts", "TIMESTAMP"), ("val", "DOUBLE")]);
        let rows = make_rows(vec![
            vec![Some("2026-12-05 10:00:00.123401"), Some("42")],
            vec![Some("2026-12-05 10:00:00.123499"), Some("99")],
        ]);
        // Switching from Bar (Row count) to Line resets implicit Count to Sum.
        let mut switched = ChartConfig {
            kind: ChartKind::Bar,
            x_column: Some(0),
            y_column: None,
            aggregation: Aggregation::Count,
            bins: BinCount::Auto,
        };
        switched.switch_kind(ChartKind::Line, &columns, &rows);
        assert_eq!(switched.aggregation, Aggregation::Sum);
        let ChartDataset::Line(series) = build_dataset(&columns, &rows, &switched) else {
            panic!("expected line");
        };
        assert!(!series.aggregated);
        assert_eq!(series.y_label, "val");
        assert_eq!(series.points.len(), 2);
        assert_ne!(series.points[0].label, series.points[1].label);
        assert_eq!(series.points[0].value, 42.0);
        assert_eq!(series.points[1].value, 99.0);

        // Explicitly choosing Count on a Line chart stays Count even on unique X.
        let mut explicit_count = switched;
        explicit_count.aggregation = Aggregation::Count;
        let ChartDataset::Line(count_series) = build_dataset(&columns, &rows, &explicit_count)
        else {
            panic!("expected line");
        };
        assert_eq!(count_series.y_label, "val (Count)");
        assert_eq!(count_series.points[0].value, 1.0);
        assert_eq!(count_series.points[1].value, 1.0);

        // All-zero Line series gets a non-zero [0, 1] Y range so points render.
        let zero_rows = make_rows(vec![
            vec![Some("2026-12-05 10:00:00"), Some("0")],
            vec![Some("2026-12-05 10:01:00"), Some("0")],
        ]);
        let zero_cfg = ChartConfig::auto_detect(&columns, &zero_rows);
        let ChartDataset::Line(zero_series) = build_dataset(&columns, &zero_rows, &zero_cfg) else {
            panic!("expected line");
        };
        assert_eq!(zero_series.y_min, 0.0);
        assert_eq!(zero_series.y_max, 1.0);

        // Very small nonzero Line series keeps its exact domain and formats ticks in scientific notation.
        let tiny_rows = make_rows(vec![
            vec![Some("2026-12-05 10:00:00"), Some("1e-18")],
            vec![Some("2026-12-05 10:01:00"), Some("2e-18")],
        ]);
        let ChartDataset::Line(tiny_series) = build_dataset(&columns, &tiny_rows, &zero_cfg) else {
            panic!("expected line");
        };
        assert_eq!(tiny_series.y_min, 0.0);
        assert_eq!(tiny_series.y_max, 2e-18);
        assert_eq!(format_compact_number(tiny_series.y_max), "2e-18");
    }

    #[test]
    fn bar_separates_null_empty_whitespace_and_literal_null_in_both_orders() {
        let columns = cols(&[("k", "STRING")]);
        for data in [
            vec![
                vec![None],
                vec![Some("")],
                vec![Some("   ")],
                vec![Some("NULL")],
                vec![Some("A")],
                vec![Some(" A")],
            ],
            // Literal "NULL" appearing before SQL NULL must still keep SQL NULL as `NULL`.
            vec![
                vec![Some("NULL")],
                vec![None],
                vec![Some("(empty)")],
                vec![Some("")],
                vec![Some("   ")],
                vec![Some("A")],
            ],
        ] {
            let rows = make_rows(data);
            let cfg = ChartConfig::auto_detect(&columns, &rows);
            let ChartDataset::Bar(series) = build_dataset(&columns, &rows, &cfg) else {
                panic!("expected bar");
            };
            assert_eq!(series.bars.len(), 6);
            let labels: HashSet<&str> = series.bars.iter().map(|b| b.label.as_str()).collect();
            assert_eq!(labels.len(), 6);
            assert!(labels.contains("NULL"));
            assert!(labels.contains("\"NULL\""));
            assert!(labels.contains("(empty)"));
            assert!(labels.contains("(whitespace)"));
        }
    }

    #[test]
    fn histogram_bin_labels_distinguish_tight_and_large_intervals() {
        let columns = cols(&[("v", "DOUBLE")]);
        // Standard integer range
        let rows = make_rows(vec![
            vec![Some("0")],
            vec![Some("50")],
            vec![Some("100")],
            vec![Some("150")],
            vec![Some("200")],
        ]);
        let cfg = ChartConfig {
            kind: ChartKind::Histogram,
            x_column: Some(0),
            y_column: None,
            aggregation: Aggregation::Count,
            bins: BinCount::Fixed(10),
        };
        let ChartDataset::Histogram(series) = build_dataset(&columns, &rows, &cfg) else {
            panic!("expected histogram");
        };
        assert_eq!(series.bins.len(), 10);
        assert_eq!(series.bins[0].label, "0–20");
        assert_eq!(series.bins[9].label, "180–200");

        // Tight fractional range: 1000..1000.25 with 10 bins (step 0.025)
        let tight_rows = make_rows(vec![vec![Some("1000")], vec![Some("1000.25")]]);
        let ChartDataset::Histogram(tight) = build_dataset(&columns, &tight_rows, &cfg) else {
            panic!("expected histogram");
        };
        assert_eq!(tight.bins[0].label, "1000–1000.025");
        assert_eq!(tight.bins[1].label, "1000.025–1000.05");
        assert_eq!(tight.bins[9].label, "1000.225–1000.25");
        let tight_labels: HashSet<&str> = tight.bins.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(tight_labels.len(), 10);

        // Large ID range: 1_000_000..1_050_000 with 10 bins (step 5,000)
        let id_rows = make_rows(vec![vec![Some("1000000")], vec![Some("1050000")]]);
        let ChartDataset::Histogram(ids) = build_dataset(&columns, &id_rows, &cfg) else {
            panic!("expected histogram");
        };
        assert_eq!(ids.bins[0].label, "1,000,000–1,005,000");
        assert_eq!(ids.bins[9].label, "1,045,000–1,050,000");

        // Tiny interval: 1.1e-7..2.1e-7 with 10 bins (step 1e-8) uses scientific notation.
        let tiny_rows = make_rows(vec![vec![Some("1.1e-7")], vec![Some("2.1e-7")]]);
        let ChartDataset::Histogram(tiny) = build_dataset(&columns, &tiny_rows, &cfg) else {
            panic!("expected histogram");
        };
        assert_eq!(tiny.bins[0].label, "1.1e-7–1.2e-7");
        assert_eq!(tiny.bins[9].label, "2e-7–2.1e-7");
        let tiny_labels: HashSet<&str> = tiny.bins.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(tiny_labels.len(), 10);

        // Sub-epsilon distinct range: 1e-18..2e-18 must NOT collapse into 1 bin.
        let femto_rows = make_rows(vec![vec![Some("1e-18")], vec![Some("2e-18")]]);
        let ChartDataset::Histogram(femto) = build_dataset(&columns, &femto_rows, &cfg) else {
            panic!("expected histogram");
        };
        assert_eq!(femto.bins.len(), 10);
        assert_eq!(femto.bins[0].count, 1);
        assert_eq!(femto.bins[9].count, 1);
        assert_eq!(femto.bins[0].label, "1e-18–1.1e-18");
        assert_eq!(femto.bins[9].label, "1.9e-18–2e-18");

        // Tight range around 1.0: 1.0..1.000001 with 10 bins must NOT collide as `1e0–1e0`.
        let unit_tight = make_rows(vec![vec![Some("1.0")], vec![Some("1.000001")]]);
        let ChartDataset::Histogram(unit) = build_dataset(&columns, &unit_tight, &cfg) else {
            panic!("expected histogram");
        };
        assert_eq!(unit.bins[0].label, "1–1.0000001");
        assert_eq!(unit.bins[9].label, "1.0000009–1.000001");
        assert!(!unit.bins.iter().any(|b| b.label.contains("(2)")));

        // Extreme span: -1e308..1e308 must stay finite and bin endpoints cleanly.
        let extreme_rows = make_rows(vec![vec![Some("-1e308")], vec![Some("1e308")]]);
        let ChartDataset::Histogram(extreme) = build_dataset(&columns, &extreme_rows, &cfg) else {
            panic!("expected histogram");
        };
        assert_eq!(extreme.bins.len(), 10);
        assert_eq!(extreme.bins[0].count, 1);
        assert_eq!(extreme.bins[9].count, 1);
        assert!(
            !extreme
                .bins
                .iter()
                .any(|b| b.label.contains("NaN") || b.label.contains("inf"))
        );
    }

    #[test]
    fn scatter_preserves_tiny_distinct_domains_and_exact_tooltip_values() {
        let columns = cols(&[("x", "DOUBLE"), ("y", "DOUBLE")]);
        let rows = make_rows(vec![
            vec![Some("1e-18"), Some("2e-18")],
            vec![Some("2e-18"), Some("3e-18")],
        ]);
        let cfg = ChartConfig::auto_detect(&columns, &rows);
        let ChartDataset::Scatter(series) = build_dataset(&columns, &rows, &cfg) else {
            panic!("expected scatter");
        };
        assert!(series.x_min > 0.0 && series.x_max < 1e-17);
        assert!(series.y_min > 0.0 && series.y_max < 1e-17);
        assert_eq!(format_exact_number(1e-18), "1e-18");
        assert_eq!(format_exact_number(0.00003), "3e-5");
        assert_eq!(format_exact_number(-1e-5), "-1e-5");
        assert_eq!(format_exact_number(-0.0), "0");
    }

    #[test]
    fn line_chart_sorts_temporal_instants_chronologically_across_dst_zones_and_bc() {
        let columns = cols(&[("ts", "TIMESTAMPTZ"), ("v", "DOUBLE")]);
        // Berlin DST fall-back overlap: 02:45+02 (00:45Z) precedes 02:15+01 (01:15Z).
        let rows = make_rows(vec![
            vec![Some("2026-10-25 02:15:00+01"), Some("20")],
            vec![Some("2026-10-25 02:45:00+02"), Some("10")],
        ]);
        let cfg = ChartConfig::auto_detect(&columns, &rows);
        let ChartDataset::Line(series) = build_dataset(&columns, &rows, &cfg) else {
            panic!("expected line");
        };
        let labels: Vec<&str> = series.points.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["2026-10-25 02:45:00+02", "2026-10-25 02:15:00+01"]
        );

        // Mixed time zones: +05 is earlier in UTC than Z.
        let tz_rows = make_rows(vec![
            vec![Some("2026-01-01 01:00:00Z"), Some("2")],
            vec![Some("2026-01-01 05:00:00+05"), Some("1")],
        ]);
        let ChartDataset::Line(tz_series) = build_dataset(&columns, &tz_rows, &cfg) else {
            panic!("expected line");
        };
        let tz_labels: Vec<&str> = tz_series.points.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(
            tz_labels,
            vec!["2026-01-01 05:00:00+05", "2026-01-01 01:00:00Z"]
        );

        // BC dates sort earlier than later BC dates and AD dates.
        let date_cols = cols(&[("d", "DATE"), ("v", "DOUBLE")]);
        let bc_rows = make_rows(vec![
            vec![Some("0050-01-01"), Some("3")],
            vec![Some("0050-01-01 BC"), Some("2")],
            vec![Some("0100-01-01 BC"), Some("1")],
        ]);
        let bc_cfg = ChartConfig::auto_detect(&date_cols, &bc_rows);
        let ChartDataset::Line(bc_series) = build_dataset(&date_cols, &bc_rows, &bc_cfg) else {
            panic!("expected line");
        };
        let bc_labels: Vec<&str> = bc_series.points.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(
            bc_labels,
            vec!["0100-01-01 BC", "0050-01-01 BC", "0050-01-01"]
        );

        // PostgreSQL `-infinity`, 5-digit ISO years, and `infinity` sort cleanly.
        let inf_rows = make_rows(vec![
            vec![Some("infinity"), Some("4")],
            vec![Some("10000-01-01"), Some("3")],
            vec![Some("2026-01-01"), Some("2")],
            vec![Some("-infinity"), Some("1")],
        ]);
        let ChartDataset::Line(inf_series) = build_dataset(&date_cols, &inf_rows, &bc_cfg) else {
            panic!("expected line");
        };
        let inf_labels: Vec<&str> = inf_series.points.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(
            inf_labels,
            vec!["-infinity", "2026-01-01", "10000-01-01", "infinity"]
        );

        // Malformed UTF-8 and signed offsets must never panic or produce bad offsets.
        let text_cols = cols(&[("ts", "VARCHAR"), ("v", "DOUBLE")]);
        let malformed_rows = make_rows(vec![
            vec![Some("2026-01-01 00:00:00+1é2"), Some("1")],
            vec![Some("2026-01-01 12:00:00+🎉"), Some("2")],
            vec![Some("2026-01-01 12:00:00+-5"), Some("3")],
            vec![Some("2026-01-01 12:00:00+02:-30"), Some("4")],
            vec![Some("2026-01-01 00:00:00Z"), Some("5")],
        ]);
        let malformed_cfg = ChartConfig::auto_detect(&text_cols, &malformed_rows);
        assert!(parse_fixed_offset("+1é2").is_none());
        assert!(parse_fixed_offset("+🎉").is_none());
        assert!(parse_fixed_offset("+-5").is_none());
        assert!(parse_fixed_offset("+02:-30").is_none());
        let ChartDataset::Line(malformed_series) =
            build_dataset(&text_cols, &malformed_rows, &malformed_cfg)
        else {
            panic!("expected line");
        };
        assert_eq!(malformed_series.points.len(), 5);
        assert_eq!(malformed_series.points[0].label, "2026-01-01 00:00:00Z");
    }

    #[test]
    fn histogram_edge_assignment_matches_bounds_and_average_avoids_sum_overflow() {
        // 0.10, 0.18, 0.20 with 5 bins: edges are 0.10, 0.12, 0.14, 0.16, 0.18, 0.20;
        // 0.18 equals bin 4's lower edge so it must land in bin 4 (`0.18–0.2`).
        let columns = cols(&[("v", "DOUBLE")]);
        let rows = make_rows(vec![
            vec![Some("0.10")],
            vec![Some("0.18")],
            vec![Some("0.20")],
        ]);
        let cfg = ChartConfig {
            kind: ChartKind::Histogram,
            x_column: Some(0),
            y_column: None,
            aggregation: Aggregation::Count,
            bins: BinCount::Fixed(5),
        };
        let ChartDataset::Histogram(series) = build_dataset(&columns, &rows, &cfg) else {
            panic!("expected histogram");
        };
        assert_eq!(series.bins.len(), 5);
        assert_eq!(series.bins[0].count, 1);
        assert_eq!(series.bins[3].count, 0);
        assert_eq!(series.bins[4].count, 2);

        // Two `1e308` values averaged must stay finite `1e308` instead of overflowing to `inf`.
        let group_cols = cols(&[("g", "VARCHAR"), ("v", "DOUBLE")]);
        let big_rows = make_rows(vec![
            vec![Some("a"), Some("1e308")],
            vec![Some("a"), Some("1e308")],
        ]);
        let avg_cfg = ChartConfig {
            kind: ChartKind::Bar,
            x_column: Some(0),
            y_column: Some(1),
            aggregation: Aggregation::Average,
            bins: BinCount::Auto,
        };
        let ChartDataset::Bar(bar) = build_dataset(&group_cols, &big_rows, &avg_cfg) else {
            panic!("expected bar");
        };
        assert_eq!(bar.bars.len(), 1);
        assert!(bar.bars[0].value.is_finite());
        assert!((bar.bars[0].value - 1e308).abs() <= 1e294);

        // Numeric Line sorting must maintain a strict total order even when
        // PostgreSQL `NUMERIC` values exceed `f64::MAX`.
        let num_cols = cols(&[("x", "NUMERIC"), ("y", "DOUBLE")]);
        let mut mixed_num_rows = Vec::new();
        for i in 1..=25 {
            mixed_num_rows.push(vec![Some(format!("{i}")), Some("1".to_owned())]);
        }
        mixed_num_rows.push(vec![
            Some(format!("1{}", "0".repeat(350))),
            Some("1".to_owned()),
        ]);
        mixed_num_rows.push(vec![
            Some(format!("2{}", "0".repeat(350))),
            Some("1".to_owned()),
        ]);
        let mixed_num_rows: Rows = mixed_num_rows.into();
        let line_cfg = ChartConfig {
            kind: ChartKind::Line,
            x_column: Some(0),
            y_column: Some(1),
            aggregation: Aggregation::Sum,
            bins: BinCount::Auto,
        };
        let ChartDataset::Line(num_line) = build_dataset(&num_cols, &mixed_num_rows, &line_cfg)
        else {
            panic!("expected line");
        };
        assert_eq!(num_line.points.len(), 27);
        assert_eq!(num_line.points[0].label, "1");
        assert_eq!(num_line.points[1].label, "2");
        assert_eq!(num_line.points[9].label, "10");

        // Decimal endpoints with integer bin width preserve exact fractional bounds.
        let shifted_rows = make_rows(vec![
            vec![Some("0.04")],
            vec![Some("1.02")],
            vec![Some("10.04")],
        ]);
        let ten_bins = ChartConfig {
            kind: ChartKind::Histogram,
            x_column: Some(0),
            y_column: None,
            aggregation: Aggregation::Count,
            bins: BinCount::Fixed(10),
        };
        let ChartDataset::Histogram(shifted) = build_dataset(&columns, &shifted_rows, &ten_bins)
        else {
            panic!("expected histogram");
        };
        assert_eq!(shifted.bins[0].label, "0.04–1.04");
        assert_eq!(shifted.bins[0].count, 2);

        // Large shifted endpoints (`10040, 10130, 11040` with 10 bins, step 100)
        // must not round `10140` down to `10.1k` while counting `10130` inside.
        let large_shifted_rows = make_rows(vec![
            vec![Some("10040")],
            vec![Some("10130")],
            vec![Some("11040")],
        ]);
        let ChartDataset::Histogram(large_shifted) =
            build_dataset(&columns, &large_shifted_rows, &ten_bins)
        else {
            panic!("expected histogram");
        };
        assert_eq!(large_shifted.bins[0].label, "10,040–10,140");
        assert_eq!(large_shifted.bins[0].count, 2);

        // Fractional endpoints with fractional bin width (`step = 0.1`) keep
        // exact edge precision (`0.04–0.14`, NOT `0–0.1`).
        let frac_shifted_rows = make_rows(vec![
            vec![Some("0.04")],
            vec![Some("0.13")],
            vec![Some("1.04")],
        ]);
        let ChartDataset::Histogram(frac_shifted) =
            build_dataset(&columns, &frac_shifted_rows, &ten_bins)
        else {
            panic!("expected histogram");
        };
        assert_eq!(frac_shifted.bins[0].label, "0.04–0.14");
        assert_eq!(frac_shifted.bins[0].count, 2);
        assert_eq!(frac_shifted.bins[9].label, "0.94–1.04");
        assert_eq!(frac_shifted.bins[9].count, 1);

        // Categorical Line charts keep whitespace-distinct categories separate.
        let cat_cols = cols(&[("label", "VARCHAR"), ("v", "DOUBLE")]);
        let ws_rows = make_rows(vec![
            vec![Some(" A"), Some("1")],
            vec![Some("A"), Some("2")],
            vec![Some("A "), Some("3")],
        ]);
        let ws_cfg = ChartConfig {
            kind: ChartKind::Line,
            x_column: Some(0),
            y_column: Some(1),
            aggregation: Aggregation::Sum,
            bins: BinCount::Auto,
        };
        let ChartDataset::Line(ws_line) = build_dataset(&cat_cols, &ws_rows, &ws_cfg) else {
            panic!("expected line");
        };
        assert_eq!(ws_line.points.len(), 3);

        // Leap-year BC date (`0001-02-29 BC` = astronomical year 0) parses cleanly.
        assert!(parse_temporal_sort_key("0001-02-29 BC").is_some());

        // Subnormal endpoints stay monotonically ordered.
        let subnormal_rows = make_rows(vec![vec![Some("0")], vec![Some("3e-323")]]);
        let ChartDataset::Histogram(subnormal) =
            build_dataset(&columns, &subnormal_rows, &ten_bins)
        else {
            panic!("expected histogram");
        };
        assert!(!subnormal.bins.is_empty());
        assert_eq!(subnormal.bins.iter().map(|b| b.count).sum::<usize>(), 2);
    }
}
