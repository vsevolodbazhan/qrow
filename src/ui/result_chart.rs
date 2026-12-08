//! One-click lightweight charts (`Line`, `Bar`, `Scatter`, `Histogram`) rendered
//! directly inside a query result tab using GPUI Kit's `chart` and `plot`
//! primitives.

use super::*;
use crate::chart_data::{
    self, Aggregation, BinCount, ChartConfig, ChartDataset, ChartKind, ColumnRole, EmptyReason,
    HistogramSeries, LineSeries, ScatterPoint, ScatterSeries, SummaryKind, SummaryTag,
};
use crate::model::Column;
use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::component::{
    ActiveTheme as _, FocusableExt as _, Icon, IconName, IndexPath, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    chart::{BarChart, LineChart, VALUE_END_PAD, value_tick_positions},
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    plot::{
        AxisText, Grid, IntoPlot, Plot, PlotAxis,
        label::{TEXT_GAP, TEXT_SIZE},
        scale::{Scale, ScaleLinear},
        tooltip::{CrossLine, Dot, PlotHover, Tooltip, TooltipState},
        x_axis_gap,
    },
    popover::Popover,
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, Context, Corners, Element, ElementId, Entity,
    FocusHandle, Focusable, GlobalElementId, Hsla, InspectorElementId, IntoElement, LayoutId,
    Pixels, Point, Render, Role, SharedString, Subscription, TestSupportExt as _, TextAlign,
    Window, div, fill, point, px, size,
};

/// Sentinel label for the Bar chart Y picker when counting rows per category.
const ROW_COUNT_LABEL: &str = "Row count";

/// Unique identity for each option in the X and Y column pickers so duplicate
/// SQL column names and columns literally named `"Row count"` never collide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ColumnKey {
    RowCount,
    Column(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ColumnChoice {
    key: ColumnKey,
    label: SharedString,
}

impl SelectItem for ColumnChoice {
    type Value = ColumnKey;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.key
    }
}

/// The font of the axis labels of a chart. The size includes the UI scale.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ChartFont {
    pub(super) family: SharedString,
    pub(super) size: Pixels,
}

impl Default for ChartFont {
    fn default() -> Self {
        Self {
            family: crate::model::INTERFACE_FONT_FAMILY.into(),
            size: px(TEXT_SIZE),
        }
    }
}

/// Per-result-tab interactive chart view.
pub(super) struct ResultChartView {
    result_id: u64,
    table: Entity<TableState<Results>>,
    focus_handle: FocusHandle,
    config: ChartConfig,
    dataset: ChartDataset,
    /// Snapshot of columns from the last sync so schema/row changes rebuild the
    /// dataset and dropdowns only when needed.
    columns: Vec<Column>,
    roles: Vec<ColumnRole>,
    row_count: usize,
    /// Last `Results::data_revision` incorporated into `dataset`, so same-shape
    /// reruns while hidden or batched always rebuild fresh values.
    last_data_revision: u64,
    /// Last non-empty schema and config captured when a rerun clears the table,
    /// so user settings survive until `Event::Columns` arrives.
    preserved: Option<(Vec<Column>, ChartConfig)>,
    /// True when `config` was auto-detected before any rows arrived (so ISO
    /// temporal strings could not be sampled yet); cleared once rows arrive or
    /// the user picks any chart control manually.
    auto_detect_on_rows: bool,
    /// Whether this chart is currently shown instead of the result table.
    /// Hidden charts defer rebuilds until reopened so streaming queries do not
    /// re-aggregate rows offscreen.
    visible: bool,
    /// True when the table changed while `visible` was false.
    dirty: bool,
    /// Indices into `columns` backing the current X and Y pickers.
    x_options: Vec<usize>,
    /// `None` entry at index 0 in Bar mode represents "Row count".
    y_options: Vec<Option<usize>>,
    x_select: Entity<SelectState<SearchableVec<ColumnChoice>>>,
    y_select: Entity<SelectState<SearchableVec<ColumnChoice>>>,
    agg_select: Entity<SelectState<SearchableVec<String>>>,
    bins_select: Entity<SelectState<SearchableVec<String>>>,
    font: ChartFont,
    _subscriptions: Vec<Subscription>,
}

impl ResultChartView {
    pub(super) fn new(
        result_id: u64,
        table: Entity<TableState<Results>>,
        font: ChartFont,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (columns, roles, row_count, data_revision, config, dataset) = {
            let data = table.read(cx).delegate();
            let columns = data.columns.clone();
            let roles = chart_data::classify_columns(&columns, &data.rows);
            let config = ChartConfig::auto_detect(&columns, &data.rows);
            let dataset = chart_data::build_dataset(&columns, &data.rows, &config);
            (
                columns,
                roles,
                data.rows.len(),
                data.data_revision,
                config,
                dataset,
            )
        };
        let auto_detect_on_rows = !columns.is_empty() && row_count == 0;

        let x_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(Vec::<ColumnChoice>::new()),
                None,
                window,
                cx,
            )
            .searchable(true)
        });
        let y_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(Vec::<ColumnChoice>::new()),
                None,
                window,
                cx,
            )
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
                |this, _, event: &SelectEvent<SearchableVec<ColumnChoice>>, _, cx| {
                    if let SelectEvent::Confirm(Some(ColumnKey::Column(col))) = event
                        && *col < this.columns.len()
                    {
                        this.auto_detect_on_rows = false;
                        this.config.x_column = Some(*col);
                        this.rebuild_dataset(cx);
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(
                &y_select,
                window,
                |this, _, event: &SelectEvent<SearchableVec<ColumnChoice>>, window, cx| {
                    if let SelectEvent::Confirm(Some(key)) = event {
                        let col = match *key {
                            ColumnKey::RowCount => None,
                            ColumnKey::Column(ix) if ix < this.columns.len() => Some(ix),
                            ColumnKey::Column(_) => return,
                        };
                        this.auto_detect_on_rows = false;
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
                        this.auto_detect_on_rows = false;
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
                        this.auto_detect_on_rows = false;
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
            focus_handle: cx.focus_handle(),
            config,
            dataset,
            columns,
            roles,
            row_count,
            last_data_revision: data_revision,
            preserved: None,
            auto_detect_on_rows,
            visible: true,
            dirty: false,
            x_options: Vec::new(),
            y_options: Vec::new(),
            x_select,
            y_select,
            agg_select,
            bins_select,
            font,
            _subscriptions: subscriptions,
        };
        view.sync_pickers(window, cx);
        view
    }

    /// Use a new label font, for example after a change in Settings.
    pub(super) fn set_font(&mut self, font: ChartFont, cx: &mut Context<Self>) {
        if self.font != font {
            self.font = font;
            cx.notify();
        }
    }

    /// Update visibility when toggling between Chart and Table views. Reopening
    /// a dirty chart catches up from the latest table state immediately.
    pub(super) fn set_visible(
        &mut self,
        visible: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.visible = visible;
        if visible && self.dirty {
            self.dirty = false;
            self.sync_from_table(window, cx);
        }
    }

    /// Re-read the table when its revision, schema, or loaded row count changed.
    pub(super) fn sync_from_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            self.dirty = true;
            return;
        }
        let (columns_empty, data_revision, schema_changed, rows_changed) = {
            let data = self.table.read(cx).delegate();
            (
                data.columns.is_empty(),
                data.data_revision,
                data.columns != self.columns,
                data.rows.len() != self.row_count,
            )
        };
        let revision_changed = data_revision != self.last_data_revision;
        if !revision_changed && !schema_changed && !rows_changed {
            return;
        }
        self.last_data_revision = data_revision;

        // When a rerun clears the table, hold on to the last non-empty schema
        // and config so user settings survive until `Event::Columns` arrives.
        if columns_empty {
            if !self.columns.is_empty() {
                self.preserved = Some((std::mem::take(&mut self.columns), self.config.clone()));
            }
            self.roles.clear();
            self.row_count = 0;
            self.auto_detect_on_rows = false;
            self.dataset = ChartDataset::Empty(EmptyReason::NoRows);
            self.sync_pickers(window, cx);
            cx.notify();
            return;
        }

        let mut pickers_need_sync = schema_changed;
        {
            let data = self.table.read(cx).delegate();
            let new_roles = chart_data::classify_columns(&data.columns, &data.rows);
            if schema_changed {
                let previous = if self.columns.is_empty() {
                    self.preserved.take()
                } else {
                    Some((self.columns.clone(), self.config.clone()))
                };
                self.columns = data.columns.clone();
                self.row_count = data.rows.len();
                self.roles = new_roles;
                if let Some((prev_cols, prev_cfg)) = previous {
                    if prev_cols == self.columns {
                        // Identical schema: preserve every setting and index.
                        self.config = prev_cfg;
                        self.auto_detect_on_rows = false;
                    } else if let Some(x_ix) = prev_cfg
                        .x_column
                        .and_then(|c| remap_column(&prev_cols, c, &self.columns))
                    {
                        let mut reconciled = ChartConfig::auto_detect(&self.columns, &data.rows);
                        reconciled.kind = prev_cfg.kind;
                        reconciled.x_column = Some(x_ix);
                        reconciled.aggregation = prev_cfg.aggregation;
                        reconciled.bins = prev_cfg.bins;
                        reconciled.y_column = match prev_cfg.y_column {
                            Some(c) => remap_column(&prev_cols, c, &self.columns),
                            None => None,
                        };
                        reconciled.switch_kind(reconciled.kind, &self.columns, &data.rows);
                        self.config = reconciled;
                        self.auto_detect_on_rows = false;
                    } else {
                        self.config = ChartConfig::auto_detect(&self.columns, &data.rows);
                        self.auto_detect_on_rows = data.rows.is_empty();
                    }
                } else {
                    self.config = ChartConfig::auto_detect(&self.columns, &data.rows);
                    self.auto_detect_on_rows = data.rows.is_empty();
                }
            } else {
                let roles_changed = new_roles != self.roles;
                self.row_count = data.rows.len();
                self.roles = new_roles;
                if self.auto_detect_on_rows && self.row_count > 0 {
                    self.config = ChartConfig::auto_detect(&self.columns, &data.rows);
                    self.auto_detect_on_rows = false;
                    pickers_need_sync = true;
                } else if roles_changed {
                    pickers_need_sync = true;
                }
            }
            self.dataset = chart_data::build_dataset(&self.columns, &data.rows, &self.config);
        }
        if pickers_need_sync {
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
        self.auto_detect_on_rows = false;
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

    fn column_choice_label(&self, ix: usize) -> SharedString {
        let name = &self.columns[ix].name;
        let duplicate = self.columns.iter().filter(|c| c.name == *name).count() > 1;
        if duplicate {
            SharedString::from(format!("{name} (#{})", ix + 1))
        } else {
            SharedString::from(name.clone())
        }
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
        let x_items: Vec<ColumnChoice> = self
            .x_options
            .iter()
            .map(|&ix| ColumnChoice {
                key: ColumnKey::Column(ix),
                label: self.column_choice_label(ix),
            })
            .collect();
        let x_selected = self
            .config
            .x_column
            .and_then(|c| self.x_options.iter().position(|&ix| ix == c))
            .map(|row| IndexPath::default().row(row));
        self.x_select.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(x_items), window, cx);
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
        let y_items: Vec<ColumnChoice> = self
            .y_options
            .iter()
            .map(|opt| match opt {
                Some(ix) => {
                    let mut label = self.column_choice_label(*ix);
                    if self.config.kind == ChartKind::Bar && label.as_ref() == ROW_COUNT_LABEL {
                        label = SharedString::from(format!("{ROW_COUNT_LABEL} (column)"));
                    }
                    ColumnChoice {
                        key: ColumnKey::Column(*ix),
                        label,
                    }
                }
                None => ColumnChoice {
                    key: ColumnKey::RowCount,
                    label: SharedString::from(ROW_COUNT_LABEL),
                },
            })
            .collect();
        let y_selected = self
            .y_options
            .iter()
            .position(|opt| *opt == self.config.y_column)
            .map(|row| IndexPath::default().row(row));
        self.y_select.update(cx, |state, cx| {
            state.set_items(SearchableVec::new(y_items), window, cx);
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
        ChartControlsBar {
            frame: div().w_full().h_10().flex_shrink_0().into_any_element(),
            full: self.controls_row(ControlsTier::Full, cx),
            compact: self.controls_row(ControlsTier::Compact, cx),
            overflow: self.controls_row(ControlsTier::Overflow, cx),
        }
    }

    fn controls_row(&self, tier: ControlsTier, cx: &mut Context<Self>) -> AnyElement {
        let kind = self.config.kind;
        let show_y = matches!(kind, ChartKind::Line | ChartKind::Bar | ChartKind::Scatter);
        let show_agg = match &self.dataset {
            ChartDataset::Bar(_) => self.config.y_column.is_some(),
            ChartDataset::Line(series) => {
                series.aggregated || self.config.aggregation == Aggregation::Count
            }
            _ => kind == ChartKind::Bar && self.config.y_column.is_some(),
        };
        let show_bins = kind == ChartKind::Histogram;
        let summary = self.dataset.summary();
        let is_full = tier == ControlsTier::Full;
        let is_overflow = tier == ControlsTier::Overflow;

        let x_picker = Select::new(&self.x_select)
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
            .menu_width(px(220.))
            .accessibility_label(if kind == ChartKind::Histogram {
                "Histogram column"
            } else {
                "X axis column"
            });

        let kind_icon = |candidate: ChartKind| match candidate {
            ChartKind::Line => AssetIconName::ChartLine,
            ChartKind::Bar => AssetIconName::ChartColumn,
            ChartKind::Scatter => AssetIconName::ChartScatter,
            ChartKind::Histogram => AssetIconName::ChartBar,
        };

        let kind_controls: AnyElement = if is_overflow {
            let weak = cx.weak_entity();
            Button::new("chart-kind-menu")
                .small()
                .ghost()
                .icon(Icon::new(kind_icon(kind)))
                .tooltip(format!("Chart type: {}", kind.label()))
                .accessibility_label(format!("Chart type: {}", kind.label()))
                .dropdown_menu(move |menu, _, _| {
                    ChartKind::ALL.into_iter().fold(menu, |menu, candidate| {
                        let weak = weak.clone();
                        menu.item(
                            PopupMenuItem::new(format!("{} chart", candidate.label()))
                                .checked(kind == candidate)
                                .on_click(move |_, window, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.set_kind(candidate, window, cx)
                                    });
                                }),
                        )
                    })
                })
                .into_any_element()
        } else {
            h_flex()
                .id("result-chart-kinds")
                .flex_shrink_0()
                .gap_1()
                .children(ChartKind::ALL.into_iter().map(|candidate| {
                    let label = candidate.label();
                    Button::new(SharedString::from(format!("chart-kind-{}", candidate.id())))
                        .small()
                        .ghost()
                        .icon(Icon::new(kind_icon(candidate)))
                        .selected(kind == candidate)
                        .tooltip(format!("{label} chart"))
                        .accessibility_label(format!("{label} chart"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.set_kind(candidate, window, cx)
                        }))
                }))
                .into_any_element()
        };

        let result_id = self.result_id;
        h_flex()
            .id("result-chart-controls")
            .test_support()
            .w_full()
            .h_10()
            .flex_shrink_0()
            .when(is_overflow, |bar| bar.px_2().gap_1())
            .when(!is_overflow, |bar| bar.px_3().gap_2())
            .items_center()
            .overflow_hidden()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(kind_controls)
            .when(!is_overflow, |bar| {
                bar.child(div().w(px(1.)).h_4().flex_shrink_0().bg(cx.theme().border))
            })
            .child(match tier {
                ControlsTier::Full => div().w_40().flex_shrink_0().child(x_picker.w_full()),
                ControlsTier::Compact => div()
                    .flex_1()
                    .min_w(px(56.))
                    .max_w(px(160.))
                    .child(x_picker.w_full()),
                ControlsTier::Overflow => div()
                    .flex_1()
                    .min_w(px(44.))
                    .max_w(px(140.))
                    .child(x_picker.w_full()),
            })
            .when(show_y, |bar| {
                let y_picker = Select::new(&self.y_select)
                    .id("chart-y-select")
                    .small()
                    .focus_ring(false)
                    .title_prefix("Y: ")
                    .placeholder("Column")
                    .disabled(self.y_options.is_empty())
                    .menu_width(px(220.))
                    .accessibility_label("Y axis column");
                bar.child(match tier {
                    ControlsTier::Full => div().w_40().flex_shrink_0().child(y_picker.w_full()),
                    ControlsTier::Compact => div()
                        .flex_1()
                        .min_w(px(56.))
                        .max_w(px(160.))
                        .child(y_picker.w_full()),
                    ControlsTier::Overflow => div()
                        .flex_1()
                        .min_w(px(44.))
                        .max_w(px(140.))
                        .child(y_picker.w_full()),
                })
            })
            .when(show_agg, |bar| {
                let agg_picker = Select::new(&self.agg_select)
                    .id("chart-agg-select")
                    .small()
                    .focus_ring(false)
                    .menu_width(px(140.))
                    .accessibility_label("Aggregation");
                bar.child(match tier {
                    ControlsTier::Full => {
                        div().w(rems(7.)).flex_shrink_0().child(agg_picker.w_full())
                    }
                    ControlsTier::Compact => div()
                        .flex_shrink_1()
                        .min_w(px(54.))
                        .w(rems(6.5))
                        .max_w(rems(7.))
                        .child(agg_picker.w_full()),
                    ControlsTier::Overflow => div()
                        .flex_shrink_1()
                        .min_w(px(46.))
                        .w(rems(5.5))
                        .max_w(rems(6.5))
                        .child(agg_picker.w_full()),
                })
            })
            .when(show_bins, |bar| {
                let bins_picker = Select::new(&self.bins_select)
                    .id("chart-bins-select")
                    .small()
                    .focus_ring(false)
                    .menu_width(px(140.))
                    .accessibility_label("Bin count");
                bar.child(match tier {
                    ControlsTier::Full => div()
                        .w(rems(7.))
                        .flex_shrink_0()
                        .child(bins_picker.w_full()),
                    ControlsTier::Compact => div()
                        .flex_shrink_1()
                        .min_w(px(54.))
                        .w(rems(6.5))
                        .max_w(rems(7.))
                        .child(bins_picker.w_full()),
                    ControlsTier::Overflow => div()
                        .flex_shrink_1()
                        .min_w(px(46.))
                        .w(rems(5.5))
                        .max_w(rems(6.5))
                        .child(bins_picker.w_full()),
                })
            })
            .when(is_full && !summary.is_empty(), |bar| {
                bar.child(div().flex_1().min_w_0())
                    .child(summary_tags(&summary, cx))
            })
            .when(!is_full && !summary.is_empty(), |bar| {
                bar.child(
                    Popover::new(SharedString::from(format!(
                        "chart-summary-popover-{result_id}"
                    )))
                    .trigger(
                        Button::new("chart-summary-info")
                            .ghost()
                            .small()
                            .icon(IconName::Info)
                            .tooltip("Show chart details")
                            .accessibility_label("Show chart details"),
                    )
                    .content(move |_, _, cx| summary_details(&summary, cx).into_any_element()),
                )
            })
            .into_any_element()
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
            .label_font_size(self.font.size)
            .hover_dot(false)
            .when(show_dots, |chart| chart.dot());

        // LineChart draws 4 horizontal grid steps across its plot area without
        // a left Y-axis gutter; pair it with aligned Y-axis tick labels.
        h_flex()
            .id("result-chart-line")
            .test_support()
            .size_full()
            .min_h_0()
            .min_w_0()
            .gap_2()
            .child(y_axis_gutter(
                series.y_min,
                series.y_max,
                self.font.size,
                VALUE_END_PAD,
            ))
            .child(div().flex_1().h_full().min_w_0().min_h_0().child(chart))
            .into_any_element()
    }

    fn render_bar(&self, series: &chart_data::BarSeries, cx: &App) -> AnyElement {
        let tick_margin = label_tick_margin(series.bars.len(), 10);
        let bar_color = cx.theme().chart_1;
        let (y_min, y_max) = bar_value_domain(series.bars.iter().map(|b| b.value));
        let chart = BarChart::new(series.bars.clone())
            .id(("result-bar-chart", self.result_id))
            .name(series.value_label.clone())
            .band(|b| b.label.clone())
            .value(|b| b.value)
            .value_axis(false)
            .grid(true)
            .tick_margin(tick_margin)
            .label_font_size(self.font.size)
            .corner_radii(Corners {
                top_left: px(3.),
                top_right: px(3.),
                bottom_left: px(0.),
                bottom_right: px(0.),
            })
            .fill(move |_, _, _, _| bar_color);
        let end_pad = chart.value_end_padding();

        h_flex()
            .id("result-chart-bar")
            .test_support()
            .size_full()
            .min_h_0()
            .min_w_0()
            .gap_2()
            .child(y_axis_gutter(y_min, y_max, self.font.size, end_pad))
            .child(div().flex_1().h_full().min_w_0().min_h_0().child(chart))
            .into_any_element()
    }

    fn render_scatter(&self, series: &ScatterSeries, cx: &App) -> AnyElement {
        let plot = ScatterPlot::new(series.clone(), cx.theme().chart_1, self.font.size)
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
        let tick_margin = label_tick_margin(series.bins.len(), 6);
        let bar_color = cx.theme().chart_2;
        let (y_min, y_max) = bar_value_domain(series.bins.iter().map(|b| b.count as f64));
        let chart = BarChart::new(series.bins.clone())
            .id(("result-histogram-chart", self.result_id))
            .name("Rows")
            .band(|b| b.label.clone())
            .value(|b| b.count as f64)
            .value_axis(false)
            .grid(true)
            .tick_margin(tick_margin)
            .label_font_size(self.font.size)
            .corner_radii(Corners {
                top_left: px(2.),
                top_right: px(2.),
                bottom_left: px(0.),
                bottom_right: px(0.),
            })
            .fill(move |_, _, _, _| bar_color);
        let end_pad = chart.value_end_padding();

        h_flex()
            .id("result-chart-histogram")
            .test_support()
            .size_full()
            .min_h_0()
            .min_w_0()
            .gap_2()
            .child(y_axis_gutter(y_min, y_max, self.font.size, end_pad))
            .child(div().flex_1().h_full().min_w_0().min_h_0().child(chart))
            .into_any_element()
    }
}

impl Focusable for ResultChartView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ResultChartView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("result-chart-view")
            .test_support()
            .track_focus(&self.focus_handle)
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
                    .font_family(self.font.family.clone())
                    .child(self.render_canvas(cx)),
            )
    }
}

/// Remap a selected column index from `prev_cols` into `new_cols`. Matches on
/// `(name, data_type)` first so reordered duplicate aliases with distinct types
/// keep the right column, then falls back to name-only matching when unambiguous.
fn remap_column(prev_cols: &[Column], prev_ix: usize, new_cols: &[Column]) -> Option<usize> {
    let prev = prev_cols.get(prev_ix)?;
    let prev_typed_matches = prev_cols
        .iter()
        .filter(|c| c.name == prev.name && c.data_type == prev.data_type)
        .count();
    let typed_occurrence = prev_cols[..prev_ix]
        .iter()
        .filter(|c| c.name == prev.name && c.data_type == prev.data_type)
        .count();
    let new_typed_matches: Vec<usize> = new_cols
        .iter()
        .enumerate()
        .filter_map(|(ix, c)| (c.name == prev.name && c.data_type == prev.data_type).then_some(ix))
        .collect();
    if new_typed_matches.len() == 1 {
        return Some(new_typed_matches[0]);
    }
    if new_typed_matches.len() == prev_typed_matches && prev_typed_matches > 0 {
        return new_typed_matches.get(typed_occurrence).copied();
    }

    let prev_matches = prev_cols.iter().filter(|c| c.name == prev.name).count();
    let occurrence = prev_cols[..prev_ix]
        .iter()
        .filter(|c| c.name == prev.name)
        .count();
    let new_matches: Vec<usize> = new_cols
        .iter()
        .enumerate()
        .filter_map(|(ix, c)| (c.name == prev.name).then_some(ix))
        .collect();
    if new_matches.len() == 1 {
        return Some(new_matches[0]);
    }
    if new_matches.len() == prev_matches {
        return new_matches.get(occurrence).copied();
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ControlsTier {
    Full,
    Compact,
    Overflow,
}

/// The tooltip title and the details name of a chart summary tag.
fn summary_title(kind: SummaryKind) -> &'static str {
    match kind {
        SummaryKind::Rows => "Rows",
        SummaryKind::Sampled => "Sampled Points",
        SummaryKind::Categories => "Shown Categories",
        SummaryKind::Points => "Points",
        SummaryKind::Values => "Values",
        SummaryKind::Bins => "Bins",
        SummaryKind::Skipped => "Skipped Rows",
    }
}

fn summary_id(kind: SummaryKind) -> &'static str {
    match kind {
        SummaryKind::Rows => "chart-rows",
        SummaryKind::Sampled => "chart-sampled",
        SummaryKind::Categories => "chart-categories",
        SummaryKind::Points => "chart-points",
        SummaryKind::Values => "chart-values",
        SummaryKind::Bins => "chart-bins",
        SummaryKind::Skipped => "chart-skipped",
    }
}

/// The chart scope as count tags, like the counts of the Result toolbar.
fn summary_tags(summary: &[SummaryTag], cx: &App) -> impl IntoElement {
    h_flex()
        .id("result-chart-summary")
        .test_support()
        .role(Role::Group)
        .aria_label("Chart Details")
        .flex_shrink_0()
        .gap_2()
        .children(summary.iter().map(|tag| {
            let kind = tag.kind;
            div()
                .id(summary_id(tag.kind))
                .test_support()
                .role(Role::Label)
                .whitespace_nowrap()
                .aria_label(tag.label.clone())
                .tooltip(move |window, cx| {
                    StatusTooltip::new(summary_title(kind), "")
                        .when(kind == SummaryKind::Skipped, |tooltip| {
                            tooltip.detail("Rows with NULL or non-numeric values.")
                        })
                        .build(None, window, cx)
                })
                .child(
                    super::result_toolbar::ResultSummary::neutral_tag(cx).child(tag.label.clone()),
                )
        }))
}

/// The chart scope in the details popover: a name and a count on each row,
/// like the Result Details popover.
fn summary_details(summary: &[SummaryTag], cx: &App) -> impl IntoElement {
    v_flex()
        .id("chart-summary-popover-content")
        .test_support()
        .role(Role::Group)
        .aria_label("Chart Details")
        .gap_2()
        .text_sm()
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child("Chart Details"),
        )
        .children(summary.iter().map(|tag| {
            let name = summary_title(tag.kind);
            h_flex()
                .id(SharedString::from(format!(
                    "{}-detail",
                    summary_id(tag.kind)
                )))
                .test_support()
                .role(Role::Label)
                .aria_label(format!("{name}: {}", tag.value))
                .items_center()
                .justify_between()
                .gap_6()
                .child(name)
                .child(
                    super::result_toolbar::ResultSummary::neutral_tag(cx).child(tag.value.clone()),
                )
        }))
}

/// Chooses between the full chart controls bar (fixed-width pickers + inline
/// summary), compact bar (flex-shrinking pickers + summary info popover), and
/// overflow bar (chart-type dropdown + compact pickers + summary info popover)
/// using real measured widths so controls never clip even at ~298 px.
struct ChartControlsBar {
    frame: AnyElement,
    full: AnyElement,
    compact: AnyElement,
    overflow: AnyElement,
}

impl IntoElement for ChartControlsBar {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for ChartControlsBar {
    type RequestLayoutState = ();
    type PrepaintState = u8;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.frame.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> u8 {
        let max_space = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
        let min_space = size(AvailableSpace::MinContent, AvailableSpace::MaxContent);
        let mode = if self.full.layout_as_root(max_space, window, cx).width <= bounds.size.width {
            0
        } else if self.compact.layout_as_root(min_space, window, cx).width <= bounds.size.width {
            1
        } else {
            2
        };
        let row = match mode {
            0 => &mut self.full,
            1 => &mut self.compact,
            _ => &mut self.overflow,
        };
        row.layout_as_root(
            size(
                AvailableSpace::Definite(bounds.size.width),
                AvailableSpace::Definite(bounds.size.height),
            ),
            window,
            cx,
        );
        row.prepaint_at(bounds.origin, window, cx);
        mode
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        mode: &mut u8,
        window: &mut Window,
        cx: &mut App,
    ) {
        let row = match *mode {
            0 => &mut self.full,
            1 => &mut self.compact,
            _ => &mut self.overflow,
        };
        row.paint(window, cx);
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
    y_tick_labels: Vec<String>,
    x_tick_labels: Vec<String>,
    /// Paint every n-th X-axis label, so that the labels do not overlap.
    x_label_stride: usize,
    left_gap: f32,
    /// Size of the axis labels.
    font_size: f32,
}

const SCATTER_STEPS: usize = 4;
/// Space between the Y-axis labels and the plot. It matches the line and
/// bar charts: the label gap plus the 8 px gap after their Y-axis gutter.
const SCATTER_LABEL_GAP: f32 = TEXT_GAP + 8.;
const SCATTER_TOP_PAD: f32 = 10.;
const SCATTER_RIGHT_PAD: f32 = 12.;
const SCATTER_POINT_RADIUS: f32 = 3.5;
const SCATTER_HIT_RADIUS_SQ: f32 = 24. * 24.;

impl ScatterPlot {
    fn new(series: ScatterSeries, color: Hsla, font_size: Pixels) -> Self {
        let font_size = font_size.as_f32();
        let y_tick_labels =
            scatter_axis_tick_labels(series.y_min, series.y_max, SCATTER_STEPS, false);
        let x_tick_labels =
            scatter_axis_tick_labels(series.x_min, series.x_max, SCATTER_STEPS, true);
        let left_gap = scatter_left_gap_from_width(
            estimate_axis_labels_width(&y_tick_labels, font_size),
            None,
        );
        Self {
            series,
            color,
            id: None,
            hover_focus: 1.0,
            y_tick_labels,
            x_tick_labels,
            x_label_stride: 1,
            left_gap,
            font_size,
        }
    }

    fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    fn scales(
        &self,
        bounds: Bounds<Pixels>,
        left_gap: f32,
    ) -> (ScaleLinear<f64>, ScaleLinear<f64>, f32, f32) {
        let width = bounds.size.width.as_f32();
        let height = bounds.size.height.as_f32();
        let plot_right = (width - SCATTER_RIGHT_PAD).max(left_gap + 1.);
        let plot_bottom = (height - x_axis_gap(self.font_size)).max(SCATTER_TOP_PAD + 1.);
        // Map normalized `[0.0, 1.0]` coordinates onto pixels so extreme finite
        // spans such as `[-1e308, 1e308]` never overflow inside `ScaleLinear`.
        let x = ScaleLinear::new(vec![0.0, 1.0], vec![left_gap, plot_right]);
        let y = ScaleLinear::new(vec![0.0, 1.0], vec![plot_bottom, SCATTER_TOP_PAD]);
        (x, y, plot_right, plot_bottom)
    }

    /// The X position of each X-axis tick.
    fn x_ticks(&self, left_gap: f32, plot_right: f32) -> Vec<f32> {
        (0..=SCATTER_STEPS)
            .map(|i| left_gap + (plot_right - left_gap) * (i as f32 / SCATTER_STEPS as f32))
            .collect()
    }

    fn point_pos(
        &self,
        point_data: &ScatterPoint,
        x_scale: &ScaleLinear<f64>,
        y_scale: &ScaleLinear<f64>,
    ) -> Option<(f32, f32)> {
        let nx = normalize_domain(point_data.x, self.series.x_min, self.series.x_max);
        let ny = normalize_domain(point_data.y, self.series.y_min, self.series.y_max);
        Some((x_scale.tick(&nx)?, y_scale.tick(&ny)?))
    }
}

impl Plot for ScatterPlot {
    fn prepaint(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut App,
    ) -> Vec<AnyElement> {
        let style = window.text_style();
        let font_size = px(self.font_size);
        let measure = |label: &String| {
            let text = SharedString::from(label.clone());
            let run = style.to_run(text.len());
            window
                .text_system()
                .shape_line(text, font_size, &[run], None)
                .width
                .as_f32()
        };
        let measured_max_w = self
            .y_tick_labels
            .iter()
            .map(measure)
            .fold(0.0_f32, f32::max);
        let x_widths: Vec<f32> = self.x_tick_labels.iter().map(measure).collect();
        self.left_gap =
            scatter_left_gap_from_width(measured_max_w, Some(bounds.size.width.as_f32()));
        let (_, _, plot_right, _) = self.scales(bounds, self.left_gap);
        self.x_label_stride =
            scatter_x_label_stride(&self.x_ticks(self.left_gap, plot_right), &x_widths);
        vec![]
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let steps = SCATTER_STEPS;
        let left_gap = self.left_gap;

        let (x_scale, y_scale, plot_right, plot_bottom) = self.scales(bounds, left_gap);
        let plot_bounds = Bounds {
            origin: bounds.origin + point(px(left_gap), px(0.)),
            size: size(px((plot_right - left_gap).max(0.)), px(plot_bottom)),
        };

        let x_ticks = self.x_ticks(left_gap, plot_right);
        let y_ticks: Vec<f32> = (0..=steps)
            .map(|i| SCATTER_TOP_PAD + (plot_bottom - SCATTER_TOP_PAD) * (i as f32 / steps as f32))
            .collect();

        // Dashed grid inside the plot region.
        Grid::new()
            .y(y_ticks[..steps].to_vec())
            .x((1..=steps)
                .map(|i| (plot_right - left_gap) * (i as f32 / steps as f32))
                .collect())
            .stroke(cx.theme().border)
            .dash_array(&[px(4.), px(2.)])
            .paint(&plot_bounds, window);

        // X axis + tick labels. The axis spans the plot only, so its line
        // does not run under the lowest Y-axis label.
        let axis_bounds = Bounds {
            origin: plot_bounds.origin,
            size: size(plot_bounds.size.width, bounds.size.height),
        };
        let stride = self.x_label_stride;
        let x_labels = x_ticks
            .iter()
            .zip(self.x_tick_labels.iter().cloned())
            .enumerate()
            .filter(|(i, _)| i % stride == 0)
            .map(|(i, (&tick, label))| {
                let align = match i {
                    0 => TextAlign::Left,
                    n if n == steps => TextAlign::Right,
                    _ => TextAlign::Center,
                };
                AxisText::new(label, px(tick - left_gap), cx.theme().muted_foreground)
                    .font_size(px(self.font_size))
                    .align(align)
            });
        PlotAxis::new()
            .stroke(cx.theme().border)
            .x(px(plot_bottom))
            .x_label(x_labels)
            .paint(&axis_bounds, window, cx);

        // Y axis line + tick labels.
        let y_labels =
            y_ticks
                .iter()
                .zip(self.y_tick_labels.iter().cloned())
                .map(|(&tick, label)| {
                    AxisText::new(label, px(tick), cx.theme().muted_foreground)
                        .font_size(px(self.font_size))
                        .align(TextAlign::Right)
                });
        PlotAxis::new()
            .stroke(cx.theme().border)
            .x_axis(false)
            .y_axis(false)
            .y(px(left_gap - SCATTER_LABEL_GAP))
            .y_label(y_labels)
            .paint(&bounds, window, cx);

        // Paint data points as rounded quads (fast even for 4,000 points).
        let diameter = px(SCATTER_POINT_RADIUS * 2.);
        let radius = px(SCATTER_POINT_RADIUS);
        let dot_color = self.color.opacity(0.75);
        for p in &self.series.points {
            let Some((x, y)) = self.point_pos(p, &x_scale, &y_scale) else {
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
        let left_gap = self.left_gap;
        let (x_scale, y_scale, plot_right, plot_bottom) = self.scales(bounds, left_gap);
        let px_x = position.x.as_f32();
        let px_y = position.y.as_f32();
        if px_x < left_gap || px_x > plot_right || px_y < SCATTER_TOP_PAD || px_y > plot_bottom {
            return None;
        }

        let mut best: Option<(usize, f32, f32, f32)> = None;
        for (ix, p) in self.series.points.iter().enumerate() {
            let Some((x, y)) = self.point_pos(p, &x_scale, &y_scale) else {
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
        let left_gap = self.left_gap;
        let (_, _, plot_right, plot_bottom) = self.scales(bounds, left_gap);
        let dot = *state.dots.first()?;
        Some(
            Tooltip::new(cursor, bounds.size)
                .gap(px(8.))
                .cross_line(
                    CrossLine::new(dot)
                        .both()
                        .span(SCATTER_TOP_PAD, (plot_bottom - SCATTER_TOP_PAD).max(0.))
                        .h_span(left_gap, (plot_right - left_gap).max(0.)),
                )
                .dots(Some(
                    Dot::new(dot)
                        .size(px(8.))
                        .halo(px(18. * self.hover_focus))
                        .marker(false)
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

/// Compute the zero-inclusive value domain used by `BarChart` in `f64` so
/// Y-axis labels stay accurate for fractional values (`0.04`) and large values
/// (`1e40`) without narrowing through `f32`.
fn bar_value_domain(values: impl Iterator<Item = f64>) -> (f64, f64) {
    values.fold((0.0_f64, 0.0_f64), |(lo, hi), v| (lo.min(v), hi.max(v)))
}

/// Format the 5 descending Y-axis tick labels (`i = 0..=4`) in `f64` using
/// overflow-safe interpolation and compact numeric formatting.
fn y_axis_tick_labels(y_min: f64, y_max: f64) -> [String; 5] {
    std::array::from_fn(|i| {
        let frac = i as f64 / 4.0;
        let value = lerp_finite(y_max, y_min, frac);
        chart_data::format_compact_number(value)
    })
}

/// Format `steps + 1` scatter axis tick labels sized from the tick interval so
/// narrow ranges (e.g. `100.10–100.20`, coordinates, or epoch timestamps) keep
/// distinct, readable labels.
fn scatter_axis_tick_labels(min: f64, max: f64, steps: usize, ascending: bool) -> Vec<String> {
    let n = steps as f64;
    let span = max - min;
    let step = if span.is_finite() {
        span / n
    } else {
        max / n - min / n
    };
    (0..=steps)
        .map(|i| {
            let frac = i as f64 / n;
            let value = if ascending {
                lerp_finite(min, max, frac)
            } else {
                lerp_finite(max, min, frac)
            };
            chart_data::format_axis_tick(value, step)
        })
        .collect()
}

/// Conservative width estimate for Y-axis tick labels at `font_size` before
/// `paint` measures exact font metrics.
fn estimate_axis_labels_width(labels: &[String], font_size: f32) -> f32 {
    labels
        .iter()
        .map(|label| label.chars().count() as f32 * (font_size * 0.62))
        .fold(0.0_f32, f32::max)
}

/// Reserve enough left gutter for the widest Y-axis tick label without
/// starving the plot area on narrow panes.
fn scatter_left_gap_from_width(max_label_width: f32, total_width: Option<f32>) -> f32 {
    let needed = max_label_width.ceil() + SCATTER_LABEL_GAP;
    match total_width {
        Some(w) if w.is_finite() && w > 0.0 => needed.min(w * 0.45),
        _ => needed,
    }
}

/// Y-axis gutter paired with `LineChart` and `BarChart`. It is as wide as
/// its widest label in the chart font, plus the gap to the plot, so short
/// labels keep the plot wide and long or large labels do not clip. `end_pad`
/// is the space the chart keeps above its highest tick.
fn y_axis_gutter(y_min: f64, y_max: f64, font_size: Pixels, end_pad: f32) -> impl IntoElement {
    let labels = y_axis_tick_labels(y_min, y_max);
    // Hidden copies of the labels with no height set the gutter width, so
    // the layout measures them in the font the labels paint with.
    let sizer = v_flex()
        .h_0()
        .overflow_hidden()
        .invisible()
        .pr(px(TEXT_GAP))
        .text_size(font_size)
        .children(
            labels
                .iter()
                .map(|label| div().whitespace_nowrap().child(label.clone())),
        );
    div()
        .id("result-chart-y-axis")
        .test_support()
        .relative()
        .h_full()
        .flex_shrink_0()
        .child(sizer)
        .child(div().absolute().inset_0().child(YAxisLabels {
            labels,
            font_size: font_size.as_f32(),
            end_pad,
        }))
}

/// The Y-axis tick labels of a `LineChart` or a `BarChart`. Each label is
/// centered on a tick of the chart's grid: the charts divide the space
/// between `end_pad` and the X axis into four equal steps.
#[derive(IntoPlot)]
struct YAxisLabels {
    labels: [String; 5],
    font_size: f32,
    end_pad: f32,
}

impl YAxisLabels {
    /// The Y position of each tick, from the highest value down. These are
    /// the grid lines of the chart.
    fn ticks(&self, height: f32) -> Vec<f32> {
        let bottom = (height - x_axis_gap(self.font_size)).max(self.end_pad);
        value_tick_positions(self.end_pad, bottom, 4)
    }
}

impl Plot for YAxisLabels {
    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let ticks = self.ticks(bounds.size.height.as_f32());
        let stride = y_label_stride(ticks[1] - ticks[0], self.font_size);
        let color = cx.theme().muted_foreground;
        let font_size = px(self.font_size);
        let labels = ticks
            .into_iter()
            .zip(self.labels.iter().cloned())
            .enumerate()
            .filter(|(i, _)| i % stride == 0)
            .map(|(_, (tick, label))| {
                AxisText::new(label, px(tick), color)
                    .font_size(font_size)
                    .align(TextAlign::Right)
            });
        PlotAxis::new()
            .x_axis(false)
            .y_axis(false)
            .y(bounds.size.width - px(TEXT_GAP))
            .y_label(labels)
            .paint(&bounds, window, cx);
    }
}

/// Show every label, every second label, only the first and the last, or
/// only the first, so that labels `font_size` high at ticks `step` apart do
/// not overlap.
fn y_label_stride(step: f32, font_size: f32) -> usize {
    let needed = font_size + TEXT_GAP * 2.;
    [1, 2, 4]
        .into_iter()
        .find(|&stride| step * stride as f32 >= needed)
        .unwrap_or(5)
}

/// The stride of the scatter X-axis labels: show every label, every second
/// label, only the first and the last, or only the first, so that labels keep
/// `LABEL_GAP` between them. The first label starts at its tick, the last
/// ends at its tick, and the others are centered on their ticks.
fn scatter_x_label_stride(ticks: &[f32], widths: &[f32]) -> usize {
    const LABEL_GAP: f32 = 8.;
    let last = ticks.len().saturating_sub(1);
    let span = |i: usize| match i {
        0 => (ticks[i], ticks[i] + widths[i]),
        i if i == last => (ticks[i] - widths[i], ticks[i]),
        _ => (ticks[i] - widths[i] / 2., ticks[i] + widths[i] / 2.),
    };
    let fits = |stride: usize| {
        let kept: Vec<usize> = (0..=last).filter(|i| i % stride == 0).collect();
        kept.windows(2)
            .all(|pair| span(pair[0]).1 + LABEL_GAP <= span(pair[1]).0)
    };
    [1, 2, last.max(1)]
        .into_iter()
        .find(|&s| fits(s))
        .unwrap_or(last + 1)
}

/// Overflow-safe linear interpolation between `a` (`t = 0`) and `b` (`t = 1`).
fn lerp_finite(a: f64, b: f64, t: f64) -> f64 {
    if t == 0.0 {
        a
    } else if t == 1.0 {
        b
    } else {
        a * (1.0 - t) + b * t
    }
}

/// Normalize `v` within `[min, max]` to `[0.0, 1.0]` without overflowing when
/// `max - min` exceeds `f64::MAX` (e.g. `[-1e308, 1e308]`).
fn normalize_domain(v: f64, min: f64, max: f64) -> f64 {
    let span = max - min;
    if span.is_finite() {
        if span == 0.0 { 0.5 } else { (v - min) / span }
    } else {
        let half_span = max * 0.5 - min * 0.5;
        if half_span == 0.0 {
            0.5
        } else {
            (v * 0.5 - min * 0.5) / half_span
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        SCATTER_LABEL_GAP, YAxisLabels, bar_value_domain, estimate_axis_labels_width, lerp_finite,
        normalize_domain, remap_column, scatter_axis_tick_labels, scatter_left_gap_from_width,
        scatter_x_label_stride, y_axis_tick_labels, y_label_stride,
    };
    use crate::model::Column;
    use gpui_kit::component::plot::{X_LABEL_GAP, label::TEXT_SIZE, x_axis_gap};
    use gpui_kit::px;

    fn col(name: &str, data_type: &str) -> Column {
        Column {
            name: name.into(),
            data_type: data_type.into(),
        }
    }

    #[test]
    fn remap_column_prefers_matching_type_when_duplicates_swap() {
        let prev = vec![col("item", "varchar"), col("item", "integer")];
        let swapped = vec![col("item", "integer"), col("item", "varchar")];
        assert_eq!(remap_column(&prev, 0, &swapped), Some(1));
        assert_eq!(remap_column(&prev, 1, &swapped), Some(0));

        // Same-type duplicates preserve occurrence when an unrelated column is added.
        let same_type_prev = vec![col("v", "double"), col("v", "double")];
        let same_type_next = vec![
            col("v", "double"),
            col("v", "double"),
            col("extra", "varchar"),
        ];
        assert_eq!(remap_column(&same_type_prev, 1, &same_type_next), Some(1));
    }

    #[test]
    fn extreme_scatter_and_line_interpolation_stays_finite() {
        assert_eq!(lerp_finite(-1e308, 1e308, 0.0), -1e308);
        assert_eq!(lerp_finite(-1e308, 1e308, 0.5), 0.0);
        assert_eq!(lerp_finite(-1e308, 1e308, 1.0), 1e308);
        assert_eq!(normalize_domain(-1e308, -1e308, 1e308), 0.0);
        assert_eq!(normalize_domain(0.0, -1e308, 1e308), 0.5);
        assert_eq!(normalize_domain(1e308, -1e308, 1e308), 1.0);

        // Bar Y-axis ticks remain distinct for fractional values (`0.04`, `0.002`)
        // and finite for values beyond `f32::MAX` (`1e40`).
        let (lo, hi) = bar_value_domain([0.04, 0.02].into_iter());
        assert_eq!(
            y_axis_tick_labels(lo, hi),
            ["0.04", "0.03", "0.02", "0.01", "0"]
        );
        let (lo, hi) = bar_value_domain([0.002].into_iter());
        assert_eq!(
            y_axis_tick_labels(lo, hi),
            ["0.002", "0.0015", "0.001", "5e-4", "0"]
        );
        let (lo, hi) = bar_value_domain([1e40].into_iter());
        let extreme_ticks = y_axis_tick_labels(lo, hi);
        assert_eq!(extreme_ticks[0], "1e40");
        assert_eq!(extreme_ticks[4], "0");
        assert!(extreme_ticks.iter().all(|t| !t.contains("NaN")));

        // Scatter axis ticks distinguish narrow ranges at larger magnitudes.
        let narrow = scatter_axis_tick_labels(100.095, 100.205, 4, true);
        let unique: std::collections::HashSet<&str> = narrow.iter().map(String::as_str).collect();
        assert_eq!(
            unique.len(),
            5,
            "expected 5 distinct ticks, got: {narrow:?}"
        );
        assert_eq!(narrow[0], "100.095");
        assert_eq!(narrow[4], "100.205");

        let coords = scatter_axis_tick_labels(55.7495, 55.7605, 4, false);
        let unique_coords: std::collections::HashSet<&str> =
            coords.iter().map(String::as_str).collect();
        assert_eq!(
            unique_coords.len(),
            5,
            "expected 5 distinct coordinate ticks, got: {coords:?}"
        );

        let epochs = scatter_axis_tick_labels(1_699_999_820.0, 1_700_003_780.0, 4, true);
        let unique_epochs: std::collections::HashSet<&str> =
            epochs.iter().map(String::as_str).collect();
        assert_eq!(
            unique_epochs.len(),
            5,
            "expected 5 distinct epoch ticks, got: {epochs:?}"
        );

        // The scatter left gap follows the widest Y label: long epoch-second
        // labels widen it so leading digits are never clipped, and short
        // labels keep it narrow.
        let epoch_gap =
            scatter_left_gap_from_width(estimate_axis_labels_width(&epochs, TEXT_SIZE), Some(800.));
        assert!(
            epoch_gap > 75.0,
            "expected wider gap for epoch labels, got {epoch_gap}"
        );
        assert_eq!(
            scatter_left_gap_from_width(20., Some(800.)),
            20. + SCATTER_LABEL_GAP
        );
        assert_eq!(scatter_left_gap_from_width(500., Some(800.)), 800. * 0.45);

        // Epoch-microsecond scientific ticks keep 5 distinct labels.
        let micros =
            scatter_axis_tick_labels(1_700_000_000_000_000.0, 1_700_000_000_001_000.0, 4, true);
        let unique_micros: std::collections::HashSet<&str> =
            micros.iter().map(String::as_str).collect();
        assert_eq!(
            unique_micros.len(),
            5,
            "expected 5 distinct microsecond ticks, got: {micros:?}"
        );
    }

    #[test]
    fn axis_space_follows_the_label_font_size() {
        // The band below the X axis holds the gap above the labels and the
        // labels, at every size, and is not less than the vendor default.
        for size in [TEXT_SIZE, 12., 16., 24., 32.] {
            assert!(x_axis_gap(size) >= X_LABEL_GAP + size);
            assert!(x_axis_gap(size) >= gpui_kit::component::plot::AXIS_GAP);
        }
        assert!(x_axis_gap(16.) > x_axis_gap(12.));
    }

    #[test]
    fn y_axis_labels_sit_on_the_chart_ticks() {
        use gpui_kit::component::chart::{VALUE_END_PAD, value_tick_positions};
        for font_size in [TEXT_SIZE, 16., 32.] {
            let labels = YAxisLabels {
                labels: y_axis_tick_labels(0.0, 100.0),
                font_size,
                end_pad: VALUE_END_PAD,
            };
            let ticks = labels.ticks(300.);
            assert_eq!(
                ticks,
                value_tick_positions(VALUE_END_PAD, 300. - x_axis_gap(font_size), 4)
            );
            // The highest tick is at the far end of the chart's value scale and
            // the lowest is on the X axis, as in `LineChart` and `BarChart`.
            assert_eq!(ticks[0], VALUE_END_PAD);
            assert_eq!(ticks[4], 300. - x_axis_gap(font_size));
            assert!((ticks[2] - (ticks[0] + ticks[4]) / 2.).abs() < 0.01);
        }
    }

    #[test]
    fn crowded_y_axis_labels_thin_out() {
        assert_eq!(y_label_stride(40., 10.), 1);
        assert_eq!(y_label_stride(40., 32.), 1);
        assert_eq!(y_label_stride(20., 32.), 2);
        assert_eq!(y_label_stride(10., 32.), 4);
        // When even the first and the last labels overlap, only one shows.
        assert_eq!(y_label_stride(4.5, 32.), 5);
        let kept = (0..5).filter(|i| i % y_label_stride(4.5, 32.) == 0).count();
        assert_eq!(kept, 1);
    }

    #[test]
    fn crowded_scatter_x_labels_thin_out() {
        let ticks = [0., 150., 300., 450., 600.];
        assert_eq!(scatter_x_label_stride(&ticks, &[60.; 5]), 1);
        assert_eq!(scatter_x_label_stride(&ticks, &[140.; 5]), 2);
        assert_eq!(scatter_x_label_stride(&ticks, &[290.; 5]), 4);
        // Two labels wider than half the axis cannot both show.
        let short = [0., 75., 150., 225., 300.];
        assert_eq!(scatter_x_label_stride(&short, &[180.; 5]), 5);
    }

    #[test]
    fn bar_chart_keeps_room_for_labels_above_the_zero_line() {
        use gpui_kit::component::chart::{BarChart, VALUE_END_PAD};
        let chart = |values: &[f64], size: f32| {
            BarChart::new(values.to_vec())
                .band(|v| format!("{v}"))
                .value(|v| *v)
                .label_font_size(px(size))
                .value_end_padding()
        };
        // Positive bars put every label below the zero line.
        assert_eq!(chart(&[1., 2.], 32.), VALUE_END_PAD);
        // A negative bar puts its label above the zero line, so the chart
        // keeps the gap and the label above the plot.
        assert_eq!(chart(&[-1., -2.], 32.), x_axis_gap(32.));
        assert!(chart(&[-1., 2.], TEXT_SIZE) >= X_LABEL_GAP + TEXT_SIZE);
    }

    #[gpui_kit::test]
    fn negative_bar_labels_do_not_open_the_tooltip(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::chart::BarChart;
        use gpui_kit::component::plot::Plot as _;
        use gpui_kit::{Bounds, point, size};

        let chart = BarChart::new(vec![-5.0_f64])
            .band(|v| format!("{v}"))
            .value(|v| *v)
            .label_font_size(px(32.));
        let bounds = Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(600.), px(300.)),
        };
        let pad = chart.value_end_padding();
        cx.update(|cx| {
            // The category label of the bar is in the band above the zero line.
            assert!(
                chart
                    .tooltip_state(point(px(300.), px(pad / 2.)), bounds, cx)
                    .is_none()
            );
            // The bar itself opens the tooltip.
            assert!(
                chart
                    .tooltip_state(point(px(300.), px(pad + 40.)), bounds, cx)
                    .is_some()
            );
        });
    }

    #[gpui_kit::test]
    fn scatter_x_labels_thin_out_at_large_font_sizes(cx: &mut gpui_kit::TestAppContext) {
        use super::ScatterPlot;
        use crate::chart_data::{ScatterPoint, ScatterSeries};
        use gpui_kit::component::plot::Plot as _;
        use gpui_kit::{Bounds, Hsla, point, size};

        let series = ScatterSeries {
            points: vec![ScatterPoint {
                x: 1_700_000_000.0,
                y: 1.0,
                row_index: 0,
            }],
            x_label: "ts".into(),
            y_label: "y".into(),
            x_min: 1_700_000_000.0,
            x_max: 1_700_100_000.0,
            y_min: 0.0,
            y_max: 1.0,
            total_rows: 1,
            valid_points: 1,
            null_rows: 0,
            sampled: false,
        };
        let bounds = Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(600.), px(300.)),
        };
        let (_, window_cx) = cx.add_window_view(|_, _| gpui_kit::Empty);
        window_cx.update(|window, cx| {
            let mut small = ScatterPlot::new(series.clone(), Hsla::black(), px(TEXT_SIZE));
            let _ = small.prepaint(bounds, window, cx);
            assert_eq!(small.x_label_stride, 1);
            let mut large = ScatterPlot::new(series, Hsla::black(), px(32.));
            let _ = large.prepaint(bounds, window, cx);
            assert!(large.x_label_stride > 1, "labels overlap at 32 px");
        });
    }

    #[gpui_kit::test]
    fn scatter_prepaint_aligns_hover_hit_testing_with_painted_points_on_narrow_panes(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::ScatterPlot;
        use crate::chart_data::{ScatterPoint, ScatterSeries};
        use gpui_kit::component::plot::Plot as _;
        use gpui_kit::{Bounds, Hsla, point, size};

        let series = ScatterSeries {
            points: vec![
                ScatterPoint {
                    x: 10.0,
                    y: 1_700_000_000_000_000.0,
                    row_index: 0,
                },
                ScatterPoint {
                    x: 20.0,
                    y: 1_700_000_000_001_000.0,
                    row_index: 1,
                },
            ],
            x_label: "x".into(),
            y_label: "ts_us".into(),
            x_min: 10.0,
            x_max: 20.0,
            y_min: 1_700_000_000_000_000.0,
            y_max: 1_700_000_000_001_000.0,
            total_rows: 2,
            valid_points: 2,
            null_rows: 0,
            sampled: false,
        };
        let mut plot = ScatterPlot::new(series, Hsla::black(), px(10.));
        // Narrow 220 px plot forces `left_gap` clamping (`220 * 0.45 = 99 px`),
        // which is much smaller than the uncapped ~128 px estimate from `new`.
        let bounds = Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(220.), px(200.)),
        };
        let (_, window_cx) = cx.add_window_view(|_, _| gpui_kit::Empty);
        window_cx.update(|window, cx| {
            let _ = plot.prepaint(bounds, window, cx);
            assert!(
                plot.left_gap <= 99.0 + 0.01,
                "expected prepaint to clamp left_gap to 45% of 220px, got {}",
                plot.left_gap
            );
            let (x_scale, y_scale, _, _) = plot.scales(bounds, plot.left_gap);
            let (pt_x, pt_y) = plot
                .point_pos(&plot.series.points[0], &x_scale, &y_scale)
                .unwrap();
            let hit = plot
                .tooltip_state(point(px(pt_x), px(pt_y)), bounds, cx)
                .expect("hovering directly over leftmost painted point must hit");
            assert_eq!(hit.index, 0);
            assert!((hit.dots[0].x.as_f32() - pt_x).abs() < 0.01);
            assert!((hit.dots[0].y.as_f32() - pt_y).abs() < 0.01);
        });
    }
}
