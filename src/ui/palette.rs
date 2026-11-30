//! Command Palette (`⇧⌘P`) and Quick Jump (`⌘K`).
//!
//! Both modes share one modal built on GPUI Kit's `Dialog` and `Command`.
//! Typing `>` switches to Commands; removing `>` returns to Quick Jump.
//! Search runs offline against an in-memory snapshot of open tabs,
//! connections, workspaces, cached catalog schemas/tables/columns, dbt
//! resources, and Qrow commands with their current shortcuts.

use super::catalog_tree::CatalogTarget;
use super::dbt::resource_label;
use super::shortcuts;
use super::*;
use crate::catalog::RelationKind;
use crate::dbt::Kind as DbtKind;
use crate::model::DatabaseType;
use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::component::tooltip::{ManagedTooltipExt as _, Tooltip};
use gpui_kit::component::{
    ActiveTheme as _, ElementExt as _, Icon, IndexPath, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    command::{Command, CommandGroup, CommandItem, CommandState},
    h_flex,
    kbd::Kbd,
    v_flex,
};
use std::{cell::Cell, ops::Range, rc::Rc};

/// Maximum ranked matches installed into `Command` per query so virtual-list
/// row measurement stays instant even with tens of thousands of columns.
const MAX_RESULTS: usize = 80;

/// Maximum items per catalog/dbt category when the Quick Jump query is empty.
const EMPTY_DBT_LIMIT: usize = 8;
const EMPTY_RELATION_LIMIT: usize = 10;
const EMPTY_SCHEMA_LIMIT: usize = 8;

/// Preferred width of the palette dialog, in rems.
const DIALOG_REMS: f32 = 38.;

/// Maximum height of the scrollable results list, in rems.
const LIST_MAX_HEIGHT_REMS: f32 = 22.;

/// Which mode the palette currently operates in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PaletteMode {
    QuickJump,
    Commands,
}

/// Split raw search input into its mode and trimmed search query.
pub(crate) fn parse_query(raw: &str) -> (PaletteMode, &str) {
    let trimmed = raw.trim_start();
    if let Some(rest) = trimmed.strip_prefix('>') {
        (PaletteMode::Commands, rest.trim())
    } else {
        (PaletteMode::QuickJump, raw.trim())
    }
}

/// What happens when the user confirms a palette row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PaletteAction {
    Workspace(Uuid),
    Tab(Uuid),
    Connection(Uuid),
    Catalog(CatalogTarget),
    DbtResource { profile: Uuid, unique_id: String },
    Command(&'static str),
}

#[derive(Clone, Debug)]
struct WorkspaceItem {
    id: Uuid,
    name: String,
    active: bool,
}

#[derive(Clone, Debug)]
struct TabItem {
    id: Uuid,
    title: String,
    profile_name: Option<String>,
    active: bool,
    active_profile: bool,
}

#[derive(Clone, Debug)]
struct ConnectionItem {
    id: Uuid,
    name: String,
    database_type: DatabaseType,
    detail: String,
    active: bool,
}

#[derive(Clone, Debug)]
struct DbtItem {
    profile: Uuid,
    profile_name: String,
    unique_id: String,
    label: String,
    kind: DbtKind,
    resource_kind: String,
    schema: String,
    identifier: String,
    package: String,
    tags: Vec<String>,
    active_profile: bool,
}

#[derive(Clone, Debug)]
struct SchemaItem {
    profile: Uuid,
    profile_name: String,
    schema: String,
    active_profile: bool,
}

#[derive(Clone, Debug)]
struct RelationItem {
    profile: Uuid,
    profile_name: String,
    schema: String,
    relation: String,
    kind: RelationKind,
    active_profile: bool,
}

#[derive(Clone, Debug)]
struct ColumnItem {
    profile: Uuid,
    profile_name: String,
    schema: String,
    relation: String,
    column: String,
    column_ix: usize,
    data_type: String,
    active_profile: bool,
}

#[derive(Clone, Debug)]
struct CommandEntry {
    id: &'static str,
    label: SharedString,
    group: shortcuts::Group,
    group_title: &'static str,
    shortcut: Option<Keystroke>,
    keywords: &'static str,
}

/// In-memory snapshot of everything searchable by the palette.
#[derive(Clone, Default)]
struct PaletteSnapshot {
    multiple_connections: bool,
    workspaces: Vec<WorkspaceItem>,
    tabs: Vec<TabItem>,
    connections: Vec<ConnectionItem>,
    dbt_models: Vec<DbtItem>,
    schemas: Vec<SchemaItem>,
    relations: Vec<RelationItem>,
    columns: Vec<ColumnItem>,
    commands: Vec<CommandEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowIcon {
    Connection(DatabaseType),
    Workspace,
    Tab,
    Schema,
    Table,
    View,
    Column,
    Dbt,
    Command(shortcuts::Group),
}

#[derive(Clone, Debug)]
struct PresentedItem {
    icon: RowIcon,
    label: SharedString,
    monospace: bool,
    highlights: Vec<Range<usize>>,
    subtitle: Option<SharedString>,
    kind_label: Option<SharedString>,
    shortcut: Option<Keystroke>,
    action: PaletteAction,
}

#[derive(Clone, Debug)]
struct PresentedSection {
    heading: Option<&'static str>,
    items: Vec<PresentedItem>,
}

/// Retained state of the open Command Palette / Quick Jump modal.
pub(super) struct PaletteView {
    qrow: WeakEntity<Qrow>,
    command_state: Entity<CommandState>,
    snapshot: PaletteSnapshot,
    smooth_caret: bool,
    editor_font_family: SharedString,
    applied_query: SharedString,
    mode: PaletteMode,
    sections: Vec<PresentedSection>,
    _observer: Subscription,
}

impl PaletteView {
    fn new(
        qrow: WeakEntity<Qrow>,
        snapshot: PaletteSnapshot,
        initial_mode: PaletteMode,
        smooth_caret: bool,
        editor_font_family: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let command_state = cx.new(|cx| CommandState::new(window, cx));
        let initial_query: SharedString = match initial_mode {
            PaletteMode::QuickJump => "".into(),
            PaletteMode::Commands => ">".into(),
        };
        if !initial_query.is_empty() {
            command_state.update(cx, |state, cx| {
                state.set_query(initial_query.clone(), window, cx);
            });
        }
        let observer = cx.observe(&command_state, |this, state, cx| {
            let query = state.read(cx).query(cx);
            if query != this.applied_query {
                this.rebuild_results(query);
                cx.notify();
            }
        });
        let mut view = Self {
            qrow,
            command_state,
            snapshot,
            smooth_caret,
            editor_font_family,
            applied_query: SharedString::default(),
            mode: initial_mode,
            sections: Vec::new(),
            _observer: observer,
        };
        view.rebuild_results(initial_query);
        view
    }

    /// Replace the snapshot when a lazy catalog cache or dbt manifest finishes
    /// loading while the palette is open.
    fn refresh_snapshot(&mut self, snapshot: PaletteSnapshot, cx: &mut Context<Self>) {
        self.snapshot = snapshot;
        let query = self.command_state.read(cx).query(cx);
        self.rebuild_results(query);
        cx.notify();
    }

    /// Switch mode (adding or removing the leading `>` prefix) and focus the input.
    pub(super) fn set_mode(
        &mut self,
        mode: PaletteMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.command_state.read(cx).query(cx);
        let (_, term) = parse_query(current.as_ref());
        let next: SharedString = match mode {
            PaletteMode::QuickJump => term.to_owned().into(),
            PaletteMode::Commands => {
                if term.is_empty() {
                    ">".into()
                } else {
                    format!(">{term}").into()
                }
            }
        };
        self.command_state.update(cx, |state, cx| {
            state.set_query(next.clone(), window, cx);
            state.focus(window, cx);
        });
        if next != self.applied_query {
            self.rebuild_results(next);
            cx.notify();
        }
    }

    pub(super) fn mode(&self) -> PaletteMode {
        self.mode
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.command_state
            .update(cx, |state, cx| state.focus(window, cx));
    }

    fn rebuild_results(&mut self, raw_query: SharedString) {
        self.applied_query = raw_query;
        let (mode, term) = parse_query(self.applied_query.as_ref());
        self.mode = mode;
        self.sections = match mode {
            PaletteMode::QuickJump => self.snapshot.search_quick_jump(term),
            PaletteMode::Commands => self.snapshot.search_commands(term),
        };
    }

    fn action_at(&self, index: IndexPath) -> Option<PaletteAction> {
        self.sections
            .get(index.section)
            .and_then(|section| section.items.get(index.row))
            .map(|item| item.action.clone())
    }

    fn render_row_content(
        row_key: SharedString,
        item: &PresentedItem,
        mono_font: &SharedString,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let leading = render_row_icon(item.icon, cx);
        let label_text = item.label.clone();
        let label_cut = Rc::new(Cell::new(false));
        let label_highlights = item.highlights.clone();
        let label_el = if item.highlights.is_empty() {
            div().child(item.label.clone()).into_any_element()
        } else {
            let highlight_style = HighlightStyle {
                color: Some(theme.primary),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..HighlightStyle::default()
            };
            let highlights: Vec<(Range<usize>, HighlightStyle)> = item
                .highlights
                .iter()
                .cloned()
                .map(|range| (range, highlight_style))
                .collect();
            StyledText::new(item.label.clone())
                .with_highlights(highlights)
                .into_any_element()
        };

        h_flex()
            .flex_1()
            .min_w_0()
            .pr_2()
            .gap_2()
            .items_center()
            .child(leading)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .items_baseline()
                    .child(
                        div()
                            .id(SharedString::from(format!("palette-label-{row_key}")))
                            .min_w_0()
                            .when(item.subtitle.is_none(), |el| el.flex_1())
                            .when(item.subtitle.is_some(), |el| el.flex_shrink_0().max_w_72())
                            .overflow_hidden()
                            .when(item.monospace, |el| el.font_family(mono_font.clone()))
                            .managed_tooltip_when(
                                {
                                    let cut = label_cut.clone();
                                    move || cut.get()
                                },
                                {
                                    let text = label_text.clone();
                                    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
                                },
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(label_el)
                                    .on_prepaint(move |bounds, window, _| {
                                        let width = measure_highlighted_width(
                                            &label_text,
                                            &label_highlights,
                                            window,
                                        );
                                        label_cut.set(bounds.size.width + px(0.5) < width);
                                    }),
                            ),
                    )
                    .when_some(item.subtitle.clone(), |row, subtitle| {
                        let subtitle_cut = Rc::new(Cell::new(false));
                        let subtitle_for_tip = subtitle.clone();
                        let subtitle_for_measure = subtitle.clone();
                        row.child(
                            div()
                                .id(SharedString::from(format!("palette-subtitle-{row_key}")))
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .managed_tooltip_when(
                                    {
                                        let cut = subtitle_cut.clone();
                                        move || cut.get()
                                    },
                                    move |window, cx| {
                                        Tooltip::new(subtitle_for_tip.clone()).build(window, cx)
                                    },
                                )
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(subtitle)
                                        .on_prepaint(move |bounds, window, _| {
                                            let width = measure_highlighted_width(
                                                &subtitle_for_measure,
                                                &[],
                                                window,
                                            );
                                            subtitle_cut.set(bounds.size.width + px(0.5) < width);
                                        }),
                                ),
                        )
                    }),
            )
            .when_some(item.shortcut.clone(), |row, keystroke| {
                let text = Kbd::format(&keystroke);
                row.child(
                    div()
                        .id(SharedString::from(format!("palette-shortcut-{row_key}")))
                        .test_support()
                        .aria_label(text)
                        .flex_none()
                        .child(Kbd::new(keystroke)),
                )
            })
            .when(item.shortcut.is_none(), |row| {
                row.when_some(item.kind_label.clone(), |row, kind| {
                    row.child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(kind),
                    )
                })
            })
            .into_any_element()
    }
}

/// Measure `text` in the current drawn font style, applying semibold weight to
/// highlighted ranges so truncation detection matches the painted label.
fn measure_highlighted_width(
    text: &SharedString,
    highlights: &[Range<usize>],
    window: &Window,
) -> Pixels {
    if text.is_empty() {
        return px(0.);
    }
    let style = window.text_style();
    let size = style.font_size.to_pixels(window.rem_size());
    let mut runs = Vec::new();
    let mut cursor = 0usize;
    for range in highlights {
        if range.start > cursor {
            runs.push(style.to_run(range.start - cursor));
        }
        if range.end > range.start {
            let mut run = style.to_run(range.end - range.start);
            run.font.weight = FontWeight::SEMIBOLD;
            runs.push(run);
        }
        cursor = range.end;
    }
    if cursor < text.len() {
        runs.push(style.to_run(text.len() - cursor));
    }
    if runs.is_empty() {
        runs.push(style.to_run(text.len()));
    }
    window
        .text_system()
        .shape_line(text.clone(), size, &runs, None)
        .width
}

fn render_row_icon(icon: RowIcon, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let element = match icon {
        RowIcon::Connection(kind) => Icon::default()
            .path(crate::assets::connection_icon(kind))
            .size_4()
            .into_any_element(),
        RowIcon::Workspace => Icon::new(AssetIconName::FolderOpen)
            .size_4()
            .text_color(muted)
            .into_any_element(),
        RowIcon::Tab => Icon::new(AssetIconName::FileCode)
            .size_4()
            .text_color(muted)
            .into_any_element(),
        RowIcon::Schema => Icon::new(AssetIconName::Database)
            .size_4()
            .text_color(muted)
            .into_any_element(),
        RowIcon::Table => Icon::new(AssetIconName::Table)
            .size_4()
            .text_color(muted)
            .into_any_element(),
        RowIcon::View => Icon::new(AssetIconName::Eye)
            .size_4()
            .text_color(muted)
            .into_any_element(),
        RowIcon::Column => Icon::new(AssetIconName::Columns3)
            .size_4()
            .text_color(muted)
            .into_any_element(),
        RowIcon::Dbt => Icon::new(AssetIconName::ScrollText)
            .size_4()
            .text_color(muted)
            .into_any_element(),
        RowIcon::Command(group) => {
            let icon = match group {
                shortcuts::Group::Query => Icon::new(AssetIconName::Play),
                shortcuts::Group::Tabs => Icon::new(AssetIconName::FileCode),
                shortcuts::Group::Results => Icon::new(AssetIconName::Table),
                shortcuts::Group::ResultGrid => Icon::new(AssetIconName::Table2),
                shortcuts::Group::Editor => Icon::new(AssetIconName::Pencil),
                shortcuts::Group::Connections => Icon::new(AssetIconName::Plug),
                shortcuts::Group::Assistant => Icon::new(AssetIconName::Bot),
                shortcuts::Group::Dialogs | shortcuts::Group::Application => {
                    Icon::new(AssetIconName::SquareTerminal)
                }
            };
            icon.size_4().text_color(muted).into_any_element()
        }
    };
    div()
        .flex_none()
        .size_4()
        .flex()
        .items_center()
        .justify_center()
        .child(element)
        .into_any_element()
}

impl Render for PaletteView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mode = self.mode;
        let mono_font = self.editor_font_family.clone();
        let weak_self = cx.weak_entity();
        let qrow_confirm = self.qrow.clone();
        let weak_confirm = cx.weak_entity();
        let weak_keys = cx.weak_entity();
        let qrow_keys = self.qrow.clone();

        let placeholder = match mode {
            PaletteMode::QuickJump => {
                "Jump to table, column, dbt model, tab, or type > for commands"
            }
            PaletteMode::Commands => "Type a command…",
        };

        let mut command = Command::new(&self.command_state)
            .bordered(false)
            .filterable(false)
            .clear_on_cancel(false)
            .smooth_caret(self.smooth_caret)
            .placeholder(placeholder)
            .max_h(rems(LIST_MAX_HEIGHT_REMS))
            .empty(move |_, _, cx| {
                let (title, detail) = match mode {
                    PaletteMode::QuickJump => (
                        "No matching items",
                        "Try another name or type > for commands",
                    ),
                    PaletteMode::Commands => {
                        ("No matching commands", "Try a different command name")
                    }
                };
                v_flex()
                    .id("palette-empty")
                    .test_support()
                    .w_full()
                    .py_6()
                    .gap_1()
                    .items_center()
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
                            .child(detail),
                    )
            })
            .on_confirm(move |index, window, cx| {
                let action = weak_confirm
                    .read_with(cx, |view, _| view.action_at(index))
                    .ok()
                    .flatten();
                let Some(action) = action else {
                    return;
                };
                let _ = qrow_confirm.update(cx, |this, cx| this.close_palette(window, cx));
                let qrow = qrow_confirm.clone();
                // Defer until after Dialog finishes closing and restoring prior
                // focus so workspace commands see `dialog_open() == false` and
                // Quick Jump targets keep the new focus.
                window.defer(cx, move |window, cx| {
                    let _ = qrow.update(cx, |this, cx| {
                        this.execute_palette_action(action, window, cx);
                    });
                });
            })
            .footer(move |_, _, cx| {
                let switch_view = weak_self.clone();
                let (toggle_label, next_mode) = match mode {
                    PaletteMode::QuickJump => ("Commands (>)", PaletteMode::Commands),
                    PaletteMode::Commands => ("Quick Jump", PaletteMode::QuickJump),
                };
                h_flex()
                    .id("palette-footer")
                    .test_support()
                    .w_full()
                    .pl_1p5()
                    .pr_3()
                    .py_1p5()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Button::new("palette-mode-switch")
                            .ghost()
                            .xsmall()
                            .label(toggle_label)
                            .on_click(move |_, window, cx| {
                                let _ = switch_view.update(cx, |view, cx| {
                                    view.set_mode(next_mode, window, cx);
                                });
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("↑↓ Navigate · ↵ Open · Esc Close"),
                    )
            });

        for section in &self.sections {
            let mut group = CommandGroup::new();
            if let Some(heading) = section.heading {
                group = group.label(heading);
            }
            for item in &section.items {
                let presented = item.clone();
                let font = mono_font.clone();
                let row_key = palette_action_key(&item.action);
                group = group.item(CommandItem::new().label(item.label.clone()).child(
                    move |_, cx| Self::render_row_content(row_key.clone(), &presented, &font, cx),
                ));
            }
            command = command.group(group);
        }

        div()
            .id("command-palette")
            .test_support()
            .w_full()
            .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                let target_mode = qrow_keys
                    .read_with(cx, |qrow, cx| {
                        let pressed = shortcuts::stored(&event.keystroke);
                        let matches = |id: &str| {
                            shortcuts::command(id)
                                .and_then(|cmd| {
                                    shortcuts::effective(cmd, &qrow.settings.shortcuts, cx)
                                })
                                .is_some_and(|keys| keys == pressed)
                        };
                        if matches("command_palette") {
                            Some(PaletteMode::Commands)
                        } else if matches("quick_jump") {
                            Some(PaletteMode::QuickJump)
                        } else {
                            None
                        }
                    })
                    .ok()
                    .flatten();
                let Some(target_mode) = target_mode else {
                    return;
                };
                cx.stop_propagation();
                window.prevent_default();
                let current_mode = weak_keys.read_with(cx, |view, _| view.mode()).ok();
                if current_mode == Some(target_mode) {
                    let _ = qrow_keys.update(cx, |this, cx| this.close_palette(window, cx));
                } else {
                    let _ = weak_keys.update(cx, |view, cx| {
                        view.set_mode(target_mode, window, cx);
                    });
                }
            })
            .child(command)
    }
}

impl Qrow {
    pub(super) fn open_quick_jump(
        &mut self,
        _: &OpenQuickJump,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_palette(PaletteMode::QuickJump, window, cx);
    }

    pub(super) fn open_command_palette(
        &mut self,
        _: &OpenCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_palette(PaletteMode::Commands, window, cx);
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            window.close_dialog(cx);
            cx.notify();
        }
    }

    /// Opens or switches the Command Palette / Quick Jump modal.
    pub(super) fn open_palette(
        &mut self,
        mode: PaletteMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(palette) = self.palette.clone() {
            if palette.read(cx).mode() == mode {
                self.close_palette(window, cx);
            } else {
                palette.update(cx, |view, cx| view.set_mode(mode, window, cx));
            }
            return;
        }
        if self.dialog_open() || window.has_active_dialog(cx) {
            return;
        }
        // Kick off lazy local cache loads so cached connections appear once ready.
        self.ensure_all_catalogs();
        let snapshot = self.palette_snapshot(cx);
        let smooth_caret = self.settings.editor_smooth_caret;
        let editor_font: SharedString = self.settings.editor_font_family.clone().into();
        let weak = cx.weak_entity();
        let view = cx.new(|cx| {
            PaletteView::new(
                weak.clone(),
                snapshot,
                mode,
                smooth_caret,
                editor_font,
                window,
                cx,
            )
        });
        self.palette = Some(view.clone());
        let focus_view = view.clone();
        let close_qrow = weak.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let close = close_qrow.clone();
            let rem = window.rem_size();
            let width =
                (rem * DIALOG_REMS).min((window.viewport_size().width - rem * 2.).max(px(0.)));
            dialog
                .w(width)
                .p_0()
                .bg(cx.theme().popover)
                .close_button(false)
                .overlay_closable(true)
                .content({
                    let view = view.clone();
                    move |content, _, _| content.p_0().gap_0().child(view.clone())
                })
                .on_close(move |_, _, cx| {
                    let _ = close.update(cx, |this, cx| {
                        this.palette = None;
                        cx.notify();
                    });
                })
        });
        cx.defer_in(window, move |_, window, cx| {
            focus_view.update(cx, |view, cx| view.focus(window, cx));
        });
        cx.notify();
    }

    /// Refresh the open palette's Quick Jump snapshot when catalogs or dbt
    /// manifests finish loading in the background.
    pub(super) fn refresh_open_palette(&self, cx: &mut Context<Self>) {
        let Some(palette) = self.palette.clone() else {
            return;
        };
        let snapshot = self.palette_snapshot(cx);
        palette.update(cx, |view, cx| view.refresh_snapshot(snapshot, cx));
    }

    fn palette_snapshot(&self, cx: &App) -> PaletteSnapshot {
        let active_profile = self.active_profile();
        let active_tab_id = self.tabs.get(self.active).map(|tab| tab.saved.id);
        let active_workspace_id = self.store.as_ref().map(|store| store.active_workspace_id());

        let profile_names: std::collections::HashMap<Uuid, String> = self
            .profiles
            .iter()
            .map(|profile| (profile.id, profile.name.clone()))
            .collect();

        let workspaces = match &self.store {
            Some(store) => store
                .workspaces()
                .iter()
                .map(|entry| WorkspaceItem {
                    id: entry.id,
                    name: entry.name.clone(),
                    active: active_workspace_id == Some(entry.id),
                })
                .collect(),
            None => Vec::new(),
        };

        let mut tabs: Vec<TabItem> = self
            .tabs
            .iter()
            .map(|tab| {
                let profile = tab.saved.profile;
                TabItem {
                    id: tab.saved.id,
                    title: tab.saved.title.clone(),
                    profile_name: profile.and_then(|id| profile_names.get(&id).cloned()),
                    active: active_tab_id == Some(tab.saved.id),
                    active_profile: profile.is_some() && profile == active_profile,
                }
            })
            .collect();
        tabs.sort_by_key(|tab| (!tab.active, !tab.active_profile));

        let mut connections: Vec<ConnectionItem> = self
            .profiles
            .iter()
            .map(|profile| {
                let mut parts = vec![profile.database_type.label().to_owned()];
                if !profile.database.trim().is_empty() {
                    parts.push(profile.database.clone());
                } else if !profile.host.trim().is_empty() {
                    parts.push(profile.host.clone());
                }
                if profile.read_only {
                    parts.push("Read-only".to_owned());
                }
                ConnectionItem {
                    id: profile.id,
                    name: profile.name.clone(),
                    database_type: profile.database_type,
                    detail: parts.join(" · "),
                    active: active_profile == Some(profile.id),
                }
            })
            .collect();
        connections.sort_by_key(|conn| !conn.active);

        let mut dbt_models = Vec::new();
        let mut schemas = Vec::new();
        let mut relations = Vec::new();
        let mut columns = Vec::new();

        for profile in &self.profiles {
            let is_active = active_profile == Some(profile.id);
            if let Some(state) = self.dbt.state(profile.id)
                && let Some(index) = state.index.as_ref()
            {
                for entry in index.entries() {
                    let label = match entry.source_name {
                        Some(source) => format!("{}.{}", index.symbol(source), entry.name),
                        None => entry.name.to_string(),
                    };
                    dbt_models.push(DbtItem {
                        profile: profile.id,
                        profile_name: profile.name.clone(),
                        unique_id: entry.unique_id.to_string(),
                        label,
                        kind: entry.kind,
                        resource_kind: resource_label(index, entry).to_owned(),
                        schema: index.symbol(entry.schema).to_owned(),
                        identifier: entry.identifier.to_string(),
                        package: index.symbol(entry.package).to_owned(),
                        tags: entry
                            .tags
                            .iter()
                            .map(|tag| index.symbol(*tag).to_owned())
                            .collect(),
                        active_profile: is_active,
                    });
                }
            }

            if profile.catalog.browses()
                && let Some(catalog) = self.catalog.catalog(profile.id)
            {
                for (schema_name, schema) in &catalog.schemas {
                    schemas.push(SchemaItem {
                        profile: profile.id,
                        profile_name: profile.name.clone(),
                        schema: schema_name.clone(),
                        active_profile: is_active,
                    });
                    if let Some(rels) = &schema.relations {
                        for (rel_name, rel) in rels {
                            relations.push(RelationItem {
                                profile: profile.id,
                                profile_name: profile.name.clone(),
                                schema: schema_name.clone(),
                                relation: rel_name.clone(),
                                kind: rel.kind,
                                active_profile: is_active,
                            });
                            if let Some(cols) = &rel.columns {
                                for (ix, col) in cols.iter().enumerate() {
                                    columns.push(ColumnItem {
                                        profile: profile.id,
                                        profile_name: profile.name.clone(),
                                        schema: schema_name.clone(),
                                        relation: rel_name.clone(),
                                        column: col.name.clone(),
                                        column_ix: ix,
                                        data_type: col.data_type.clone(),
                                        active_profile: is_active,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        let visible_tabs = self.visible_tab_indices().len();
        let has_store = self.store.is_some();
        let assistant_enabled = self.settings.assistant.enabled;
        let assistant_maximized = self.assistant_maximized();

        let mut commands = Vec::new();
        for cmd in shortcuts::commands() {
            if cmd.group == shortcuts::Group::Dialogs {
                continue;
            }
            if cmd.id == "command_palette" {
                continue;
            }
            if cmd.group == shortcuts::Group::Assistant && !assistant_enabled {
                continue;
            }
            if !has_store
                && matches!(
                    cmd.id,
                    "new_workspace"
                        | "manage_workspaces"
                        | "import_workspace"
                        | "export_workspace"
                        | "backup_workspace"
                )
            {
                continue;
            }
            if let Some(number) = cmd
                .id
                .strip_prefix("select_tab_")
                .and_then(|n| n.parse::<usize>().ok())
                && number > visible_tabs
            {
                continue;
            }

            let label: SharedString = if cmd.id == "maximize_assistant" {
                if assistant_maximized {
                    "Restore Assistant".into()
                } else {
                    "Maximize Assistant".into()
                }
            } else {
                cmd.label.into()
            };

            let shortcut = shortcuts::effective(cmd, &self.settings.shortcuts, cx)
                .and_then(|keys| shortcuts::keystroke(&keys));

            commands.push(CommandEntry {
                id: cmd.id,
                label,
                group: cmd.group,
                group_title: cmd.group.title(),
                shortcut,
                keywords: command_keywords(cmd.id),
            });
        }

        if has_store {
            commands.push(CommandEntry {
                id: "reveal_workspace_folder",
                label: "Reveal Workspace Folder".into(),
                group: shortcuts::Group::Application,
                group_title: shortcuts::Group::Application.title(),
                shortcut: None,
                keywords: "finder explorer directory folder storage",
            });
        }

        PaletteSnapshot {
            multiple_connections: self.profiles.len() > 1,
            workspaces,
            tabs,
            connections,
            dbt_models,
            schemas,
            relations,
            columns,
            commands,
        }
    }

    fn execute_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            PaletteAction::Workspace(id) => {
                if self
                    .store
                    .as_ref()
                    .is_some_and(|store| store.active_workspace_id() != id)
                {
                    self.switch_to_workspace_action(&SwitchToWorkspace(id), window, cx);
                }
            }
            PaletteAction::Tab(tab_id) => {
                if let Some(index) = self.tabs.iter().position(|tab| tab.saved.id == tab_id) {
                    if self.activity.read(cx).is_open() {
                        self.activity
                            .update(cx, |activity, cx| activity.close(window, cx));
                    }
                    self.uncover_workspace(window, cx);
                    self.activate(index, window, cx);
                }
            }
            PaletteAction::Connection(profile) => {
                if self.activity.read(cx).is_open() {
                    self.activity
                        .update(cx, |activity, cx| activity.close(window, cx));
                }
                self.uncover_workspace(window, cx);
                if !self.sidebar || self.sidebar_panel != SidebarPanel::Connections {
                    self.show_sidebar_panel(SidebarPanel::Connections, window, cx);
                }
                self.switch_profile(profile, window, cx);
            }
            PaletteAction::Catalog(target) => {
                self.reveal_catalog_target(target, window, cx);
            }
            PaletteAction::DbtResource { profile, unique_id } => {
                if self.activity.read(cx).is_open() {
                    self.activity
                        .update(cx, |activity, cx| activity.close(window, cx));
                }
                self.uncover_workspace(window, cx);
                self.dbt_details_origin = None;
                self.open_dbt_details(profile, &unique_id, window, cx);
            }
            PaletteAction::Command(id) => {
                self.execute_palette_command(id, window, cx);
            }
        }
    }

    fn execute_palette_command(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match id {
            "quick_jump" => {
                self.open_palette(PaletteMode::QuickJump, window, cx);
                return;
            }
            "reveal_workspace_folder" => {
                self.reveal_workspace_folder_action(&RevealWorkspaceFolder, window, cx);
                return;
            }
            "maximize_assistant" => {
                let action: Box<dyn Action> = if self.assistant_maximized() {
                    Box::new(MinimizeAssistant)
                } else {
                    Box::new(MaximizeAssistant)
                };
                window.dispatch_action(action, cx);
                return;
            }
            "increase_scale" => {
                self.adjust_ui_scale(UI_SCALE_STEP, window, cx);
                return;
            }
            "decrease_scale" => {
                self.adjust_ui_scale(-UI_SCALE_STEP, window, cx);
                return;
            }
            _ => {}
        }

        let Some(cmd) = shortcuts::command(id) else {
            return;
        };

        // Ensure scoped commands reach their target surface when invoked from
        // the Command Palette without requiring the user to refocus it first.
        match cmd.scope {
            shortcuts::Scope::Editor => {
                if self.assistant_covers_workspace(cx) || self.activity.read(cx).is_open() {
                    return;
                }
                let editor = self.tabs[self.active].input.clone();
                if !editor
                    .read(cx)
                    .focus_handle(cx)
                    .contains_focused(window, cx)
                {
                    editor.update(cx, |input, cx| input.focus(window, cx));
                }
            }
            shortcuts::Scope::Text => {
                // Preserve the restored text-field focus (for example the
                // assistant composer or catalog search). Fall back to the SQL
                // editor only when no specific control holds focus.
                let unfocused_or_root =
                    window.focused(cx).is_none() || self.focus.is_focused(window);
                if unfocused_or_root
                    && !self.assistant_covers_workspace(cx)
                    && !self.activity.read(cx).is_open()
                {
                    let editor = self.tabs[self.active].input.clone();
                    editor.update(cx, |input, cx| input.focus(window, cx));
                }
            }
            shortcuts::Scope::Grid => {
                if self.assistant_covers_workspace(cx)
                    || self.activity.read(cx).is_open()
                    || self.settings.results_minimized
                    || self.tabs[self.active].panel.selected != Panel::Results
                {
                    return;
                }
                let table = self.tabs[self.active].shown_result().table.clone();
                if table.read(cx).delegate().columns.is_empty() {
                    return;
                }
                if !table.read(cx).focus_handle(cx).contains_focused(window, cx) {
                    table.read(cx).focus_handle(cx).focus(window, cx);
                }
            }
            shortcuts::Scope::Tree => {
                if self.catalog.state.read(cx).selected_item().is_none() {
                    return;
                }
                let focus = self.catalog.state.read(cx).focus_handle(cx);
                if !focus.contains_focused(window, cx) {
                    focus.focus(window, cx);
                }
            }
            shortcuts::Scope::Composer
            | shortcuts::Scope::Window
            | shortcuts::Scope::App
            | shortcuts::Scope::Dialog => {}
        }

        if let Some((action, _)) = cmd.targets().into_iter().next() {
            window.dispatch_action(action, cx);
        }
    }
}

fn palette_action_key(action: &PaletteAction) -> SharedString {
    match action {
        PaletteAction::Workspace(id) => format!("ws:{id}").into(),
        PaletteAction::Tab(id) => format!("tab:{id}").into(),
        PaletteAction::Connection(id) => format!("conn:{id}").into(),
        PaletteAction::Catalog(CatalogTarget::Schema { profile, schema }) => {
            format!("schema:{profile}:{schema}").into()
        }
        PaletteAction::Catalog(CatalogTarget::Relation {
            profile,
            schema,
            relation,
        }) => format!("rel:{profile}:{schema}:{relation}").into(),
        PaletteAction::Catalog(CatalogTarget::Column {
            profile,
            schema,
            relation,
            column,
            column_ix,
        }) => format!(
            "col:{profile}:{schema}:{relation}:{}:{column}",
            column_ix.unwrap_or(0)
        )
        .into(),
        PaletteAction::DbtResource { profile, unique_id } => {
            format!("dbt:{profile}:{unique_id}").into()
        }
        PaletteAction::Command(id) => format!("cmd:{id}").into(),
    }
}

fn command_keywords(id: &str) -> &'static str {
    match id {
        "run_query" => "execute sql",
        "cancel_query" => "stop abort sql",
        "export_results" => "download csv parquet save",
        "run_and_export" => "execute download csv parquet",
        "format_sql" => "prettify beautify indent sql",
        "toggle_comment" => "sql line comment",
        "import_sql_file" => "open load file",
        "save_as_sql_file" => "write file export sql",
        "toggle_results" => "hide show bottom panel",
        "transpose_result" => "pivot rotate rows columns",
        "show_connections" => "sidebar catalog schema tree",
        "show_sign_ins" => "sidebar auth oauth accounts",
        "toggle_sidebar" => "hide show left panel",
        "refresh_metadata" => "reload catalog schemas tables",
        "toggle_assistant" => "ai chat sidebar",
        "maximize_assistant" => "minimize restore full screen ai chat",
        "activity" => "logs background jobs errors",
        "settings" => "preferences shortcuts theme font",
        "increase_scale" => "zoom in larger font ui",
        "decrease_scale" => "zoom out smaller font ui",
        "quick_jump" => "go to navigate schema table column dbt tab connection workspace",
        "new_workspace" | "manage_workspaces" | "import_workspace" | "export_workspace"
        | "backup_workspace" => "switch project",
        _ => "",
    }
}

// MARK: Search & Ranking

impl PaletteSnapshot {
    fn search_commands(&self, query: &str) -> Vec<PresentedSection> {
        if query.is_empty() {
            let mut sections = Vec::new();
            for group in shortcuts::Group::ALL {
                let items: Vec<PresentedItem> = self
                    .commands
                    .iter()
                    .filter(|cmd| cmd.group == group)
                    .map(|cmd| PresentedItem {
                        icon: RowIcon::Command(cmd.group),
                        label: cmd.label.clone(),
                        monospace: false,
                        highlights: Vec::new(),
                        subtitle: None,
                        kind_label: None,
                        shortcut: cmd.shortcut.clone(),
                        action: PaletteAction::Command(cmd.id),
                    })
                    .collect();
                if !items.is_empty() {
                    sections.push(PresentedSection {
                        heading: Some(group.title()),
                        items,
                    });
                }
            }
            return sections;
        }

        let tokens: Vec<&str> = query.split_whitespace().collect();
        let mut ranked: Vec<(i32, usize, PresentedItem)> = Vec::new();
        for (ix, cmd) in self.commands.iter().enumerate() {
            if let Some((score, highlights)) = score_fields(
                &tokens,
                cmd.label.as_ref(),
                &[cmd.group_title, cmd.keywords],
            ) {
                ranked.push((
                    score,
                    ix,
                    PresentedItem {
                        icon: RowIcon::Command(cmd.group),
                        label: cmd.label.clone(),
                        monospace: false,
                        highlights,
                        subtitle: Some(cmd.group_title.into()),
                        kind_label: None,
                        shortcut: cmd.shortcut.clone(),
                        action: PaletteAction::Command(cmd.id),
                    },
                ));
            }
        }
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        ranked.truncate(MAX_RESULTS);
        if ranked.is_empty() {
            Vec::new()
        } else {
            vec![PresentedSection {
                heading: None,
                items: ranked.into_iter().map(|(_, _, item)| item).collect(),
            }]
        }
    }

    fn search_quick_jump(&self, query: &str) -> Vec<PresentedSection> {
        if query.is_empty() {
            return self.empty_quick_jump_sections();
        }

        let dotted = query.contains('.') && query.chars().any(|c| c != '.');
        let tokens: Vec<&str> = query.split_whitespace().collect();
        let segments: Vec<&str> = if dotted && tokens.len() == 1 {
            query.split('.').collect()
        } else {
            Vec::new()
        };

        let mut ranked: Vec<(i32, u8, usize, PresentedItem)> = Vec::new();
        let mut seq = 0usize;
        let mut push = |score: i32, tie_priority: u8, item: PresentedItem| {
            ranked.push((score, tie_priority, seq, item));
            seq += 1;
        };

        // 1. Open query tabs
        for tab in &self.tabs {
            let subtitle_owned = match (&tab.profile_name, tab.active) {
                (Some(profile), true) => Some(format!("{profile} · Active")),
                (Some(profile), false) => Some(profile.clone()),
                (None, true) => Some("Active".to_owned()),
                (None, false) => None,
            };
            let secondary = tab.profile_name.as_deref().unwrap_or("");
            if let Some((mut score, highlights)) =
                score_fields(&tokens, &tab.title, &[secondary, "tab"])
            {
                if tab.active_profile {
                    score += 120;
                }
                if tab.active {
                    score += 40;
                }
                push(
                    score,
                    0,
                    PresentedItem {
                        icon: RowIcon::Tab,
                        label: tab.title.clone().into(),
                        monospace: false,
                        highlights,
                        subtitle: subtitle_owned.map(Into::into),
                        kind_label: Some("Tab".into()),
                        shortcut: None,
                        action: PaletteAction::Tab(tab.id),
                    },
                );
            }
        }

        // 2. Connections
        for conn in &self.connections {
            if let Some((mut score, highlights)) =
                score_fields(&tokens, &conn.name, &[&conn.detail, "connection"])
            {
                if conn.active {
                    score += 120;
                }
                let subtitle = if conn.active {
                    format!("{} · Active", conn.detail)
                } else {
                    conn.detail.clone()
                };
                push(
                    score,
                    1,
                    PresentedItem {
                        icon: RowIcon::Connection(conn.database_type),
                        label: conn.name.clone().into(),
                        monospace: false,
                        highlights,
                        subtitle: Some(subtitle.into()),
                        kind_label: Some("Connection".into()),
                        shortcut: None,
                        action: PaletteAction::Connection(conn.id),
                    },
                );
            }
        }

        // 3. Workspaces
        for ws in &self.workspaces {
            if let Some((mut score, highlights)) = score_fields(&tokens, &ws.name, &["workspace"]) {
                if ws.active {
                    score += 40;
                }
                push(
                    score,
                    2,
                    PresentedItem {
                        icon: RowIcon::Workspace,
                        label: ws.name.clone().into(),
                        monospace: false,
                        highlights,
                        subtitle: ws.active.then(|| "Current".into()),
                        kind_label: Some("Workspace".into()),
                        shortcut: None,
                        action: PaletteAction::Workspace(ws.id),
                    },
                );
            }
        }

        // 4. dbt resources (models, seeds, snapshots, sources)
        for item in &self.dbt_models {
            let matched = if segments.len() == 2 {
                // Match dotted source names like `shop.orders` directly as well
                // as `schema.label`, `package.label`, and `schema.identifier`.
                let direct_dotted = item
                    .label
                    .split_once('.')
                    .and_then(|(src, name)| score_dotted_pair(&segments, src, name, 1_750));
                let qualified = score_dotted_pair(&segments, &item.schema, &item.label, 1_650)
                    .or_else(|| score_dotted_pair(&segments, &item.package, &item.label, 1_550))
                    .or_else(|| score_dotted_pair(&segments, &item.schema, &item.identifier, 1_500))
                    .map(|(score, _)| {
                        let (_, hl) =
                            fuzzy_score(&item.label, segments[1]).unwrap_or((0, Vec::new()));
                        (score, hl)
                    });
                match (direct_dotted, qualified) {
                    (Some(a), Some(b)) => Some(if a.0 >= b.0 { a } else { b }),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }
            } else {
                let tags = item.tags.join(" ");
                score_fields(
                    &tokens,
                    &item.label,
                    &[
                        &item.identifier,
                        &item.schema,
                        &item.package,
                        &item.profile_name,
                        &tags,
                        "dbt",
                        item.kind.name(),
                        &item.resource_kind,
                    ],
                )
            };
            if let Some((mut score, highlights)) = matched {
                if item.active_profile {
                    score += 120;
                }
                if item.kind == DbtKind::Model {
                    score += 60;
                }
                let subtitle = if self.multiple_connections {
                    format!(
                        "{}.{} · {}",
                        item.schema, item.identifier, item.profile_name
                    )
                } else {
                    format!("{}.{}", item.schema, item.identifier)
                };
                push(
                    score,
                    3,
                    PresentedItem {
                        icon: RowIcon::Dbt,
                        label: item.label.clone().into(),
                        monospace: true,
                        highlights,
                        subtitle: Some(subtitle.into()),
                        kind_label: Some(format!("dbt {}", item.resource_kind).into()),
                        shortcut: None,
                        action: PaletteAction::DbtResource {
                            profile: item.profile,
                            unique_id: item.unique_id.clone(),
                        },
                    },
                );
            }
        }

        // 5. Schemas
        for item in &self.schemas {
            let matched = if segments.len() == 2 {
                score_dotted_pair(&segments, &item.profile_name, &item.schema, 900).map(
                    |(score, _)| {
                        let (_, hl) =
                            fuzzy_score(&item.schema, segments[1]).unwrap_or((0, Vec::new()));
                        (score, hl)
                    },
                )
            } else {
                score_fields(&tokens, &item.schema, &[&item.profile_name, "schema"])
            };
            if let Some((mut score, highlights)) = matched {
                if item.active_profile {
                    score += 120;
                }
                push(
                    score,
                    4,
                    PresentedItem {
                        icon: RowIcon::Schema,
                        label: item.schema.clone().into(),
                        monospace: true,
                        highlights,
                        subtitle: self
                            .multiple_connections
                            .then(|| item.profile_name.clone().into()),
                        kind_label: Some("Schema".into()),
                        shortcut: None,
                        action: PaletteAction::Catalog(CatalogTarget::Schema {
                            profile: item.profile,
                            schema: item.schema.clone(),
                        }),
                    },
                );
            }
        }

        // 6. Tables & Views
        for item in &self.relations {
            let matched = if segments.len() == 2 {
                score_dotted_pair(&segments, &item.schema, &item.relation, 1_750).map(
                    |(score, _)| {
                        let (_, hl) =
                            fuzzy_score(&item.relation, segments[1]).unwrap_or((0, Vec::new()));
                        (score, hl)
                    },
                )
            } else {
                score_fields(&tokens, &item.relation, &[&item.schema, &item.profile_name])
            };
            if let Some((mut score, highlights)) = matched {
                if item.active_profile {
                    score += 120;
                }
                let subtitle = if self.multiple_connections {
                    format!("{} · {}", item.schema, item.profile_name)
                } else {
                    item.schema.clone()
                };
                let (icon, kind_label) = match item.kind {
                    RelationKind::Table => (RowIcon::Table, "Table"),
                    RelationKind::View => (RowIcon::View, "View"),
                };
                push(
                    score,
                    5,
                    PresentedItem {
                        icon,
                        label: item.relation.clone().into(),
                        monospace: true,
                        highlights,
                        subtitle: Some(subtitle.into()),
                        kind_label: Some(kind_label.into()),
                        shortcut: None,
                        action: PaletteAction::Catalog(CatalogTarget::Relation {
                            profile: item.profile,
                            schema: item.schema.clone(),
                            relation: item.relation.clone(),
                        }),
                    },
                );
            }
        }

        // 7. Columns (supports `column`, `table.column`, `schema.table.column`, and `table.`)
        // Keep only the top column matches before building PresentedItem strings
        // so large catalogs (50k+ columns) stay instant.
        let mut column_hits: Vec<(i32, usize, Vec<Range<usize>>)> = Vec::new();
        for (ix, item) in self.columns.iter().enumerate() {
            let matched = if segments.len() == 2 {
                score_column_dotted_two(&segments, &item.relation, &item.column)
            } else if segments.len() == 3 {
                score_column_dotted_three(&segments, &item.schema, &item.relation, &item.column)
            } else {
                score_column_plain(&tokens, item)
            };
            if let Some((mut score, highlights)) = matched {
                if item.active_profile {
                    score += 120;
                }
                // Slightly prefer higher-level objects over columns on identical
                // unqualified scores, while letting dotted `table.column` win.
                if segments.is_empty() {
                    score -= 150;
                }
                column_hits.push((score, ix, highlights));
            }
        }
        if column_hits.len() > MAX_RESULTS {
            column_hits.select_nth_unstable_by(MAX_RESULTS, |a, b| {
                b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1))
            });
            column_hits.truncate(MAX_RESULTS);
        }
        for (score, ix, highlights) in column_hits {
            let item = &self.columns[ix];
            let label = format!("{}.{}", item.relation, item.column);
            let subtitle = if self.multiple_connections {
                format!(
                    "{} · {} · {}",
                    item.data_type, item.schema, item.profile_name
                )
            } else {
                format!("{} · {}", item.data_type, item.schema)
            };
            push(
                score,
                6,
                PresentedItem {
                    icon: RowIcon::Column,
                    label: label.into(),
                    monospace: true,
                    highlights,
                    subtitle: Some(subtitle.into()),
                    kind_label: Some("Column".into()),
                    shortcut: None,
                    action: PaletteAction::Catalog(CatalogTarget::Column {
                        profile: item.profile,
                        schema: item.schema.clone(),
                        relation: item.relation.clone(),
                        column: item.column.clone(),
                        column_ix: Some(item.column_ix),
                    }),
                },
            );
        }

        if ranked.len() > MAX_RESULTS {
            ranked.select_nth_unstable_by(MAX_RESULTS, |a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            });
            ranked.truncate(MAX_RESULTS);
        }
        ranked.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });

        if ranked.is_empty() {
            Vec::new()
        } else {
            vec![PresentedSection {
                heading: None,
                items: ranked.into_iter().map(|(_, _, _, item)| item).collect(),
            }]
        }
    }

    fn empty_quick_jump_sections(&self) -> Vec<PresentedSection> {
        let mut sections = Vec::new();

        if !self.tabs.is_empty() {
            let items = self
                .tabs
                .iter()
                .map(|tab| {
                    let subtitle = match (&tab.profile_name, tab.active) {
                        (Some(profile), true) => Some(format!("{profile} · Active").into()),
                        (Some(profile), false) => Some(profile.clone().into()),
                        (None, true) => Some("Active".into()),
                        (None, false) => None,
                    };
                    PresentedItem {
                        icon: RowIcon::Tab,
                        label: tab.title.clone().into(),
                        monospace: false,
                        highlights: Vec::new(),
                        subtitle,
                        kind_label: None,
                        shortcut: None,
                        action: PaletteAction::Tab(tab.id),
                    }
                })
                .collect();
            sections.push(PresentedSection {
                heading: Some("Tabs"),
                items,
            });
        }

        if !self.connections.is_empty() {
            let items = self
                .connections
                .iter()
                .map(|conn| {
                    let subtitle = if conn.active {
                        format!("{} · Active", conn.detail)
                    } else {
                        conn.detail.clone()
                    };
                    PresentedItem {
                        icon: RowIcon::Connection(conn.database_type),
                        label: conn.name.clone().into(),
                        monospace: false,
                        highlights: Vec::new(),
                        subtitle: Some(subtitle.into()),
                        kind_label: None,
                        shortcut: None,
                        action: PaletteAction::Connection(conn.id),
                    }
                })
                .collect();
            sections.push(PresentedSection {
                heading: Some("Connections"),
                items,
            });
        }

        if !self.workspaces.is_empty() {
            let items = self
                .workspaces
                .iter()
                .map(|ws| PresentedItem {
                    icon: RowIcon::Workspace,
                    label: ws.name.clone().into(),
                    monospace: false,
                    highlights: Vec::new(),
                    subtitle: ws.active.then(|| "Current".into()),
                    kind_label: None,
                    shortcut: None,
                    action: PaletteAction::Workspace(ws.id),
                })
                .collect();
            sections.push(PresentedSection {
                heading: Some("Workspaces"),
                items,
            });
        }

        if !self.dbt_models.is_empty() {
            let mut indices: Vec<usize> = (0..self.dbt_models.len()).collect();
            indices.sort_by_key(|&ix| {
                let item = &self.dbt_models[ix];
                (!item.active_profile, item.kind != DbtKind::Model, ix)
            });
            let items = indices
                .into_iter()
                .take(EMPTY_DBT_LIMIT)
                .map(|ix| {
                    let item = &self.dbt_models[ix];
                    let subtitle = if self.multiple_connections {
                        format!(
                            "{}.{} · {}",
                            item.schema, item.identifier, item.profile_name
                        )
                    } else {
                        format!("{}.{}", item.schema, item.identifier)
                    };
                    PresentedItem {
                        icon: RowIcon::Dbt,
                        label: item.label.clone().into(),
                        monospace: true,
                        highlights: Vec::new(),
                        subtitle: Some(subtitle.into()),
                        kind_label: (item.kind != DbtKind::Model).then(|| item.kind.name().into()),
                        shortcut: None,
                        action: PaletteAction::DbtResource {
                            profile: item.profile,
                            unique_id: item.unique_id.clone(),
                        },
                    }
                })
                .collect();
            sections.push(PresentedSection {
                heading: Some("dbt Models"),
                items,
            });
        }

        if !self.relations.is_empty() {
            let mut indices: Vec<usize> = (0..self.relations.len()).collect();
            indices.sort_by_key(|&ix| (!self.relations[ix].active_profile, ix));
            let items = indices
                .into_iter()
                .take(EMPTY_RELATION_LIMIT)
                .map(|ix| {
                    let item = &self.relations[ix];
                    let subtitle = if self.multiple_connections {
                        format!("{} · {}", item.schema, item.profile_name)
                    } else {
                        item.schema.clone()
                    };
                    let (icon, kind_label) = match item.kind {
                        RelationKind::Table => (RowIcon::Table, None),
                        RelationKind::View => (RowIcon::View, Some("View".into())),
                    };
                    PresentedItem {
                        icon,
                        label: item.relation.clone().into(),
                        monospace: true,
                        highlights: Vec::new(),
                        subtitle: Some(subtitle.into()),
                        kind_label,
                        shortcut: None,
                        action: PaletteAction::Catalog(CatalogTarget::Relation {
                            profile: item.profile,
                            schema: item.schema.clone(),
                            relation: item.relation.clone(),
                        }),
                    }
                })
                .collect();
            sections.push(PresentedSection {
                heading: Some("Tables & Views"),
                items,
            });
        }

        if !self.schemas.is_empty() {
            let mut indices: Vec<usize> = (0..self.schemas.len()).collect();
            indices.sort_by_key(|&ix| (!self.schemas[ix].active_profile, ix));
            let items = indices
                .into_iter()
                .take(EMPTY_SCHEMA_LIMIT)
                .map(|ix| {
                    let item = &self.schemas[ix];
                    PresentedItem {
                        icon: RowIcon::Schema,
                        label: item.schema.clone().into(),
                        monospace: true,
                        highlights: Vec::new(),
                        subtitle: self
                            .multiple_connections
                            .then(|| item.profile_name.clone().into()),
                        kind_label: None,
                        shortcut: None,
                        action: PaletteAction::Catalog(CatalogTarget::Schema {
                            profile: item.profile,
                            schema: item.schema.clone(),
                        }),
                    }
                })
                .collect();
            sections.push(PresentedSection {
                heading: Some("Schemas"),
                items,
            });
        }

        sections
    }
}

/// Match `tokens` across a primary label and secondary metadata fields.
/// Every token must match at least one field; highlights are returned for the
/// primary label.
fn score_fields(
    tokens: &[&str],
    primary: &str,
    secondary: &[&str],
) -> Option<(i32, Vec<Range<usize>>)> {
    if tokens.is_empty() {
        return Some((0, Vec::new()));
    }
    let mut total = 0i32;
    let mut highlights = Vec::new();
    let mut matched_primary = false;
    for &token in tokens {
        if let Some((score, ranges)) = fuzzy_score(primary, token) {
            total += score;
            matched_primary = true;
            highlights.extend(ranges);
        } else {
            let best_secondary = secondary
                .iter()
                .filter(|field| !field.is_empty())
                .filter_map(|field| fuzzy_score(field, token).map(|(score, _)| score))
                .max()?;
            // Secondary-only matches rank below primary matches.
            total += best_secondary - 2_000;
        }
    }
    if matched_primary {
        total += 400;
    }
    Some((total, merge_ranges(highlights)))
}

/// Match a 2-segment dotted query (`a.b` or `a.`) against `(parent, child)`.
fn score_dotted_pair(
    segments: &[&str],
    parent: &str,
    child: &str,
    bonus: i32,
) -> Option<(i32, Vec<Range<usize>>)> {
    let (a, b) = (segments[0], segments[1]);
    if a.is_empty() && b.is_empty() {
        return None;
    }
    let (parent_score, parent_hl) = if a.is_empty() {
        (0, Vec::new())
    } else {
        fuzzy_score(parent, a)?
    };
    let (child_score, child_hl) = if b.is_empty() {
        // Trailing dot like `orders.` lists all children of matching parents.
        (3_000, Vec::new())
    } else {
        fuzzy_score(child, b)?
    };
    let mut combined = parent_hl;
    let offset = parent.len() + 1; // +1 for `.`
    for range in child_hl {
        combined.push((range.start + offset)..(range.end + offset));
    }
    Some((
        (parent_score + child_score) / 2 + bonus,
        merge_ranges(combined),
    ))
}

fn score_column_dotted_two(
    segments: &[&str],
    relation: &str,
    column: &str,
) -> Option<(i32, Vec<Range<usize>>)> {
    score_dotted_pair(segments, relation, column, 1_800)
}

fn score_column_dotted_three(
    segments: &[&str],
    schema: &str,
    relation: &str,
    column: &str,
) -> Option<(i32, Vec<Range<usize>>)> {
    let (a, b, c) = (segments[0], segments[1], segments[2]);
    let s_score = if a.is_empty() {
        0
    } else {
        fuzzy_score(schema, a)?.0
    };
    let (r_score, r_hl) = if b.is_empty() {
        (0, Vec::new())
    } else {
        fuzzy_score(relation, b)?
    };
    let (c_score, c_hl) = if c.is_empty() {
        (3_000, Vec::new())
    } else {
        fuzzy_score(column, c)?
    };
    let mut combined = r_hl;
    let offset = relation.len() + 1;
    for range in c_hl {
        combined.push((range.start + offset)..(range.end + offset));
    }
    Some((
        (s_score + r_score + c_score) / 3 + 2_200,
        merge_ranges(combined),
    ))
}

fn score_column_plain(tokens: &[&str], item: &ColumnItem) -> Option<(i32, Vec<Range<usize>>)> {
    if tokens.is_empty() {
        return None;
    }
    let offset = item.relation.len() + 1;
    let mut total = 0i32;
    let mut highlights = Vec::new();
    let mut matched_column = false;
    for &token in tokens {
        if let Some((score, ranges)) = fuzzy_score(&item.column, token) {
            total += score;
            matched_column = true;
            for range in ranges {
                highlights.push((range.start + offset)..(range.end + offset));
            }
        } else if let Some((score, ranges)) = fuzzy_score(&item.relation, token) {
            total += score - 1_200;
            highlights.extend(ranges);
        } else if let Some((score, _)) = fuzzy_score(&item.schema, token) {
            total += score - 2_200;
        } else if let Some((score, _)) = fuzzy_score(&item.profile_name, token) {
            total += score - 2_500;
        } else {
            return None;
        }
    }
    if matched_column {
        total += 300;
    }
    Some((total, merge_ranges(highlights)))
}

/// Fast, case-insensitive fuzzy match with byte-range highlights.
///
/// Ranks exact matches > prefix > word/segment boundary contiguous > substring
/// > ordered subsequence (preferring word boundaries and tight runs).
pub(crate) fn fuzzy_score(text: &str, needle: &str) -> Option<(i32, Vec<Range<usize>>)> {
    if needle.is_empty() {
        return Some((0, Vec::new()));
    }
    if text.is_empty() {
        return None;
    }
    if text.is_ascii() && needle.is_ascii() {
        return fuzzy_score_ascii(text.as_bytes(), needle.as_bytes());
    }
    fuzzy_score_unicode(text, needle)
}

fn is_ascii_separator(b: u8) -> bool {
    matches!(b, b'_' | b'-' | b'.' | b'/' | b' ' | b':')
}

fn is_ascii_boundary(text: &[u8], ix: usize) -> bool {
    ix == 0
        || is_ascii_separator(text[ix - 1])
        || (text[ix].is_ascii_uppercase() && text[ix - 1].is_ascii_lowercase())
}

fn fuzzy_score_ascii(text: &[u8], needle: &[u8]) -> Option<(i32, Vec<Range<usize>>)> {
    let nlen = needle.len();
    let tlen = text.len();
    if tlen < nlen {
        return None;
    }

    // Fast O(N) rejection check before any scoring/allocation.
    let mut ni = 0;
    for &b in text {
        if b.eq_ignore_ascii_case(&needle[ni]) {
            ni += 1;
            if ni == nlen {
                break;
            }
        }
    }
    if ni < nlen {
        return None;
    }

    let len_penalty = (tlen.saturating_sub(nlen).min(120) as i32) * 8;

    // 1. Exact or prefix match.
    if text[..nlen].eq_ignore_ascii_case(needle) {
        let base = if tlen == nlen { 10_000 } else { 8_200 };
        let range = 0..nlen;
        return Some((base - len_penalty, vec![range]));
    }

    // 2. Contiguous match: prefer a word/segment boundary occurrence if any.
    let first = needle[0].to_ascii_lowercase();
    let mut best_contiguous: Option<(usize, bool)> = None;
    for start in 1..=tlen - nlen {
        if text[start].to_ascii_lowercase() == first
            && text[start + 1..start + nlen].eq_ignore_ascii_case(&needle[1..])
        {
            let boundary = is_ascii_boundary(text, start);
            if boundary {
                best_contiguous = Some((start, true));
                break;
            }
            if best_contiguous.is_none() {
                best_contiguous = Some((start, false));
            }
        }
    }
    if let Some((start, boundary)) = best_contiguous {
        let base = if boundary { 6_800 } else { 5_200 };
        let start_penalty = (start.min(80) as i32) * 12;
        let range = start..start + nlen;
        return Some((base - start_penalty - len_penalty, vec![range]));
    }

    // 3. Ordered subsequence: try starting from word boundaries when possible.
    let mut positions = Vec::with_capacity(nlen);
    let mut cursor = 0usize;
    for &want in needle {
        let want_lo = want.to_ascii_lowercase();
        let mut found = None;
        let mut fallback = None;
        for (ix, &b) in text.iter().enumerate().skip(cursor) {
            if b.to_ascii_lowercase() == want_lo {
                if fallback.is_none() {
                    fallback = Some(ix);
                }
                if ix == cursor || is_ascii_boundary(text, ix) {
                    found = Some(ix);
                    break;
                }
            }
        }
        // Only take a later boundary match if the remaining needle still fits.
        let picked = match found {
            Some(ix) if has_ascii_subsequence(&text[ix + 1..], &needle[positions.len() + 1..]) => {
                ix
            }
            _ => fallback?,
        };
        positions.push(picked);
        cursor = picked + 1;
    }

    let mut score = 3_400i32 - len_penalty;
    let mut prev: Option<usize> = None;
    for &pos in &positions {
        if is_ascii_boundary(text, pos) {
            score += 90;
        }
        if let Some(p) = prev {
            if pos == p + 1 {
                score += 110;
            } else {
                score -= ((pos - p - 1).min(40) as i32) * 15;
            }
        } else {
            score -= (pos.min(40) as i32) * 10;
        }
        prev = Some(pos);
    }
    let ranges = positions.into_iter().map(|ix| ix..ix + 1).collect();
    Some((score, merge_ranges(ranges)))
}

fn has_ascii_subsequence(text: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut ni = 0;
    for &b in text {
        if b.eq_ignore_ascii_case(&needle[ni]) {
            ni += 1;
            if ni == needle.len() {
                return true;
            }
        }
    }
    false
}

fn lower_char(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn is_char_separator(c: char) -> bool {
    matches!(c, '_' | '-' | '.' | '/' | ' ' | ':')
}

fn is_char_boundary(chars: &[(usize, usize, char, bool)], ix: usize) -> bool {
    ix == 0 || is_char_separator(chars[ix - 1].2) || (chars[ix].3 && !chars[ix - 1].3)
}

fn fuzzy_score_unicode(text: &str, needle: &str) -> Option<(i32, Vec<Range<usize>>)> {
    let chars: Vec<(usize, usize, char, bool)> = text
        .char_indices()
        .map(|(start, ch)| {
            (
                start,
                start + ch.len_utf8(),
                lower_char(ch),
                ch.is_uppercase(),
            )
        })
        .collect();
    let wanted: Vec<char> = needle.chars().map(lower_char).collect();
    let tlen = chars.len();
    let nlen = wanted.len();
    if tlen < nlen {
        return None;
    }

    let len_penalty = (tlen.saturating_sub(nlen).min(120) as i32) * 8;

    // 1. Exact or prefix match.
    if chars[..nlen]
        .iter()
        .zip(&wanted)
        .all(|((_, _, c, _), w)| c == w)
    {
        let base = if tlen == nlen { 10_000 } else { 8_200 };
        let range = chars[0].0..chars[nlen - 1].1;
        return Some((base - len_penalty, vec![range]));
    }

    // 2. Contiguous match.
    let mut best_contiguous: Option<(usize, bool)> = None;
    for start in 1..=tlen - nlen {
        if chars[start..start + nlen]
            .iter()
            .zip(&wanted)
            .all(|((_, _, c, _), w)| c == w)
        {
            let boundary = is_char_boundary(&chars, start);
            if boundary {
                best_contiguous = Some((start, true));
                break;
            }
            if best_contiguous.is_none() {
                best_contiguous = Some((start, false));
            }
        }
    }
    if let Some((start, boundary)) = best_contiguous {
        let base = if boundary { 6_800 } else { 5_200 };
        let start_penalty = (start.min(80) as i32) * 12;
        let range = chars[start].0..chars[start + nlen - 1].1;
        return Some((base - start_penalty - len_penalty, vec![range]));
    }

    // 3. Ordered subsequence.
    let mut positions = Vec::with_capacity(nlen);
    let mut cursor = 0usize;
    for &want in &wanted {
        let mut found = None;
        for (ix, &(_, _, ch, _)) in chars.iter().enumerate().skip(cursor) {
            if ch == want {
                found = Some(ix);
                break;
            }
        }
        let picked = found?;
        positions.push(picked);
        cursor = picked + 1;
    }

    let mut score = 3_400i32 - len_penalty;
    let mut prev: Option<usize> = None;
    for &pos in &positions {
        if is_char_boundary(&chars, pos) {
            score += 90;
        }
        if let Some(p) = prev {
            if pos == p + 1 {
                score += 110;
            } else {
                score -= ((pos - p - 1).min(40) as i32) * 15;
            }
        } else {
            score -= (pos.min(40) as i32) * 10;
        }
        prev = Some(pos);
    }
    let ranges = positions
        .into_iter()
        .map(|ix| chars[ix].0..chars[ix].1)
        .collect();
    Some((score, merge_ranges(ranges)))
}

fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if range.is_empty() {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
            continue;
        }
        merged.push(range);
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::core::prelude::v1::test;

    fn sample_snapshot() -> PaletteSnapshot {
        let p1 = Uuid::new_v4();
        let p2 = Uuid::new_v4();
        let t1 = Uuid::new_v4();
        let t2 = Uuid::new_v4();
        let w1 = Uuid::new_v4();
        let w2 = Uuid::new_v4();
        PaletteSnapshot {
            multiple_connections: true,
            workspaces: vec![
                WorkspaceItem {
                    id: w1,
                    name: "Analytics".into(),
                    active: true,
                },
                WorkspaceItem {
                    id: w2,
                    name: "Finance".into(),
                    active: false,
                },
            ],
            tabs: vec![
                TabItem {
                    id: t1,
                    title: "Daily Revenue".into(),
                    profile_name: Some("Rivendell".into()),
                    active: true,
                    active_profile: true,
                },
                TabItem {
                    id: t2,
                    title: "Отчёт по заказам".into(),
                    profile_name: Some("Warehouse".into()),
                    active: false,
                    active_profile: false,
                },
            ],
            connections: vec![
                ConnectionItem {
                    id: p1,
                    name: "Rivendell".into(),
                    database_type: DatabaseType::Postgres,
                    detail: "PostgreSQL · analytics".into(),
                    active: true,
                },
                ConnectionItem {
                    id: p2,
                    name: "Warehouse".into(),
                    database_type: DatabaseType::Trino,
                    detail: "Trino · hive".into(),
                    active: false,
                },
            ],
            dbt_models: vec![
                DbtItem {
                    profile: p1,
                    profile_name: "Rivendell".into(),
                    unique_id: "model.jaffle.stg_orders".into(),
                    label: "stg_orders".into(),
                    kind: DbtKind::Model,
                    resource_kind: "table".into(),
                    schema: "analytics".into(),
                    identifier: "orders".into(),
                    package: "jaffle".into(),
                    tags: vec!["finance".into()],
                    active_profile: true,
                },
                DbtItem {
                    profile: p1,
                    profile_name: "Rivendell".into(),
                    unique_id: "source.warehouse.shop.orders".into(),
                    label: "shop.orders".into(),
                    kind: DbtKind::Source,
                    resource_kind: "source".into(),
                    schema: "landing".into(),
                    identifier: "raw_orders".into(),
                    package: "warehouse".into(),
                    tags: Vec::new(),
                    active_profile: true,
                },
            ],
            schemas: vec![SchemaItem {
                profile: p1,
                profile_name: "Rivendell".into(),
                schema: "analytics".into(),
                active_profile: true,
            }],
            relations: vec![
                RelationItem {
                    profile: p1,
                    profile_name: "Rivendell".into(),
                    schema: "analytics".into(),
                    relation: "orders".into(),
                    kind: RelationKind::Table,
                    active_profile: true,
                },
                RelationItem {
                    profile: p1,
                    profile_name: "Rivendell".into(),
                    schema: "analytics".into(),
                    relation: "order_totals".into(),
                    kind: RelationKind::View,
                    active_profile: true,
                },
            ],
            columns: vec![
                ColumnItem {
                    profile: p1,
                    profile_name: "Rivendell".into(),
                    schema: "analytics".into(),
                    relation: "orders".into(),
                    column: "customer_id".into(),
                    column_ix: 0,
                    data_type: "BIGINT".into(),
                    active_profile: true,
                },
                ColumnItem {
                    profile: p1,
                    profile_name: "Rivendell".into(),
                    schema: "analytics".into(),
                    relation: "orders".into(),
                    column: "order_total".into(),
                    column_ix: 1,
                    data_type: "NUMERIC".into(),
                    active_profile: true,
                },
            ],
            commands: vec![
                CommandEntry {
                    id: "run_query",
                    label: "Run Query".into(),
                    group: shortcuts::Group::Query,
                    group_title: "Query",
                    shortcut: shortcuts::keystroke("secondary-enter"),
                    keywords: "execute sql",
                },
                CommandEntry {
                    id: "format_sql",
                    label: "Format SQL".into(),
                    group: shortcuts::Group::Query,
                    group_title: "Query",
                    shortcut: shortcuts::keystroke("alt-secondary-l"),
                    keywords: "prettify beautify",
                },
                CommandEntry {
                    id: "toggle_results",
                    label: "Toggle Results".into(),
                    group: shortcuts::Group::Results,
                    group_title: "Results",
                    shortcut: shortcuts::keystroke("secondary-j"),
                    keywords: "hide show",
                },
            ],
        }
    }

    #[test]
    fn parse_query_switches_modes_on_greater_than_prefix() {
        assert_eq!(parse_query(""), (PaletteMode::QuickJump, ""));
        assert_eq!(
            parse_query("orders.id"),
            (PaletteMode::QuickJump, "orders.id")
        );
        assert_eq!(parse_query(">"), (PaletteMode::Commands, ""));
        assert_eq!(
            parse_query("  >  format "),
            (PaletteMode::Commands, "format")
        );
        assert_eq!(parse_query("a > b"), (PaletteMode::QuickJump, "a > b"));
    }

    #[test]
    fn fuzzy_score_ranks_exact_prefix_boundary_substring_and_subsequence() {
        let exact = fuzzy_score("orders", "orders").unwrap().0;
        let prefix_exact = fuzzy_score("orders_v2", "orders").unwrap().0;
        let boundary = fuzzy_score("stg_orders", "orders").unwrap().0;
        let substring = fuzzy_score("myorders", "orders").unwrap().0;
        let subseq = fuzzy_score("customer_id", "cid").unwrap().0;
        let loose_subseq = fuzzy_score("order_totals", "orders").unwrap().0;
        assert!(exact > prefix_exact);
        assert!(prefix_exact > boundary);
        assert!(boundary > substring);
        assert!(substring > subseq);
        assert!(substring > loose_subseq);
        assert!(fuzzy_score("bookings", "xyz").is_none());
    }

    #[test]
    fn fuzzy_score_handles_unicode_and_cyrillic_byte_boundaries() {
        let (score, ranges) = fuzzy_score("Отчёт по заказам", "заказ").unwrap();
        assert!(score > 0);
        assert_eq!(ranges.len(), 1);
        let highlighted = &"Отчёт по заказам"[ranges[0].clone()];
        assert_eq!(highlighted, "заказ");
    }

    #[test]
    fn quick_jump_matches_dotted_table_column_and_trailing_dot() {
        let snap = sample_snapshot();
        let sections = snap.search_quick_jump("orders.cust");
        assert_eq!(sections.len(), 1);
        let top = &sections[0].items[0];
        assert_eq!(top.label.as_ref(), "orders.customer_id");
        assert!(matches!(
            top.action,
            PaletteAction::Catalog(CatalogTarget::Column { .. })
        ));

        // Trailing dot lists columns of the matching table.
        let trailing = snap.search_quick_jump("orders.");
        assert_eq!(trailing.len(), 1);
        assert!(
            trailing[0]
                .items
                .iter()
                .any(|item| item.label.as_ref() == "orders.customer_id")
        );
        assert!(
            trailing[0]
                .items
                .iter()
                .any(|item| item.label.as_ref() == "orders.order_total")
        );

        // 3-segment schema.table.column match.
        let three = snap.search_quick_jump("an.ord.tot");
        assert_eq!(three[0].items[0].label.as_ref(), "orders.order_total");
    }

    #[test]
    fn quick_jump_finds_all_target_kinds() {
        let snap = sample_snapshot();
        assert!(matches!(
            snap.search_quick_jump("Daily Revenue")[0].items[0].action,
            PaletteAction::Tab(_)
        ));
        assert!(matches!(
            snap.search_quick_jump("Rivendell")[0].items[0].action,
            PaletteAction::Connection(_)
        ));
        assert!(matches!(
            snap.search_quick_jump("Finance")[0].items[0].action,
            PaletteAction::Workspace(_)
        ));
        assert!(matches!(
            snap.search_quick_jump("stg_orders")[0].items[0].action,
            PaletteAction::DbtResource { .. }
        ));
        assert!(matches!(
            snap.search_quick_jump("shop.orders")[0].items[0].action,
            PaletteAction::DbtResource { ref unique_id, .. } if unique_id == "source.warehouse.shop.orders"
        ));
        assert!(matches!(
            snap.search_quick_jump("analytics.orders")[0].items[0].action,
            PaletteAction::Catalog(CatalogTarget::Relation { .. })
        ));
        assert!(matches!(
            snap.search_quick_jump("analytics")[0].items[0].action,
            PaletteAction::Catalog(CatalogTarget::Schema { .. })
        ));
        assert!(matches!(
            snap.search_quick_jump("Отчёт")[0].items[0].action,
            PaletteAction::Tab(_)
        ));
    }

    #[test]
    fn empty_quick_jump_groups_sections_and_omits_columns() {
        let snap = sample_snapshot();
        let sections = snap.search_quick_jump("");
        let headings: Vec<&str> = sections.iter().filter_map(|s| s.heading).collect();
        assert_eq!(
            headings,
            vec![
                "Tabs",
                "Connections",
                "Workspaces",
                "dbt Models",
                "Tables & Views",
                "Schemas",
            ]
        );
    }

    #[test]
    fn command_search_groups_when_empty_and_ranks_with_keywords() {
        let snap = sample_snapshot();
        let empty = snap.search_commands("");
        let headings: Vec<&str> = empty.iter().filter_map(|s| s.heading).collect();
        assert_eq!(headings, vec!["Query", "Results"]);

        let results = snap.search_commands("prettify");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].items[0].label.as_ref(), "Format SQL");
        assert!(results[0].items[0].shortcut.is_some());
    }

    #[test]
    fn large_column_catalog_search_caps_results_cleanly() {
        let p = Uuid::new_v4();
        let columns: Vec<ColumnItem> = (0..10_000)
            .map(|ix| ColumnItem {
                profile: p,
                profile_name: "Prod".into(),
                schema: "analytics".into(),
                relation: format!("events_{}", ix / 50),
                column: format!("metric_col_{}", ix % 50),
                column_ix: ix % 50,
                data_type: "BIGINT".into(),
                active_profile: true,
            })
            .collect();
        let snap = PaletteSnapshot {
            columns,
            ..PaletteSnapshot::default()
        };
        let found = snap.search_quick_jump("events_42.metric_col_7");
        assert_eq!(found.len(), 1);
        assert!(found[0].items.len() <= MAX_RESULTS);
        assert_eq!(found[0].items[0].label.as_ref(), "events_42.metric_col_7");
    }
}
