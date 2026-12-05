//! One-click lightweight charts (`Line`, `Bar`, `Scatter`, `Histogram`) rendered
//! directly inside a query result tab using GPUI Kit's `chart` and `plot`
//! primitives.

use super::*;
use crate::chart_data::{
    self, Aggregation, BinCount, ChartConfig, ChartDataset, ChartKind, ColumnRole, HistogramSeries,
    LineSeries, ScatterPoint, ScatterSeries,
};
use crate::model::Column;
use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::component::{
    ActiveTheme as _, FocusableExt as _, Icon, IndexPath, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    chart::{BarChart, LineChart},
    h_flex,
    plot::{
        AXIS_GAP, AxisText, Grid, IntoPlot, Plot, PlotAxis,
        label::{TEXT_GAP, TEXT_SIZE},
        scale::{Scale, ScaleLinear},
        tooltip::{CrossLine, Dot, PlotHover, Tooltip, TooltipState},
    },
    select::{SearchableVec, Select, SelectEvent, SelectState},
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Bounds, Context, Corners, ElementId, Entity, Hsla, IntoElement, Pixels, Point,
    Render, Role, SharedString, Subscription, TestSupportExt as _, TextAlign, Window, div, fill,
    point, px, size,
};

/// Sentinel label for the Bar chart Y picker when counting rows per category.
const ROW_COUNT_LABEL: &str = "Row count";

/// Per-result-tab interactive chart view.
pub(super) struct ResultChartView {
    result_id: u64,
    table: Entity<TableState<Results>>,
    config: ChartConfig,
    dataset: ChartDataset,
    /// Snapshot of columns from the last sync so schema/row changes rebuild the
    /// dataset and dropdowns only when needed.
    columns: Vec<Column>,
    roles: Vec<ColumnRole>,
    row_count: usize,
    /// Indices into `columns` backing the current X and Y pickers.
    x_options: Vec<usize>,
    /// `None` entry at index 0 in Bar mode represents "Row count".
    y_options: Vec<Option<usize>>,
    x_select: Entity<SelectState<SearchableVec<String>>>,
    y_select: Entity<SelectState<SearchableVec<String>>>,
    agg_select: Entity<SelectState<SearchableVec<String>>>,
    bins_select: Entity<SelectState<SearchableVec<String>>>,
    _subscriptions: Vec<Subscription>,
}

impl ResultChartView {
    pub(super) fn new(
        result_id: u64,
        table: Entity<TableState<Results>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (columns, roles, row_count, config, dataset) = {
            let data = table.read(cx).delegate();
            let columns = data.columns.clone();
            let roles = chart_data::classify_columns(&columns, &data.rows);
            let config = ChartConfig::auto_detect(&columns, &data.rows);
            let dataset = chart_data::build_dataset(&columns, &data.rows, &config);
            (columns, roles, data.rows.len(), config, dataset)
        };

        let x_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::<String>::new()), None, window, cx)
                .searchable(true)
        });
        let y_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::<String>::new()), None, window, cx)
                .searchable(true)
        });
        let agg_items: Vec<String> = Aggregation::ALL
            .iter()
            .map(|a| a.label().to_owned())
            .collect();
        let agg_ix = Aggregation::ALL
            .iter()
            .position(|&a| a == config.aggregation)
            .unwrap_or(0);
        let agg_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(agg_items),
                Some(IndexPath::default().row(agg_ix)),
                window,
                cx,
            )
        });
        let bins_items: Vec<String> = BinCount::CHOICES
            .iter()
            .map(|b| b.label().to_owned())
            .collect();
        let bins_ix = BinCount::CHOICES
            .iter()
            .position(|&b| b == config.bins)
            .unwrap_or(0);
        let bins_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(bins_items),
                Some(IndexPath::default().row(bins_ix)),
                window,
                cx,
            )
        });

        let subscriptions = vec![
            cx.observe_in(&table, window, |this, _, window, cx| {
                this.sync_from_table(window, cx);
            }),
            cx.subscribe_in(
                &x_select,
                window,
                |this, select, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if let SelectEvent::Confirm(_) = event
                        && let Some(ix) = select.read(cx).selected_index(cx).map(|p| p.row)
                        && let Some(&col) = this.x_options.get(ix)
                    {
                        this.config.x_column = Some(col);
                        this.rebuild_dataset(cx);
                        let _ = window;
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &y_select,
                window,
                |this, select, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if let SelectEvent::Confirm(_) = event
                        && let Some(ix) = select.read(cx).selected_index(cx).map(|p| p.row)
                        && let Some(&col) = this.y_options.get(ix)
                    {
                        this.config.y_column = col;
                        if col.is_none() {
                            this.config.aggregation = Aggregation::Count;
                            this.sync_agg_select(window, cx);
                        }
                        this.rebuild_dataset(cx);
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &agg_select,
                window,
                |this, select, event: &SelectEvent<SearchableVec<String>>, _, cx| {
                    if let SelectEvent::Confirm(_) = event
                        && let Some(ix) = select.read(cx).selected_index(cx).map(|p| p.row)
                        && let Some(&agg) = Aggregation::ALL.get(ix)
                    {
                        this.config.aggregation = agg;
                        this.rebuild_dataset(cx);
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &bins_select,
                window,
                |this, select, event: &SelectEvent<SearchableVec<String>>, _, cx| {
                    if let SelectEvent::Confirm(_) = event
                        && let Some(ix) = select.read(cx).selected_index(cx).map(|p| p.row)
                        && let Some(&bins) = BinCount::CHOICES.get(ix)
                    {
                        this.config.bins = bins;
                        this.rebuild_dataset(cx);
                        cx.notify();
                    }
                },
            ),
        ];

        let mut view = Self {
            result_id,
            table,
            config,
            dataset,
            columns,
            roles,
            row_count,
            x_options: Vec::new(),
            y_options: Vec::new(),
            x_select,
            y_select,
            agg_select,
            bins_select,
            _subscriptions: subscriptions,
        };
        view.sync_pickers(window, cx);
        view
    }

    /// Re-read the table when its schema or loaded row count changed.
    pub(super) fn sync_from_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (schema_changed, rows_changed) = {
            let data = self.table.read(cx).delegate();
            let schema_changed = data.columns != self.columns;
            let rows_changed = data.rows.len() != self.row_count;
            (schema_changed, rows_changed)
        };
        if !schema_changed && !rows_changed {
            return;
        }
        let prev_x_name = self
            .config
            .x_column
            .and_then(|c| self.columns.get(c))
            .map(|c| c.name.clone());
        let prev_y_name = self
            .config
            .y_column
            .and_then(|c| self.columns.get(c))
            .map(|c| c.name.clone());

        {
            let data = self.table.read(cx).delegate();
            self.columns = data.columns.clone();
            self.row_count = data.rows.len();
            self.roles = chart_data::classify_columns(&self.columns, &data.rows);
            if schema_changed {
                let mut reconciled = ChartConfig::auto_detect(&self.columns, &data.rows);
                // Keep the user's chart kind and column names when the rerun
                // query still returns the same column names.
                if let Some(x_name) = prev_x_name
                    && let Some(x_ix) = self.columns.iter().position(|c| c.name == x_name)
                {
                    reconciled.kind = self.config.kind;
                    reconciled.x_column = Some(x_ix);
                    reconciled.aggregation = self.config.aggregation;
                    reconciled.bins = self.config.bins;
                    reconciled.y_column = prev_y_name
                        .as_deref()
                        .and_then(|y| self.columns.iter().position(|c| c.name == y));
                    reconciled.switch_kind(reconciled.kind, &self.columns, &data.rows);
                }
                self.config = reconciled;
            }
            self.dataset = chart_data::build_dataset(&self.columns, &data.rows, &self.config);
        }
        if schema_changed {
            self.sync_pickers(window, cx);
        }
        cx.notify();
    }

    pub(super) fn set_kind(
        &mut self,
        kind: ChartKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.config.kind == kind {
            return;
        }
        {
            let data = self.table.read(cx).delegate();
            self.config.switch_kind(kind, &self.columns, &data.rows);
            self.dataset = chart_data::build_dataset(&self.columns, &data.rows, &self.config);
        }
        self.sync_pickers(window, cx);
        cx.notify();
    }

    fn rebuild_dataset(&mut self, cx: &mut Context<Self>) {
        let data = self.table.read(cx).delegate();
        self.dataset = chart_data::build_dataset(&self.columns, &data.rows, &self.config);
    }

    fn sync_pickers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let all_cols: Vec<usize> = (0..self.columns.len()).collect();
        let numeric_cols: Vec<usize> = self
            .roles
            .iter()
            .enumerate()
            .filter_map(|(ix, &r)| (r == ColumnRole::Numeric).then_some(ix))
            .collect();

        // Populate X picker options.
        self.x_options = match self.config.kind {
            ChartKind::Line | ChartKind::Bar => all_cols,
            ChartKind::Scatter | ChartKind::Histogram => numeric_cols.clone(),
        };
        let x_labels: Vec<String> = self
            .x_options
            .iter()
            .map(|&ix| self.columns[ix].name.clone())
            .collect();
        let x_selected = self
            .config
            .x_column
            .and_then(|c| self.x_options.iter().position(|&ix| ix == c))
            .map(|row| IndexPath::default().row(row));
        self.x_select.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(x_labels), window, cx);
            state.set_selected_index(x_selected, window, cx);
        });

        // Populate Y picker options.
        self.y_options = match self.config.kind {
            ChartKind::Bar => std::iter::once(None)
                .chain(numeric_cols.iter().copied().map(Some))
                .collect(),
            ChartKind::Line | ChartKind::Scatter => {
                numeric_cols.iter().copied().map(Some).collect()
            }
            ChartKind::Histogram => Vec::new(),
        };
        let y_labels: Vec<String> = self
            .y_options
            .iter()
            .map(|opt| match opt {
                Some(ix) => self.columns[*ix].name.clone(),
                None => ROW_COUNT_LABEL.to_owned(),
            })
            .collect();
        let y_selected = self
            .y_options
            .iter()
            .position(|opt| *opt == self.config.y_column)
            .map(|row| IndexPath::default().row(row));
        self.y_select.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(y_labels), window, cx);
            state.set_selected_index(y_selected, window, cx);
        });

        self.sync_agg_select(window, cx);
        let bins_ix = BinCount::CHOICES
            .iter()
            .position(|&b| b == self.config.bins)
            .unwrap_or(0);
        self.bins_select.update(cx, |state, cx| {
            state.set_selected_index(Some(IndexPath::default().row(bins_ix)), window, cx);
        });
    }

    fn sync_agg_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let agg_ix = Aggregation::ALL
            .iter()
            .position(|&a| a == self.config.aggregation)
            .unwrap_or(0);
        self.agg_select.update(cx, |state, cx| {
            state.set_selected_index(Some(IndexPath::default().row(agg_ix)), window, cx);
        });
    }

    fn render_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let kind = self.config.kind;
        let show_y = matches!(kind, ChartKind::Line | ChartKind::Bar | ChartKind::Scatter);
        let show_agg = match &self.dataset {
            ChartDataset::Bar(_) => self.config.y_column.is_some(),
            ChartDataset::Line(series) => series.aggregated,
            _ => kind == ChartKind::Bar && self.config.y_column.is_some(),
        };
        let show_bins = kind == ChartKind::Histogram;
        let summary = self.dataset.summary();

        h_flex()
            .id("result-chart-controls")
            .test_support()
            .w_full()
            .h_10()
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .items_center()
            .overflow_hidden()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .id("result-chart-kinds")
                    .flex_shrink_0()
                    .gap_1()
                    .children(ChartKind::ALL.into_iter().map(|candidate| {
                        let icon = match candidate {
                            ChartKind::Line => AssetIconName::ChartLine,
                            ChartKind::Bar => AssetIconName::ChartColumn,
                            ChartKind::Scatter => AssetIconName::ChartScatter,
                            ChartKind::Histogram => AssetIconName::ChartBar,
                        };
                        let label = candidate.label();
                        Button::new(SharedString::from(format!("chart-kind-{}", candidate.id())))
                            .small()
                            .ghost()
                            .icon(Icon::new(icon))
                            .selected(kind == candidate)
                            .tooltip(format!("{label} chart"))
                            .accessibility_label(format!("{label} chart"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_kind(candidate, window, cx)
                            }))
                    })),
            )
            .child(div().w(px(1.)).h_4().flex_shrink_0().bg(cx.theme().border))
            .child(
                Select::new(&self.x_select)
                    .id("chart-x-select")
                    .small()
                    .focus_ring(false)
                    .title_prefix(if kind == ChartKind::Histogram {
                        "Column: "
                    } else {
                        "X: "
                    })
                    .placeholder("Column")
                    .disabled(self.x_options.is_empty())
                    .w_40()
                    .menu_width(px(220.))
                    .accessibility_label(if kind == ChartKind::Histogram {
                        "Histogram column"
                    } else {
                        "X axis column"
                    }),
            )
            .when(show_y, |bar| {
                bar.child(
                    Select::new(&self.y_select)
                        .id("chart-y-select")
                        .small()
                        .focus_ring(false)
                        .title_prefix("Y: ")
                        .placeholder("Column")
                        .disabled(self.y_options.is_empty())
                        .w_40()
                        .menu_width(px(220.))
                        .accessibility_label("Y axis column"),
                )
            })
            .when(show_agg, |bar| {
                bar.child(
                    Select::new(&self.agg_select)
                        .id("chart-agg-select")
                        .small()
                        .focus_ring(false)
                        .w(rems(7.))
                        .menu_width(px(140.))
                        .accessibility_label("Aggregation"),
                )
            })
            .when(show_bins, |bar| {
                bar.child(
                    Select::new(&self.bins_select)
                        .id("chart-bins-select")
                        .small()
                        .focus_ring(false)
                        .w(rems(7.))
                        .menu_width(px(140.))
                        .accessibility_label("Bin count"),
                )
            })
            .child(div().flex_1().min_w_0())
            .when(!summary.is_empty(), |bar| {
                bar.child(
                    div()
                        .id("result-chart-summary")
                        .test_support()
                        .role(Role::Label)
                        .flex_shrink_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .aria_label(summary.clone())
                        .child(summary),
                )
            })
    }

    fn render_canvas(&self, cx: &App) -> AnyElement {
        match &self.dataset {
            ChartDataset::Empty(reason) => v_flex()
                .id("result-chart-empty")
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
                        .child(reason.title()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(reason.description()),
                )
                .into_any_element(),
            ChartDataset::Line(series) => self.render_line(series, cx),
            ChartDataset::Bar(series) => self.render_bar(series, cx),
            ChartDataset::Scatter(series) => self.render_scatter(series, cx),
            ChartDataset::Histogram(series) => self.render_histogram(series, cx),
        }
    }

    fn render_line(&self, series: &LineSeries, cx: &App) -> AnyElement {
        let tick_margin = label_tick_margin(series.points.len(), 8);
        let stroke = cx.theme().chart_1;
        let show_dots = series.points.len() <= 24;
        let chart = LineChart::new(series.points.clone())
            .id(("result-line-chart", self.result_id))
            .name(series.y_label.clone())
            .x(|p| p.label.clone())
            .y(|p| p.value)
            .stroke(stroke)
            .linear()
            .grid(true)
            .tick_margin(tick_margin)
            .when(show_dots, |chart| chart.dot());

        // LineChart draws 4 horizontal grid steps across its plot area without
        // a left Y-axis gutter; pair it with aligned Y-axis tick labels.
        let (y_min, y_max) = (series.y_min, series.y_max);
        let y_ticks = (0..=4).map(move |i| {
            let frac = i as f64 / 4.0;
            let value = y_max - (y_max - y_min) * frac;
            chart_data::format_compact_number(value)
        });

        h_flex()
            .id("result-chart-line")
            .test_support()
            .size_full()
            .min_h_0()
            .min_w_0()
            .gap_2()
            .child(
                v_flex()
                    .h_full()
                    .w_12()
                    .flex_shrink_0()
                    .pb(px(AXIS_GAP))
                    .pt(px(4.))
                    .justify_between()
                    .items_end()
                    .children(y_ticks.map(|label| {
                        div()
                            .text_size(px(TEXT_SIZE))
                            .text_color(cx.theme().muted_foreground)
                            .child(label)
                    })),
            )
            .child(div().flex_1().h_full().min_w_0().min_h_0().child(chart))
            .into_any_element()
    }

    fn render_bar(&self, series: &chart_data::BarSeries, cx: &App) -> AnyElement {
        let tick_margin = label_tick_margin(series.bars.len(), 10);
        let bar_color = cx.theme().chart_1;
        let chart = BarChart::new(series.bars.clone())
            .id(("result-bar-chart", self.result_id))
            .name(series.value_label.clone())
            .band(|b| b.label.clone())
            .value(|b| b.value)
            .value_axis(true)
            .grid(true)
            .tick_margin(tick_margin)
            .corner_radii(Corners {
                top_left: px(3.),
                top_right: px(3.),
                bottom_left: px(0.),
                bottom_right: px(0.),
            })
            .fill(move |_, _, _, _| bar_color);

        div()
            .id("result-chart-bar")
            .test_support()
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(chart)
            .into_any_element()
    }

    fn render_scatter(&self, series: &ScatterSeries, cx: &App) -> AnyElement {
        let plot = ScatterPlot::new(series.clone(), cx.theme().chart_1)
            .id(("result-scatter-chart", self.result_id));
        div()
            .id("result-chart-scatter")
            .test_support()
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(plot)
            .into_any_element()
    }

    fn render_histogram(&self, series: &HistogramSeries, cx: &App) -> AnyElement {
        let tick_margin = label_tick_margin(series.bins.len(), 8);
        let bar_color = cx.theme().chart_2;
        let chart = BarChart::new(series.bins.clone())
            .id(("result-histogram-chart", self.result_id))
            .name("Rows")
            .band(|b| b.label.clone())
            .value(|b| b.count as f64)
            .value_axis(true)
            .grid(true)
            .tick_margin(tick_margin)
            .corner_radii(Corners {
                top_left: px(2.),
                top_right: px(2.),
                bottom_left: px(0.),
                bottom_right: px(0.),
            })
            .fill(move |_, _, _, _| bar_color);

        div()
            .id("result-chart-histogram")
            .test_support()
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(chart)
            .into_any_element()
    }
}

impl Render for ResultChartView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("result-chart-view")
            .test_support()
            .role(Role::Region)
            .aria_label("Result chart")
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .child(self.render_controls(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .p_4()
                    .child(self.render_canvas(cx)),
            )
    }
}

/// Stride for X-axis labels so categories stay legible without overlapping.
fn label_tick_margin(count: usize, max_labels: usize) -> usize {
    if count <= max_labels || max_labels == 0 {
        1
    } else {
        count.div_ceil(max_labels)
    }
}

/// Interactive 2D scatter plot built directly on GPUI Kit's `Plot` trait.
#[derive(IntoPlot)]
struct ScatterPlot {
    series: ScatterSeries,
    color: Hsla,
    id: Option<ElementId>,
    hover_focus: f32,
}

const SCATTER_LEFT_GAP: f32 = 46.;
const SCATTER_TOP_PAD: f32 = 10.;
const SCATTER_RIGHT_PAD: f32 = 12.;
const SCATTER_POINT_RADIUS: f32 = 3.5;
const SCATTER_HIT_RADIUS_SQ: f32 = 24. * 24.;

impl ScatterPlot {
    fn new(series: ScatterSeries, color: Hsla) -> Self {
        Self {
            series,
            color,
            id: None,
            hover_focus: 1.0,
        }
    }

    fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    fn scales(&self, bounds: Bounds<Pixels>) -> (ScaleLinear<f64>, ScaleLinear<f64>, f32, f32) {
        let width = bounds.size.width.as_f32();
        let height = bounds.size.height.as_f32();
        let plot_right = (width - SCATTER_RIGHT_PAD).max(SCATTER_LEFT_GAP + 1.);
        let plot_bottom = (height - AXIS_GAP).max(SCATTER_TOP_PAD + 1.);
        let x = ScaleLinear::new(
            vec![self.series.x_min, self.series.x_max],
            vec![SCATTER_LEFT_GAP, plot_right],
        );
        let y = ScaleLinear::new(
            vec![self.series.y_min, self.series.y_max],
            vec![plot_bottom, SCATTER_TOP_PAD],
        );
        (x, y, plot_right, plot_bottom)
    }

    fn point_pos(
        point_data: &ScatterPoint,
        x_scale: &ScaleLinear<f64>,
        y_scale: &ScaleLinear<f64>,
    ) -> Option<(f32, f32)> {
        Some((x_scale.tick(&point_data.x)?, y_scale.tick(&point_data.y)?))
    }
}

impl Plot for ScatterPlot {
    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let (x_scale, y_scale, plot_right, plot_bottom) = self.scales(bounds);
        let plot_bounds = Bounds {
            origin: bounds.origin + point(px(SCATTER_LEFT_GAP), px(0.)),
            size: size(px((plot_right - SCATTER_LEFT_GAP).max(0.)), px(plot_bottom)),
        };

        let steps = 4usize;
        let x_ticks: Vec<f32> = (0..=steps)
            .map(|i| SCATTER_LEFT_GAP + (plot_right - SCATTER_LEFT_GAP) * (i as f32 / steps as f32))
            .collect();
        let y_ticks: Vec<f32> = (0..=steps)
            .map(|i| SCATTER_TOP_PAD + (plot_bottom - SCATTER_TOP_PAD) * (i as f32 / steps as f32))
            .collect();

        // Dashed grid inside the plot region.
        Grid::new()
            .y(y_ticks[..steps].to_vec())
            .x((1..=steps)
                .map(|i| (plot_right - SCATTER_LEFT_GAP) * (i as f32 / steps as f32))
                .collect())
            .stroke(cx.theme().border)
            .dash_array(&[px(4.), px(2.)])
            .paint(&plot_bounds, window);

        // X axis + tick labels.
        let x_labels = x_ticks.iter().enumerate().map(|(i, &tick)| {
            let value = self.series.x_min
                + (self.series.x_max - self.series.x_min) * (i as f64 / steps as f64);
            let align = match i {
                0 => TextAlign::Left,
                n if n == steps => TextAlign::Right,
                _ => TextAlign::Center,
            };
            AxisText::new(
                chart_data::format_compact_number(value),
                px(tick),
                cx.theme().muted_foreground,
            )
            .align(align)
        });
        PlotAxis::new()
            .stroke(cx.theme().border)
            .x(px(plot_bottom))
            .x_label(x_labels)
            .paint(&bounds, window, cx);

        // Y axis line + tick labels.
        let y_labels = y_ticks.iter().enumerate().map(|(i, &tick)| {
            let value = self.series.y_max
                - (self.series.y_max - self.series.y_min) * (i as f64 / steps as f64);
            AxisText::new(
                chart_data::format_compact_number(value),
                px(tick),
                cx.theme().muted_foreground,
            )
            .align(TextAlign::Right)
        });
        PlotAxis::new()
            .stroke(cx.theme().border)
            .x_axis(false)
            .y_axis(false)
            .y(px(SCATTER_LEFT_GAP - TEXT_GAP * 2.))
            .y_label(y_labels)
            .paint(&bounds, window, cx);

        // Paint data points as rounded quads (fast even for 4,000 points).
        let diameter = px(SCATTER_POINT_RADIUS * 2.);
        let radius = px(SCATTER_POINT_RADIUS);
        let dot_color = self.color.opacity(0.75);
        for p in &self.series.points {
            let Some((x, y)) = Self::point_pos(p, &x_scale, &y_scale) else {
                continue;
            };
            let center = bounds.origin + point(px(x), px(y));
            let quad_bounds = Bounds {
                origin: point(center.x - radius, center.y - radius),
                size: size(diameter, diameter),
            };
            window.paint_quad(fill(quad_bounds, dot_color).corner_radii(radius));
        }
    }

    fn id(&self) -> Option<ElementId> {
        self.id.clone()
    }

    fn tooltip_state(
        &self,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        _cx: &App,
    ) -> Option<TooltipState> {
        let (x_scale, y_scale, plot_right, plot_bottom) = self.scales(bounds);
        let px_x = position.x.as_f32();
        let px_y = position.y.as_f32();
        if px_x < SCATTER_LEFT_GAP
            || px_x > plot_right
            || px_y < SCATTER_TOP_PAD
            || px_y > plot_bottom
        {
            return None;
        }

        let mut best: Option<(usize, f32, f32, f32)> = None;
        for (ix, p) in self.series.points.iter().enumerate() {
            let Some((x, y)) = Self::point_pos(p, &x_scale, &y_scale) else {
                continue;
            };
            let dx = x - px_x;
            let dy = y - px_y;
            let dist_sq = dx * dx + dy * dy;
            if dist_sq <= SCATTER_HIT_RADIUS_SQ && best.is_none_or(|b| dist_sq < b.1) {
                best = Some((ix, dist_sq, x, y));
            }
        }
        let (ix, _, x, y) = best?;
        let pt = point(px(x), px(y));
        Some(TooltipState::new(ix, pt, vec![pt]))
    }

    fn hover(&mut self, hover: Option<&PlotHover>, _window: &mut Window, _cx: &mut App) {
        self.hover_focus = hover.map_or(0.0, PlotHover::focus);
    }

    fn tooltip(
        &self,
        state: &TooltipState,
        cursor: Point<Pixels>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let p = self.series.points.get(state.index)?;
        let (_, _, plot_right, plot_bottom) = self.scales(bounds);
        let dot = *state.dots.first()?;
        Some(
            Tooltip::new(cursor, bounds.size)
                .gap(px(8.))
                .cross_line(
                    CrossLine::new(dot)
                        .both()
                        .span(SCATTER_TOP_PAD, (plot_bottom - SCATTER_TOP_PAD).max(0.))
                        .h_span(SCATTER_LEFT_GAP, (plot_right - SCATTER_LEFT_GAP).max(0.)),
                )
                .dots(Some(
                    Dot::new(dot)
                        .size(px(8.))
                        .halo(px(18. * self.hover_focus))
                        .stroke(cx.theme().background)
                        .fill(self.color),
                ))
                .title(format!(
                    "Row {}",
                    crate::logs::group_digits(p.row_index + 1)
                ))
                .row(
                    self.color,
                    self.series.x_label.clone(),
                    chart_data::format_exact_number(p.x),
                )
                .row(
                    self.color,
                    self.series.y_label.clone(),
                    chart_data::format_exact_number(p.y),
                )
                .into_any_element(),
        )
    }
}
