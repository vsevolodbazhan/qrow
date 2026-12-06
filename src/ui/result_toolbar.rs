use super::*;
use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::component::{Icon, Selectable, h_flex, popover::Popover, tag::Tag, v_flex};

const VISIBLE_ROWS: &str = "Visible Rows";
const LOADED_ROWS: &str = "Loaded Rows";
const COLUMNS: &str = "Columns";
const QUERY_DURATION: &str = "Query Duration";

pub(super) struct ResultSummary {
    range: String,
    loaded: usize,
    columns: usize,
    elapsed: Option<String>,
    chart_open: bool,
}

impl ResultSummary {
    fn new(tab: &Tab, cx: &App) -> Self {
        let result = tab.shown_result();
        let data = result.table.read(cx).delegate();
        let range = data.pagination.range(data.rows.len());
        Self {
            range: if range.is_empty() {
                "0 rows".into()
            } else {
                format!(
                    "Rows {}–{}",
                    crate::logs::group_digits(range.start + 1),
                    crate::logs::group_digits(range.end)
                )
            },
            loaded: data.rows.len(),
            columns: data.columns.len(),
            elapsed: result
                .elapsed
                .map(|elapsed| format!("{:.2} s", elapsed.as_secs_f64())),
            chart_open: result.chart_open,
        }
    }

    fn tags(&self, compact: bool, cx: &App) -> impl IntoElement {
        let loaded_label = format!("{} loaded", crate::logs::group_digits(self.loaded));
        h_flex()
            .id("result-count")
            .test_support()
            .flex_shrink_0()
            .gap_2()
            .when(!self.chart_open, |row| {
                row.child(Self::tag(
                    "result-range",
                    &self.range,
                    &self.range,
                    VISIBLE_ROWS,
                    cx,
                ))
            })
            .when(!compact || self.chart_open, |row| {
                row.child(Self::tag(
                    "result-loaded",
                    &loaded_label,
                    &loaded_label,
                    LOADED_ROWS,
                    cx,
                ))
            })
            .when(!compact, |row| {
                row.child(Self::tag(
                    "result-columns",
                    &self.columns_label(),
                    &self.columns_label(),
                    COLUMNS,
                    cx,
                ))
                .when_some(self.elapsed.as_ref(), |row, elapsed| {
                    row.child(Self::tag(
                        "result-elapsed",
                        elapsed,
                        &format!("Elapsed: {elapsed}"),
                        QUERY_DURATION,
                        cx,
                    ))
                })
            })
    }

    fn columns_label(&self) -> String {
        format!(
            "{} {}",
            crate::logs::group_digits(self.columns),
            if self.columns == 1 {
                "column"
            } else {
                "columns"
            }
        )
    }

    fn tag(
        id: &'static str,
        text: &str,
        name: &str,
        title: &'static str,
        cx: &App,
    ) -> impl IntoElement {
        div()
            .id(id)
            .test_support()
            .role(Role::Label)
            .whitespace_nowrap()
            .aria_label(name.to_owned())
            .tooltip(move |window, cx| StatusTooltip::new(title, "").build(None, window, cx))
            .child(Self::neutral_tag(cx).child(text.to_owned()))
    }

    /// The chip of a count in the Result and Logs toolbars.
    pub(super) fn neutral_tag(cx: &App) -> Tag {
        Tag::secondary().small().border_color(cx.theme().secondary)
    }

    fn details(&self, cx: &App) -> impl IntoElement {
        v_flex()
            .id("result-details-content")
            .test_support()
            .role(Role::Group)
            .aria_label("Result Details")
            .gap_2()
            .text_sm()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Result Details"),
            )
            .when(!self.chart_open, |column| {
                column.child(Self::detail(
                    "result-detail-range",
                    VISIBLE_ROWS,
                    self.range.strip_prefix("Rows ").unwrap_or("0").to_owned(),
                    cx,
                ))
            })
            .children(
                [
                    (
                        "result-detail-loaded",
                        LOADED_ROWS,
                        crate::logs::group_digits(self.loaded),
                    ),
                    ("result-detail-columns", COLUMNS, self.columns.to_string()),
                ]
                .into_iter()
                .map(|(id, label, value)| Self::detail(id, label, value, cx)),
            )
            .when_some(self.elapsed.clone(), |column, elapsed| {
                column.child(Self::detail(
                    "result-detail-elapsed",
                    QUERY_DURATION,
                    elapsed,
                    cx,
                ))
            })
    }

    fn detail(id: &'static str, name: &'static str, value: String, cx: &App) -> impl IntoElement {
        h_flex()
            .id(id)
            .test_support()
            .role(Role::Label)
            .aria_label(format!("{name}: {value}"))
            .items_center()
            .justify_between()
            .gap_6()
            .child(name)
            .child(Self::neutral_tag(cx).child(value))
    }
}

impl Qrow {
    pub(super) fn result_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = &self.tabs[self.active];
        let summary = ResultSummary::new(tab, cx);
        ResultToolbar {
            frame: div().w_full().h_10().flex_shrink_0().into_any_element(),
            full: self.result_toolbar_row(false, true, false, &summary, cx),
            compact: self.result_toolbar_row(true, true, false, &summary, cx),
            minimal: self.result_toolbar_row(true, false, false, &summary, cx),
            overflow: self.result_toolbar_row(true, false, true, &summary, cx),
        }
    }

    fn result_toolbar_row(
        &self,
        compact: bool,
        show_range: bool,
        overflow_view_actions: bool,
        summary: &ResultSummary,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab = &self.tabs[self.active];
        let result = tab.shown_result();
        let (tab_id, result_id) = (tab.saved.id, result.id);
        let data = result.table.read(cx).delegate();
        let page = data.pagination.page();
        let pages = data.pagination.pages(data.rows.len());
        let export_disabled = data.columns.is_empty();
        let transposed = data.transposed;
        let chart_open = result.chart_open;
        let has_selection = data.selection.is_some();
        // Without a result set, counts and pages describe nothing.
        let no_result = data.columns.is_empty();
        // A cursor drain reads only the live result.
        let draining = tab.live == Some(result_id)
            && (tab.download.is_some() || tab.cursor == crate::worker::Cursor::Draining);
        let page_label = format!("Page {}", page + 1);
        h_flex()
            .id("query-footer")
            .test_support()
            .w_full()
            .h_10()
            .px_3()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .when(show_range && !no_result, |row| {
                row.child(summary.tags(compact, cx))
            })
            // The tag stays at every toolbar width: it changes what the rows mean.
            .when(result.unfetched, |row| {
                row.child(
                    div()
                        .id("result-partial")
                        .test_support()
                        .role(Role::Label)
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .aria_label("Partial result")
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(
                                "The result does not hold all rows of the query.",
                            )
                            .build(window, cx)
                        })
                        .child(ResultSummary::neutral_tag(cx).child("Partial")),
                )
            })
            .when(compact && !no_result, |row| {
                let qrow = cx.entity().downgrade();
                let tab_id = tab.saved.id;
                row.child(
                    Popover::new(SharedString::from(format!(
                        "result-details-popover-{tab_id}"
                    )))
                    .trigger(
                        Button::new("result-details")
                            .ghost()
                            .small()
                            .icon(IconName::Info)
                            .accessibility_label("Show result details")
                            .tooltip("Show result details"),
                    )
                    .content(move |_, _, cx| {
                        let Some(qrow) = qrow.upgrade() else {
                            return div().into_any_element();
                        };
                        let Some(tab) =
                            qrow.read(cx).tabs.iter().find(|tab| tab.saved.id == tab_id)
                        else {
                            return div().into_any_element();
                        };
                        ResultSummary::new(tab, cx).details(cx).into_any_element()
                    }),
                )
            })
            .child(div().flex_1().min_w_0())
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    // Related icon buttons sit closer than the page controls.
                    .child(
                        h_flex()
                            .gap_1()
                            .when(overflow_view_actions, |actions| {
                                let inspect_disabled = no_result || chart_open || !has_selection;
                                let chart_label = if chart_open {
                                    "Show table"
                                } else {
                                    "Show chart"
                                };
                                let transpose_label = if transposed {
                                    "Show standard layout"
                                } else {
                                    "Transpose result"
                                };
                                actions.child(
                                    Button::new("result-more-actions")
                                        .small()
                                        .ghost()
                                        .icon(IconName::Ellipsis)
                                        .disabled(no_result)
                                        .tooltip("More result actions")
                                        .accessibility_label("More result actions")
                                        .on_click(cx.listener(
                                            move |this, event: &ClickEvent, window, cx| {
                                                let inspect = cx.listener(
                                                    |this, _: &ClickEvent, window, cx| {
                                                        this.inspect_selected_cell(window, cx)
                                                    },
                                                );
                                                let chart = cx.listener(
                                                    |this, _: &ClickEvent, window, cx| {
                                                        this.toggle_chart(window, cx)
                                                    },
                                                );
                                                let transpose = cx.listener(
                                                    |this, _: &ClickEvent, window, cx| {
                                                        this.transpose_result(window, cx)
                                                    },
                                                );
                                                this.open_context_menu(
                                                    event.position(),
                                                    move |menu, _, _| {
                                                        menu.item(
                                                            PopupMenuItem::new("Inspect cell…")
                                                                .action(Box::new(InspectCell))
                                                                .disabled(inspect_disabled)
                                                                .on_click(inspect),
                                                        )
                                                        .item(
                                                            PopupMenuItem::new(chart_label)
                                                                .action(Box::new(ToggleChart))
                                                                .disabled(no_result)
                                                                .on_click(chart),
                                                        )
                                                        .item(
                                                            PopupMenuItem::new(transpose_label)
                                                                .action(Box::new(TransposeResult))
                                                                .disabled(no_result)
                                                                .on_click(transpose),
                                                        )
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            },
                                        )),
                                )
                            })
                            .when(!overflow_view_actions, |actions| {
                                actions
                                    .child({
                                        Button::new("inspect-cell")
                                            .small()
                                            .ghost()
                                            .icon(Icon::new(AssetIconName::Eye))
                                            .accessibility_label("Inspect cell")
                                            .disabled(no_result || chart_open || !has_selection)
                                            .map(|mut button| {
                                                button.interactivity().tooltip(
                                                    StatusTooltip::new("Inspect cell", "")
                                                        .for_action(&InspectCell, None),
                                                );
                                                button
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.inspect_selected_cell(window, cx)
                                            }))
                                    })
                                    .child({
                                        let label = if chart_open {
                                            "Show table"
                                        } else {
                                            "Show chart"
                                        };
                                        Button::new("toggle-chart")
                                            .small()
                                            .ghost()
                                            .icon(Icon::new(AssetIconName::ChartColumn))
                                            .selected(chart_open)
                                            .accessibility_label(label)
                                            .disabled(no_result)
                                            .map(|mut button| {
                                                button.interactivity().tooltip(
                                                    StatusTooltip::new(label, "")
                                                        .for_action(&ToggleChart, None),
                                                );
                                                button
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_chart(window, cx)
                                            }))
                                    })
                                    .child({
                                        let label = if transposed {
                                            "Show standard layout"
                                        } else {
                                            "Transpose result"
                                        };
                                        Button::new("transpose-result")
                                            .small()
                                            .ghost()
                                            .icon(Icon::new(AssetIconName::RotateCwSquare))
                                            .selected(transposed && !chart_open)
                                            .accessibility_label(label)
                                            .disabled(no_result)
                                            .map(|mut button| {
                                                button.interactivity().tooltip(
                                                    StatusTooltip::new(label, "")
                                                        .for_action(&TransposeResult, None),
                                                );
                                                button
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.transpose_result(window, cx)
                                            }))
                                    })
                            })
                            .child(
                                Button::new("export-results")
                                    .small()
                                    .ghost()
                                    .icon(gpui_kit::assets::IconName::Download)
                                    .map(|mut button| {
                                        button.interactivity().tooltip(
                                            StatusTooltip::new("Export results", "")
                                                .for_action(&ExportResults, None),
                                        );
                                        button
                                    })
                                    .accessibility_label("Export results")
                                    .disabled(export_disabled || draining)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_export(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("copy-result-query")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(AssetIconName::FileCode))
                                    .map(|mut button| {
                                        button.interactivity().tooltip(
                                            StatusTooltip::new("Copy query", "")
                                                .for_action(&CopyQuery, None),
                                        );
                                        button
                                    })
                                    .accessibility_label("Copy query")
                                    .disabled(result.sql.is_none())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy_result_query(tab_id, result_id, cx)
                                    })),
                            )
                            .child(
                                Button::new("pin-result")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(AssetIconName::Pin))
                                    .selected(result.pinned)
                                    .map(|mut button| {
                                        button.interactivity().tooltip(
                                            StatusTooltip::new(
                                                if result.pinned {
                                                    "Unpin result"
                                                } else {
                                                    "Pin result"
                                                },
                                                "",
                                            )
                                            .for_action(&PinResult, None),
                                        );
                                        button
                                    })
                                    .accessibility_label(if result.pinned {
                                        "Unpin result"
                                    } else {
                                        "Pin result"
                                    })
                                    .disabled(
                                        !result.pinned
                                            && tab.pinned_results() >= MAX_PINNED_RESULTS,
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.toggle_result_pin(tab_id, result_id, window, cx)
                                    })),
                            ),
                    )
                    .when(!no_result && !chart_open, |row| {
                        row.child(
                            div()
                                .id("page-label")
                                .test_support()
                                .role(Role::Label)
                                .text_xs()
                                .whitespace_nowrap()
                                .aria_label(page_label.clone())
                                .child(page_label),
                        )
                        .child(button_pair::button_pair(
                            "pagination-buttons",
                            Button::new("previous-page")
                                .small()
                                .ghost()
                                .icon(IconName::ChevronLeft)
                                .tooltip("Previous page")
                                .accessibility_label("Previous page")
                                .disabled(page == 0 || draining)
                                .on_click(cx.listener(|this, _, _, cx| this.previous_page(cx))),
                            Button::new("next-page")
                                .small()
                                .ghost()
                                .icon(IconName::ChevronRight)
                                .tooltip("Next page")
                                .accessibility_label("Next page")
                                .disabled(
                                    draining
                                        || page + 1 >= pages
                                            && (!tab.can_fetch(result_id) || tab.busy),
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.next_page(cx))),
                            cx,
                        ))
                    }),
            )
            .into_any_element()
    }
}

/// Selects a toolbar using its real intrinsic width in the current font and scale.
/// The result pane supplies the available width. No breakpoint or geometry cache
/// can become stale after a pane resize or a change to a result count.
struct ResultToolbar {
    frame: AnyElement,
    full: AnyElement,
    compact: AnyElement,
    minimal: AnyElement,
    overflow: AnyElement,
}

impl IntoElement for ResultToolbar {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for ResultToolbar {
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
        let intrinsic = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
        let mode = if self.full.layout_as_root(intrinsic, window, cx).width <= bounds.size.width {
            0
        } else if self.compact.layout_as_root(intrinsic, window, cx).width <= bounds.size.width {
            1
        } else if self.minimal.layout_as_root(intrinsic, window, cx).width <= bounds.size.width {
            2
        } else {
            3
        };
        let row = match mode {
            0 => &mut self.full,
            1 => &mut self.compact,
            2 => &mut self.minimal,
            _ => &mut self.overflow,
        };
        row.prepaint_as_root(
            bounds.origin,
            bounds.size.map(AvailableSpace::Definite),
            window,
            cx,
        );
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
        let row = match mode {
            0 => &mut self.full,
            1 => &mut self.compact,
            2 => &mut self.minimal,
            _ => &mut self.overflow,
        };
        row.paint(window, cx);
    }
}
