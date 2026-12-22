//! Command Palette (`⇧⌘P`) and Quick Jump (`⌘K`).
//!
//! Both modes share one modal built on GPUI Kit's `Dialog` and `Command`.
//! Typing `>` switches to Commands; removing `>` returns to Quick Jump.
//! Search runs offline against an in-memory snapshot of open tabs,
//! connections, workspaces, cached catalog schemas/tables/columns, dbt
//! resources, and Qrow commands with their current shortcuts.

use super::catalog_tree::{CatalogTarget, display_type};
use super::dbt::DbtLookup;
use super::shortcuts;
use super::*;
use crate::catalog::{Catalog, CatalogColumn, RelationKind};
use crate::model::DatabaseType;
use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::component::tooltip::{ManagedTooltipExt as _, Tooltip};
use gpui_kit::component::{
    ActiveTheme as _, ElementExt as _, Icon, IndexPath, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    command::{Command, CommandGroup, CommandItem, CommandState},
    h_flex,
    kbd::Kbd,
    tag::Tag,
    v_flex,
};
use std::{
    cell::Cell,
    cmp::{Ordering as CmpOrdering, Reverse},
    collections::BinaryHeap,
    ops::Range,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// Maximum ranked matches installed into `Command` per query so virtual-list
/// row measurement stays instant even with hundreds of thousands of columns.
const MAX_RESULTS: usize = 50;

/// Snapshots with at most this many catalog relations + dbt entries run search
/// synchronously to avoid an unnecessary thread hop on tiny workspaces.
const SYNC_SEARCH_ITEM_LIMIT: usize = 250;

/// Maximum items per catalog/dbt category when the Quick Jump query is empty.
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
    /// A dbt resource, at the definition of `column` when it has one.
    DbtResource {
        profile: Uuid,
        unique_id: String,
        column: Option<String>,
    },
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
    /// Search text for the type, the database or host, and the read-only state.
    detail: String,
    /// The database name, or the host when the database is empty.
    location: Option<String>,
    read_only: bool,
    active: bool,
}

#[derive(Clone)]
struct CatalogProfile {
    id: Uuid,
    name: String,
    active: bool,
    /// The dbt resources of the tables of the connection.
    dbt: Option<Arc<DbtLookup>>,
}

/// Connections that share one immutable `Arc<Catalog>`.
///
/// Grouping by `Arc` pointer lets snapshot creation run in O(connections) with
/// zero catalog string clones and lets Quick Jump score shared schemas, tables,
/// and columns once instead of once per connection.
#[derive(Clone)]
struct CatalogGroup {
    catalog: Arc<Catalog>,
    profiles: Vec<CatalogProfile>,
}

#[derive(Clone, Debug)]
struct CommandEntry {
    id: &'static str,
    label: SharedString,
    group: shortcuts::Group,
    group_title: &'static str,
    shortcut: Option<Keystroke>,
    keywords: &'static str,
    /// Why the command cannot act on the current state, for the palette.
    unavailable: Option<SharedString>,
}

/// Zero-copy in-memory snapshot of everything searchable by the palette.
#[derive(Clone, Default)]
struct PaletteSnapshot {
    multiple_connections: bool,
    workspaces: Vec<WorkspaceItem>,
    tabs: Vec<TabItem>,
    connections: Vec<ConnectionItem>,
    catalog_groups: Vec<CatalogGroup>,
    commands: Vec<CommandEntry>,
}

impl PaletteSnapshot {
    /// True when the snapshot is small enough that synchronous search finishes
    /// well under a millisecond without spawning a background task.
    fn is_small(&self) -> bool {
        let mut count = 0usize;
        for group in &self.catalog_groups {
            for schema in group.catalog.schemas.values() {
                if let Some(rels) = &schema.relations {
                    count += rels.len();
                    if count > SYNC_SEARCH_ITEM_LIMIT {
                        return false;
                    }
                }
            }
        }
        true
    }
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
    Command(shortcuts::Group),
}

/// One level of a row's location, such as a connection, schema, or table.
#[derive(Clone, Debug, Default)]
struct PathSegment {
    text: SharedString,
    highlights: Vec<Range<usize>>,
}

#[derive(Clone, Debug)]
struct PresentedItem {
    icon: RowIcon,
    label: SharedString,
    monospace: bool,
    highlights: Vec<Range<usize>>,
    /// Muted text after the label, such as a column type or a command group.
    detail: Option<SharedString>,
    /// The location of the item, outermost level first, on a second line.
    path: Vec<PathSegment>,
    /// States such as "Active", shown as tags after the label.
    tags: Vec<SharedString>,
    kind_label: Option<SharedString>,
    shortcut: Option<Keystroke>,
    /// The command cannot act on the current state: the row is muted, and
    /// its kind label tells why.
    dimmed: bool,
    action: PaletteAction,
}

#[derive(Clone, Debug)]
struct PresentedSection {
    heading: Option<&'static str>,
    items: Vec<PresentedItem>,
}

/// The motion settings of the palette.
#[derive(Clone, Copy)]
struct PaletteMotion {
    /// **Smooth Caret** of the editor, for the search field.
    caret: bool,
    /// **Smooth Transitions**, for the list and the dialog.
    transitions: bool,
}

/// Retained state of the open Command Palette / Quick Jump modal.
pub(super) struct PaletteView {
    qrow: WeakEntity<Qrow>,
    command_state: Entity<CommandState>,
    snapshot: Arc<PaletteSnapshot>,
    smooth_caret: bool,
    /// Whether the palette animates: **Smooth Transitions** is on.
    smooth: bool,
    /// Counts the result sets, so that the list knows new results.
    results_revision: u64,
    /// The mode of the shown results.
    results_mode: PaletteMode,
    /// Whether the list fades in the newest results: they are of another
    /// mode. Results that follow typing do not fade.
    fade_results: bool,
    /// When the palette started to fade out after a dismissal.
    closing_since: Option<std::time::Instant>,
    editor_font_family: SharedString,
    applied_query: SharedString,
    displayed_query: SharedString,
    /// True once `self.sections` for `displayed_query` has been passed into
    /// `Command` during `render`. Until then, `CommandState` may still hold an
    /// older (possibly empty) model.
    model_synced: bool,
    mode: PaletteMode,
    sections: Vec<PresentedSection>,
    search_gen: Arc<AtomicU64>,
    _search_task: Option<Task<()>>,
    _observer: Subscription,
}

impl PaletteView {
    fn new(
        qrow: WeakEntity<Qrow>,
        snapshot: Arc<PaletteSnapshot>,
        initial_mode: PaletteMode,
        motion: PaletteMotion,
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
                this.schedule_search(query, cx);
            }
        });
        let mut view = Self {
            qrow,
            command_state,
            snapshot,
            smooth_caret: motion.caret,
            smooth: motion.transitions,
            results_revision: 0,
            results_mode: initial_mode,
            fade_results: false,
            closing_since: None,
            editor_font_family,
            applied_query: SharedString::default(),
            displayed_query: SharedString::default(),
            model_synced: false,
            mode: initial_mode,
            sections: Vec::new(),
            search_gen: Arc::new(AtomicU64::new(0)),
            _search_task: None,
            _observer: observer,
        };
        view.schedule_search(initial_query, cx);
        view
    }

    /// Replace the snapshot when a lazy catalog cache or dbt manifest finishes
    /// loading while the palette is open.
    fn refresh_snapshot(&mut self, snapshot: Arc<PaletteSnapshot>, cx: &mut Context<Self>) {
        self.snapshot = snapshot;
        let query = self.command_state.read(cx).query(cx);
        self.schedule_search(query, cx);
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
            self.schedule_search(next, cx);
        }
    }

    pub(super) fn mode(&self) -> PaletteMode {
        self.mode
    }

    /// Whether the palette fades out after a dismissal.
    fn closing(&self) -> bool {
        self.closing_since.is_some()
    }

    /// The opacity of the closing palette at `now`, from 1 to 0.
    fn fade(&self, now: std::time::Instant, cx: &App) -> f32 {
        let Some(since) = self.closing_since else {
            return 1.;
        };
        let duration = cx.theme().motion_tokens().duration_fast.as_secs_f32();
        let time = (now.saturating_duration_since(since).as_secs_f32() / duration).min(1.);
        1. - time * time
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.command_state
            .update(cx, |state, cx| state.focus(window, cx));
    }

    fn schedule_search(&mut self, raw_query: SharedString, cx: &mut Context<Self>) {
        let generation = self.search_gen.fetch_add(1, Ordering::Relaxed) + 1;
        let previous_mode = self.mode;
        self.applied_query = raw_query.clone();
        let (mode, term) = parse_query(self.applied_query.as_ref());
        self.mode = mode;

        if mode == PaletteMode::Commands || term.is_empty() || self.snapshot.is_small() {
            self._search_task = None;
            self.sections = match mode {
                PaletteMode::QuickJump => self.snapshot.search_quick_jump(term),
                PaletteMode::Commands => self.snapshot.search_commands(term),
            };
            self.displayed_query = raw_query;
            self.model_synced = false;
            self.results_revision += 1;
            self.fade_results = self.results_mode != mode;
            self.results_mode = mode;
            cx.notify();
            return;
        }

        // Update placeholder/footer immediately if the user switched modes.
        if mode != previous_mode {
            cx.notify();
        }

        let snapshot = Arc::clone(&self.snapshot);
        let cancel = Arc::clone(&self.search_gen);
        let term_owned = term.to_owned();
        let bg = cx.background_executor().spawn(async move {
            snapshot.search_quick_jump_cancellable(&term_owned, Some((&cancel, generation)))
        });

        self._search_task = Some(cx.spawn(async move |this, cx| {
            let Some(sections) = bg.await else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                if view.search_gen.load(Ordering::Relaxed) != generation {
                    return;
                }
                view.sections = sections;
                view.displayed_query = raw_query;
                view.model_synced = false;
                view.results_revision += 1;
                view.fade_results = view.results_mode != PaletteMode::QuickJump;
                view.results_mode = PaletteMode::QuickJump;
                cx.notify();
            });
        }));
    }

    fn action_at(&self, index: IndexPath) -> Option<PaletteAction> {
        self.sections
            .get(index.section)
            .and_then(|section| section.items.get(index.row))
            .map(|item| item.action.clone())
    }

    fn has_pending_search(&self, cx: &App) -> bool {
        !self.model_synced || self.command_state.read(cx).query(cx) != self.displayed_query
    }

    /// Resolve the confirmed action synchronously if a background search for
    /// the latest keystrokes is still in flight or has not rendered into
    /// `CommandState` yet, so pressing Enter quickly never confirms a stale row.
    fn resolve_confirm_action(&self, index: IndexPath, cx: &App) -> Option<PaletteAction> {
        let current = self.command_state.read(cx).query(cx);
        if current == self.displayed_query {
            return if self.model_synced {
                self.action_at(index)
            } else {
                self.sections
                    .first()
                    .and_then(|section| section.items.first())
                    .map(|item| item.action.clone())
            };
        }
        let (mode, term) = parse_query(current.as_ref());
        let sections = match mode {
            PaletteMode::QuickJump => self.snapshot.search_quick_jump(term),
            PaletteMode::Commands => self.snapshot.search_commands(term),
        };
        sections
            .first()
            .and_then(|section| section.items.first())
            .map(|item| item.action.clone())
    }

    fn render_row_content(
        row_key: SharedString,
        item: &PresentedItem,
        mono_font: &SharedString,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let monospace = item.monospace;
        // An unavailable command looks like a disabled control: its icon and
        // name are at half the muted color. The reason stays readable.
        let disabled_color = theme.muted_foreground.opacity(0.5);
        // A bold run in a proportional font is wider than the regular run that
        // text truncation measures, so only a monospace label turns bold.
        let bold = monospace.then_some(FontWeight::SEMIBOLD);
        let label = truncated_text(
            format!("palette-label-{row_key}").into(),
            item.label.clone(),
            item.highlights.clone(),
            HighlightStyle {
                color: Some(if item.dimmed {
                    disabled_color
                } else {
                    theme.primary
                }),
                font_weight: bold,
                ..HighlightStyle::default()
            },
        );

        let first_line = h_flex()
            .w_full()
            .min_w_0()
            .line_height(rems(1.25))
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_none()
                    .when(item.dimmed, |el| el.opacity(0.5))
                    .child(render_row_icon(item.icon, cx)),
            )
            .child(
                h_flex()
                    .flex_initial()
                    .min_w_0()
                    .when(item.dimmed, |el| el.text_color(disabled_color))
                    // The type belongs to the name: the gap of parts of one item.
                    .gap_1()
                    .items_baseline()
                    .when(monospace, |el| el.font_family(mono_font.clone()))
                    .child(label)
                    .when_some(item.detail.clone(), |line, detail| {
                        // A long type, such as a nested `row(...)`, is cut so
                        // that the name keeps most of the line.
                        line.child(
                            div()
                                .flex_initial()
                                .min_w_0()
                                .max_w(rems(12.))
                                .text_color(theme.muted_foreground)
                                .child(truncated_text(
                                    format!("palette-detail-{row_key}").into(),
                                    detail,
                                    Vec::new(),
                                    HighlightStyle::default(),
                                )),
                        )
                    }),
            )
            .children(item.tags.iter().map(|tag| {
                Tag::secondary()
                    .small()
                    .flex_none()
                    .child(tag.clone())
                    .into_any_element()
            }))
            .child(div().flex_1())
            .when_some(item.shortcut.clone(), |row, keystroke| {
                let text = Kbd::format(&keystroke);
                row.child(
                    div()
                        .id(SharedString::from(format!("palette-shortcut-{row_key}")))
                        .test_support()
                        .aria_label(text)
                        .flex_none()
                        .child(Kbd::new(keystroke).outline()),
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
            });

        let path_style = HighlightStyle {
            color: Some(theme.foreground),
            font_weight: bold,
            ..HighlightStyle::default()
        };
        let separator_color = theme.muted_foreground.opacity(0.6);
        let mut path_children: Vec<AnyElement> = Vec::new();
        for (ix, segment) in item.path.iter().enumerate() {
            if ix > 0 {
                path_children.push(
                    div()
                        .flex_none()
                        .px_1p5()
                        .text_color(separator_color)
                        .child("/")
                        .into_any_element(),
                );
            }
            path_children.push(
                truncated_text(
                    format!("palette-path-{row_key}-{ix}").into(),
                    segment.text.clone(),
                    segment.highlights.clone(),
                    path_style,
                )
                .into_any_element(),
            );
        }

        v_flex()
            .flex_1()
            .min_w_0()
            .pr_2()
            .child(first_line)
            .when(!path_children.is_empty(), |row| {
                row.child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .pl_6()
                        .line_height(rems(1.))
                        .items_center()
                        .when(monospace, |el| el.font_family(mono_font.clone()))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .children(path_children),
                )
            })
            .into_any_element()
    }
}

/// A keystroke that `Kbd` prints as written.
fn literal_key(key: &str) -> Keystroke {
    Keystroke {
        key: key.to_owned(),
        ..Keystroke::default()
    }
}

/// Keys and the action they do, for the footer.
fn footer_hint(keys: &[&str], action: &'static str) -> impl IntoElement {
    h_flex()
        .gap_1p5()
        .items_center()
        .child(
            h_flex()
                .gap_0p5()
                .children(keys.iter().map(|key| Kbd::new(literal_key(key)).outline())),
        )
        .child(action)
}

/// Text that ends with an ellipsis when it does not fit, and then shows its
/// full text in a tooltip.
fn truncated_text(
    id: SharedString,
    text: SharedString,
    highlights: Vec<Range<usize>>,
    style: HighlightStyle,
) -> impl IntoElement {
    let cut = Rc::new(Cell::new(false));
    let measure_text = text.clone();
    let tooltip_text = text.clone();
    let weight = style.font_weight;
    let body = if highlights.is_empty() {
        text.into_any_element()
    } else {
        let runs: Vec<(Range<usize>, HighlightStyle)> = highlights
            .iter()
            .cloned()
            .map(|range| (range, style))
            .collect();
        StyledText::new(text)
            .with_highlights(runs)
            .into_any_element()
    };
    div()
        .id(id)
        .flex_initial()
        .min_w_0()
        .overflow_hidden()
        .managed_tooltip_when(
            {
                let cut = cut.clone();
                move || cut.get()
            },
            move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx),
        )
        .child(
            div()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(body)
                .on_prepaint(move |bounds, window, _| {
                    let width =
                        measure_highlighted_width(&measure_text, &highlights, weight, window);
                    cut.set(bounds.size.width + px(0.5) < width);
                }),
        )
        .test_support()
}

/// Measure `text` in the current drawn font style, applying `weight` to
/// highlighted ranges so truncation detection matches the painted label.
fn measure_highlighted_width(
    text: &SharedString,
    highlights: &[Range<usize>],
    weight: Option<FontWeight>,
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
            if let Some(weight) = weight {
                run.font.weight = weight;
            }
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
        self.model_synced = true;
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
            .smooth(self.smooth)
            .results_revision(self.results_revision)
            .fade_new_results(self.fade_results)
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
                    .read_with(cx, |view, cx| view.resolve_confirm_action(index, cx))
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
                    PaletteMode::QuickJump => ("Commands", PaletteMode::Commands),
                    PaletteMode::Commands => ("Quick Jump", PaletteMode::QuickJump),
                };
                let open_label = match mode {
                    PaletteMode::QuickJump => "Open",
                    PaletteMode::Commands => "Run",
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
                            .when(mode == PaletteMode::QuickJump, |button| {
                                button.child(Kbd::new(literal_key(">")).outline())
                            })
                            .on_click(move |_, window, cx| {
                                let _ = switch_view.update(cx, |view, cx| {
                                    view.set_mode(next_mode, window, cx);
                                });
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(footer_hint(&["up", "down"], "Navigate"))
                            .child(footer_hint(&["enter"], open_label))
                            // `esc` is not a key name, so `Kbd` prints it as
                            // written ("Esc") instead of the ⎋ glyph.
                            .child(footer_hint(&["esc"], "Close")),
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
            .capture_action(cx.listener(
                |this, _: &gpui_kit::base::actions::Confirm, window, cx| {
                    // If a background search is still in flight or has not yet
                    // rendered into CommandState (which may still hold an empty
                    // model with no selected row), resolve and confirm the top
                    // match for the current query directly.
                    if !this.has_pending_search(cx) {
                        return;
                    }
                    cx.stop_propagation();
                    let Some(action) = this.resolve_confirm_action(IndexPath::default(), cx) else {
                        return;
                    };
                    let qrow = this.qrow.clone();
                    let _ = qrow.update(cx, |this, cx| this.close_palette(window, cx));
                    window.defer(cx, move |window, cx| {
                        let _ = qrow.update(cx, |this, cx| {
                            this.execute_palette_action(action, window, cx);
                        });
                    });
                },
            ))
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
                    let _ = qrow_keys.update(cx, |this, cx| this.dismiss_palette(window, cx));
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

    /// Close the palette without a choice. With **Smooth Transitions**, the
    /// palette fades out first.
    fn dismiss_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.fade_out_palette(window, cx) {
            self.close_palette(window, cx);
        }
    }

    /// Start to fade out the palette, and close it at the end of the fade.
    /// Return `false` when the palette does not fade, so that it closes at
    /// once.
    fn fade_out_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(palette) = self.palette.clone() else {
            return false;
        };
        if !palette.read(cx).smooth || cx.reduce_motion() {
            return false;
        }
        if palette.read(cx).closing() {
            return true;
        }
        let now = cx.background_executor().now();
        palette.update(cx, |view, cx| {
            view.closing_since = Some(now);
            cx.notify();
        });
        let duration = cx.theme().motion_tokens().duration_fast;
        let closing = palette.entity_id();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Only the palette that faded closes, not a newer one.
                if this
                    .palette
                    .as_ref()
                    .is_some_and(|palette| palette.entity_id() == closing)
                {
                    this.close_palette(window, cx);
                }
            });
        })
        .detach();
        true
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            if let Some(dialog) = self.palette_dialog.take() {
                close_own_dialog(&dialog, window, cx);
            }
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
        // The question covers an open palette and keeps the keyboard.
        if self.quit_question_open() {
            return;
        }
        self.cancel_auto_completion();
        // A palette that fades out is gone for the user: the new one opens.
        if self
            .palette
            .as_ref()
            .is_some_and(|palette| palette.read(cx).closing())
        {
            self.close_palette(window, cx);
        }
        if let Some(palette) = self.palette.clone() {
            if palette.read(cx).mode() == mode {
                self.dismiss_palette(window, cx);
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
        let smooth = self.settings.smooth_transitions;
        let editor_font: SharedString = self.settings.editor_font_family.clone().into();
        let weak = cx.weak_entity();
        let view = cx.new(|cx| {
            PaletteView::new(
                weak.clone(),
                snapshot,
                mode,
                PaletteMotion {
                    caret: smooth_caret,
                    transitions: smooth,
                },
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
            let now = cx.background_executor().now();
            let fade = view.read(cx).fade(now, cx);
            if fade < 1. {
                window.request_animation_frame();
            }
            let cancel = close.clone();
            dialog
                .w(width)
                .p_0()
                .bg(cx.theme().popover)
                .close_button(false)
                .overlay_closable(true)
                .animated(smooth && !cx.reduce_motion())
                .fade(fade)
                // Escape and a click outside fade the palette out first.
                .on_cancel(move |_, window, cx| {
                    !cancel
                        .update(cx, |this, cx| this.fade_out_palette(window, cx))
                        .unwrap_or(false)
                })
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
        self.palette_dialog = Root::read(window, cx).dialog_focus_handle().cloned();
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

    fn palette_snapshot(&self, cx: &App) -> Arc<PaletteSnapshot> {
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
                let location = [profile.database.trim(), profile.host.trim()]
                    .into_iter()
                    .find(|value| !value.is_empty())
                    .map(str::to_owned);
                let mut detail = profile.database_type.label().to_owned();
                if let Some(location) = &location {
                    detail.push(' ');
                    detail.push_str(location);
                }
                if profile.read_only {
                    detail.push_str(" Read-only");
                }
                ConnectionItem {
                    id: profile.id,
                    name: profile.name.clone(),
                    database_type: profile.database_type,
                    detail,
                    location,
                    read_only: profile.read_only,
                    active: active_profile == Some(profile.id),
                }
            })
            .collect();
        connections.sort_by_key(|conn| !conn.active);

        let mut catalog_groups: Vec<CatalogGroup> = Vec::new();

        for profile in &self.profiles {
            let is_active = active_profile == Some(profile.id);
            let prof_ref = CatalogProfile {
                id: profile.id,
                name: profile.name.clone(),
                active: is_active,
                dbt: self.dbt_lookup(profile.id),
            };

            if profile.catalog.browses()
                && let Some(catalog) = self.catalog.catalog_arc(profile.id)
            {
                if let Some(group) = catalog_groups
                    .iter_mut()
                    .find(|g| Arc::ptr_eq(&g.catalog, &catalog))
                {
                    group.profiles.push(prof_ref);
                } else {
                    catalog_groups.push(CatalogGroup {
                        catalog,
                        profiles: vec![prof_ref],
                    });
                }
            }
        }

        // Put active-profile groups and profiles first so empty Quick Jump
        // previews and equal-score tie-breaking favor the active connection.
        for group in &mut catalog_groups {
            group.profiles.sort_by_key(|p| !p.active);
        }
        catalog_groups.sort_by_key(|g| !g.profiles.iter().any(|p| p.active));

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
                unavailable: self
                    .command_unavailable(cmd.id, cx)
                    .map(|unavailable| unavailable.title.into()),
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
                unavailable: None,
            });
        }

        Arc::new(PaletteSnapshot {
            multiple_connections: self.profiles.len() > 1,
            workspaces,
            tabs,
            connections,
            catalog_groups,
            commands,
        })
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
            PaletteAction::DbtResource {
                profile,
                unique_id,
                column,
            } => {
                if self.activity.read(cx).is_open() {
                    self.activity
                        .update(cx, |activity, cx| activity.close(window, cx));
                }
                self.uncover_workspace(window, cx);
                self.dbt_details_origin = None;
                match column {
                    Some(column) => {
                        self.open_dbt_details_at_column(profile, &unique_id, &column, window, cx);
                    }
                    None => self.open_dbt_details(profile, &unique_id, window, cx),
                }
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

        // A target that shows only now gets the command in the next frame,
        // when it is in the window.
        let mut after_layout = false;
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
                if self.assistant_covers_workspace(cx) || self.activity.read(cx).is_open() {
                    return;
                }
                if self.notify_unavailable(id, window, cx) {
                    return;
                }
                let table = self.tabs[self.active].shown_result().table.clone();
                // The command acts on the result table, so it shows first.
                after_layout = self.settings.results_minimized
                    || self.tabs[self.active].panel.selected != Panel::Results;
                self.restore_results(cx);
                self.tabs[self.active].panel.user_select(Panel::Results);
                cx.notify();
                if !table.read(cx).focus_handle(cx).contains_focused(window, cx) {
                    table.read(cx).focus_handle(cx).focus(window, cx);
                }
            }
            shortcuts::Scope::Tree => {
                if self.notify_unavailable(id, window, cx) {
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
            | shortcuts::Scope::Dialog => {
                // A side sheet, like the dbt details, is outside the
                // workspace, so its focus does not reach workspace commands.
                // The sheet stays open.
                if !self.focus.contains_focused(window, cx) {
                    self.focus.focus(window, cx);
                }
            }
        }

        if let Some((action, _)) = cmd.targets().into_iter().next() {
            if after_layout {
                // A next-frame callback runs before that frame draws, so the
                // command waits one more frame, until the table has drawn.
                window.on_next_frame(move |window, _| {
                    window.on_next_frame(move |window, cx| window.dispatch_action(action, cx));
                });
            } else {
                window.dispatch_action(action, cx);
            }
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
        PaletteAction::DbtResource {
            profile,
            unique_id,
            column,
        } => match column {
            Some(column) => format!("dbt:{profile}:{unique_id}:{column}").into(),
            None => format!("dbt:{profile}:{unique_id}").into(),
        },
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
        "go_to_definition" => "jump navigate declaration table column cte schema tree",
        "show_in_schema_tree" => "reveal locate catalog sidebar connections table column",
        "import_sql_file" => "open load file",
        "save_as_sql_file" => "write file export sql",
        "toggle_results" => "hide show bottom panel",
        "transpose_result" => "pivot rotate rows columns",
        "inspect_cell" => "cell value json struct map array drawer pretty format",
        "toggle_chart" => "chart plot graph line bar scatter histogram visualize",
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
                    // The full list hides what cannot act now.
                    .filter(|cmd| cmd.group == group && cmd.unavailable.is_none())
                    .map(|cmd| PresentedItem {
                        icon: RowIcon::Command(cmd.group),
                        label: cmd.label.clone(),
                        monospace: false,
                        highlights: Vec::new(),
                        detail: None,
                        path: Vec::new(),
                        tags: Vec::new(),
                        kind_label: None,
                        shortcut: cmd.shortcut.clone(),
                        dimmed: false,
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
                        detail: None,
                        path: Vec::new(),
                        tags: Vec::new(),
                        // A command that cannot act now shows why, in the
                        // place of its shortcut.
                        kind_label: cmd.unavailable.clone(),
                        shortcut: cmd
                            .unavailable
                            .is_none()
                            .then(|| cmd.shortcut.clone())
                            .flatten(),
                        dimmed: cmd.unavailable.is_some(),
                        action: PaletteAction::Command(cmd.id),
                    },
                ));
            }
        }
        // A search shows the commands that cannot act now after the others.
        ranked.sort_by(|a, b| {
            a.2.dimmed
                .cmp(&b.2.dimmed)
                .then_with(|| b.0.cmp(&a.0))
                .then_with(|| a.1.cmp(&b.1))
        });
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
        self.search_quick_jump_cancellable(query, None)
            .unwrap_or_default()
    }

    fn search_quick_jump_cancellable(
        &self,
        query: &str,
        cancel: Option<(&AtomicU64, u64)>,
    ) -> Option<Vec<PresentedSection>> {
        if query.is_empty() {
            return Some(self.empty_quick_jump_sections());
        }

        let dotted = query.contains('.') && query.chars().any(|c| c != '.');
        let raw_tokens: Vec<&str> = query.split_whitespace().collect();
        let tokens: Vec<Token<'_>> = raw_tokens.iter().copied().map(Token::new).collect();
        let raw_segments: Vec<&str> = if dotted && raw_tokens.len() == 1 {
            query.split('.').collect()
        } else {
            Vec::new()
        };
        let segments: Vec<Token<'_>> = raw_segments.iter().copied().map(Token::new).collect();

        let mut top_k: TopK<Candidate<'_>> = TopK::new(MAX_RESULTS);

        // 1. Open query tabs (priority 0)
        for tab in &self.tabs {
            let secondary = tab.profile_name.as_deref().unwrap_or("");
            if let Some(mut score) = score_fields_only(&tokens, &tab.title, &[secondary, "tab"]) {
                if tab.active_profile {
                    score += 120;
                }
                if tab.active {
                    score += 40;
                }
                top_k.push(score, 0, Candidate::Tab(tab));
            }
        }

        // 2. Connections (priority 1)
        for conn in &self.connections {
            if let Some(mut score) =
                score_fields_only(&tokens, &conn.name, &[&conn.detail, "connection"])
            {
                if conn.active {
                    score += 120;
                }
                top_k.push(score, 1, Candidate::Connection(conn));
            }
        }

        // 3. Workspaces (priority 2)
        for ws in &self.workspaces {
            if let Some(mut score) = score_fields_only(&tokens, &ws.name, &["workspace"]) {
                if ws.active {
                    score += 40;
                }
                top_k.push(score, 2, Candidate::Workspace(ws));
            }
        }

        if is_cancelled(cancel) {
            return None;
        }

        // Precompute per-profile token scores once per catalog group.
        let group_prof_tokens: Vec<Vec<Vec<Option<i32>>>> = if segments.is_empty() {
            self.catalog_groups
                .iter()
                .map(|group| {
                    group
                        .profiles
                        .iter()
                        .map(|p| {
                            tokens
                                .iter()
                                .map(|tok| fuzzy_score_only(&p.name, tok, i32::MIN))
                                .collect()
                        })
                        .collect()
                })
                .collect()
        } else {
            Vec::new()
        };

        // 5. Schemas (priority 4)
        for (group_ix, group) in self.catalog_groups.iter().enumerate() {
            if is_cancelled(cancel) {
                return None;
            }
            if segments.len() == 2 {
                // Only inspect schemas for profiles matching segment[0].
                let matching_profiles: Vec<(&CatalogProfile, i32)> = group
                    .profiles
                    .iter()
                    .filter_map(|profile| {
                        let p_score = if segments[0].raw.is_empty() {
                            0
                        } else {
                            fuzzy_score_only(&profile.name, &segments[0], i32::MIN)?
                        };
                        Some((profile, p_score))
                    })
                    .collect();
                if matching_profiles.is_empty() {
                    continue;
                }
                for schema_name in group.catalog.schemas.keys() {
                    let Some(s_score) = (if segments[1].raw.is_empty() {
                        Some(3_000)
                    } else {
                        fuzzy_score_only(schema_name, &segments[1], i32::MIN)
                    }) else {
                        continue;
                    };
                    for &(profile, p_score) in &matching_profiles {
                        let score =
                            (p_score + s_score) / 2 + 900 + if profile.active { 120 } else { 0 };
                        top_k.push(
                            score,
                            4,
                            Candidate::Schema {
                                profile,
                                schema: schema_name,
                            },
                        );
                    }
                }
            } else if segments.is_empty() {
                let prof_scores = &group_prof_tokens[group_ix];
                let schema_kw: Vec<Option<i32>> = tokens
                    .iter()
                    .map(|tok| fuzzy_score_only("schema", tok, i32::MIN))
                    .collect();
                for schema_name in group.catalog.schemas.keys() {
                    score_schema_plain_group(
                        &tokens,
                        group,
                        prof_scores,
                        &schema_kw,
                        schema_name,
                        &mut top_k,
                    );
                }
            }
        }

        if is_cancelled(cancel) {
            return None;
        }

        // 6. Tables & Views (priority 5) — scored before Columns so strong
        // relation hits tighten the Top-K cutoff before scanning columns.
        for (group_ix, group) in self.catalog_groups.iter().enumerate() {
            let max_active = if group.profiles.iter().any(|p| p.active) {
                120
            } else {
                0
            };
            for (schema_name, schema) in &group.catalog.schemas {
                if is_cancelled(cancel) {
                    return None;
                }
                let Some(rels) = &schema.relations else {
                    continue;
                };
                if segments.len() == 2 {
                    let Some(s_score) = (if segments[0].raw.is_empty() {
                        Some(0)
                    } else {
                        fuzzy_score_only(schema_name, &segments[0], i32::MIN)
                    }) else {
                        continue;
                    };
                    for (rel_name, rel) in rels {
                        let cutoff = top_k.cutoff_for(5);
                        let min_r = min_second_segment_score(s_score, 1_750 + max_active, cutoff);
                        let Some(r_score) = (if segments[1].raw.is_empty() {
                            (3_000 >= min_r).then_some(3_000)
                        } else {
                            fuzzy_score_only(rel_name, &segments[1], min_r)
                        }) else {
                            continue;
                        };
                        let base = (s_score + r_score) / 2 + 1_750;
                        for profile in &group.profiles {
                            let score = base + if profile.active { 120 } else { 0 };
                            top_k.push(
                                score,
                                5,
                                Candidate::Relation {
                                    profile,
                                    schema: schema_name,
                                    relation: rel_name,
                                    kind: rel.kind,
                                },
                            );
                        }
                    }
                } else if segments.is_empty() {
                    let prof_scores = &group_prof_tokens[group_ix];
                    if tokens.len() == 1 {
                        let tok = &tokens[0];
                        let schema_s = fuzzy_score_only(schema_name, tok, i32::MIN);
                        for (rel_name, rel) in rels {
                            let cutoff = top_k.cutoff_for(5);
                            // Secondary match upper bound: max(schema, profile) - 2000 + active.
                            let mut any_secondary_beats = false;
                            if let Some(ss) = schema_s
                                && ss - 2_000 + max_active >= cutoff
                            {
                                any_secondary_beats = true;
                            }
                            if !any_secondary_beats {
                                for (p_ix, p) in group.profiles.iter().enumerate() {
                                    if let Some(ps) = prof_scores[p_ix][0]
                                        && ps - 2_000 + if p.active { 120 } else { 0 } >= cutoff
                                    {
                                        any_secondary_beats = true;
                                        break;
                                    }
                                }
                            }
                            let min_primary = if any_secondary_beats {
                                i32::MIN
                            } else {
                                cutoff.saturating_sub(400 + max_active)
                            };
                            let rel_s = fuzzy_score_only(rel_name, tok, min_primary);
                            for (p_ix, profile) in group.profiles.iter().enumerate() {
                                let base = if let Some(rs) = rel_s {
                                    Some(rs + 400)
                                } else {
                                    best_option(schema_s, prof_scores[p_ix][0]).map(|s| s - 2_000)
                                };
                                if let Some(b) = base {
                                    let score = b + if profile.active { 120 } else { 0 };
                                    top_k.push(
                                        score,
                                        5,
                                        Candidate::Relation {
                                            profile,
                                            schema: schema_name,
                                            relation: rel_name,
                                            kind: rel.kind,
                                        },
                                    );
                                }
                            }
                        }
                    } else {
                        let schema_tok: Vec<Option<i32>> = tokens
                            .iter()
                            .map(|tok| fuzzy_score_only(schema_name, tok, i32::MIN))
                            .collect();
                        for (rel_name, rel) in rels {
                            score_relation_multi_group(
                                &tokens,
                                group,
                                prof_scores,
                                &schema_tok,
                                schema_name,
                                rel_name,
                                rel.kind,
                                &mut top_k,
                            );
                        }
                    }
                }
            }
        }

        if is_cancelled(cancel) {
            return None;
        }

        // 7. Columns (priority 6): hierarchical pre-scoring skips entire
        // non-matching schemas/tables and prunes via Top-K cutoff.
        for (group_ix, group) in self.catalog_groups.iter().enumerate() {
            let max_active = if group.profiles.iter().any(|p| p.active) {
                120
            } else {
                0
            };
            for (schema_name, schema) in &group.catalog.schemas {
                if is_cancelled(cancel) {
                    return None;
                }
                let Some(rels) = &schema.relations else {
                    continue;
                };

                if segments.len() == 2 {
                    for (rel_ix, (rel_name, rel)) in rels.iter().enumerate() {
                        if rel_ix & 0x3f == 0 && is_cancelled(cancel) {
                            return None;
                        }
                        let Some(cols) = &rel.columns else {
                            continue;
                        };
                        if cols.is_empty() {
                            continue;
                        }
                        let Some(r_score) = (if segments[0].raw.is_empty() {
                            Some(0)
                        } else {
                            fuzzy_score_only(rel_name, &segments[0], i32::MIN)
                        }) else {
                            continue;
                        };
                        for (col_ix, col) in cols.iter().enumerate() {
                            let cutoff = top_k.cutoff_for(6);
                            let min_c =
                                min_second_segment_score(r_score, 1_800 + max_active, cutoff);
                            let Some(c_score) = (if segments[1].raw.is_empty() {
                                (3_000 >= min_c).then_some(3_000)
                            } else {
                                fuzzy_score_only(&col.name, &segments[1], min_c)
                            }) else {
                                continue;
                            };
                            let base = (r_score + c_score) / 2 + 1_800;
                            for profile in &group.profiles {
                                let score = base + if profile.active { 120 } else { 0 };
                                top_k.push(
                                    score,
                                    6,
                                    Candidate::Column {
                                        profile,
                                        schema: schema_name,
                                        relation: rel_name,
                                        column: col,
                                        column_ix: col_ix,
                                    },
                                );
                            }
                        }
                    }
                } else if segments.len() == 3 {
                    let Some(s_score) = (if segments[0].raw.is_empty() {
                        Some(0)
                    } else {
                        fuzzy_score_only(schema_name, &segments[0], i32::MIN)
                    }) else {
                        continue;
                    };
                    for (rel_ix, (rel_name, rel)) in rels.iter().enumerate() {
                        if rel_ix & 0x3f == 0 && is_cancelled(cancel) {
                            return None;
                        }
                        let Some(cols) = &rel.columns else {
                            continue;
                        };
                        if cols.is_empty() {
                            continue;
                        }
                        let Some(r_score) = (if segments[1].raw.is_empty() {
                            Some(0)
                        } else {
                            fuzzy_score_only(rel_name, &segments[1], i32::MIN)
                        }) else {
                            continue;
                        };
                        for (col_ix, col) in cols.iter().enumerate() {
                            let cutoff = top_k.cutoff_for(6);
                            let min_c = min_third_segment_score(
                                s_score,
                                r_score,
                                2_200 + max_active,
                                cutoff,
                            );
                            let Some(c_score) = (if segments[2].raw.is_empty() {
                                (3_000 >= min_c).then_some(3_000)
                            } else {
                                fuzzy_score_only(&col.name, &segments[2], min_c)
                            }) else {
                                continue;
                            };
                            let base = (s_score + r_score + c_score) / 3 + 2_200;
                            for profile in &group.profiles {
                                let score = base + if profile.active { 120 } else { 0 };
                                top_k.push(
                                    score,
                                    6,
                                    Candidate::Column {
                                        profile,
                                        schema: schema_name,
                                        relation: rel_name,
                                        column: col,
                                        column_ix: col_ix,
                                    },
                                );
                            }
                        }
                    }
                } else if tokens.len() == 1 {
                    let tok = &tokens[0];
                    let prof_scores = &group_prof_tokens[group_ix];
                    let schema_s = fuzzy_score_only(schema_name, tok, i32::MIN);
                    for (rel_ix, (rel_name, rel)) in rels.iter().enumerate() {
                        if rel_ix & 0x3f == 0 && is_cancelled(cancel) {
                            return None;
                        }
                        let Some(cols) = &rel.columns else {
                            continue;
                        };
                        if cols.is_empty() {
                            continue;
                        }
                        let rel_s = fuzzy_score_only(rel_name, tok, i32::MIN);
                        // Precompute the fallback score (when col.name does not match)
                        // for each profile once for this entire table.
                        let mut max_fallback = i32::MIN;
                        let mut fallbacks: [Option<i32>; 8] = [None; 8];
                        let mut extra_fallbacks: Vec<Option<i32>> = Vec::new();
                        let use_stack = group.profiles.len() <= fallbacks.len();
                        for (p_ix, profile) in group.profiles.iter().enumerate() {
                            let fb = if let Some(rs) = rel_s {
                                Some(rs - 1_200)
                            } else if let Some(ss) = schema_s {
                                Some(ss - 2_200)
                            } else {
                                prof_scores[p_ix][0].map(|ps| ps - 2_500)
                            };
                            if let Some(f) = fb {
                                let total = f - 150 + if profile.active { 120 } else { 0 };
                                if total > max_fallback {
                                    max_fallback = total;
                                }
                            }
                            if use_stack {
                                fallbacks[p_ix] = fb;
                            } else {
                                extra_fallbacks.push(fb);
                            }
                        }

                        let mut cutoff = top_k.cutoff_for(6);
                        let mut fallback_can_win = max_fallback >= cutoff;
                        // Column-name match total = raw + 300 - 150 + active = raw + 150 + active.
                        let mut min_col = cutoff.saturating_sub(150 + max_active);
                        if !fallback_can_win && min_col > 10_000 {
                            continue;
                        }

                        for (col_ix, col) in cols.iter().enumerate() {
                            // When a table/schema/profile fallback can still
                            // beat `cutoff`, score `col.name` unpruned so a
                            // pruned column-name match never falls through into
                            // the higher fallback branch.
                            let col_min_query = if fallback_can_win { i32::MIN } else { min_col };
                            let col_s = fuzzy_score_only(&col.name, tok, col_min_query);
                            if let Some(cs) = col_s {
                                let base = cs + 300 - 150;
                                let mut pushed = false;
                                for profile in &group.profiles {
                                    let score = base + if profile.active { 120 } else { 0 };
                                    if top_k.push(
                                        score,
                                        6,
                                        Candidate::Column {
                                            profile,
                                            schema: schema_name,
                                            relation: rel_name,
                                            column: col,
                                            column_ix: col_ix,
                                        },
                                    ) {
                                        pushed = true;
                                    }
                                }
                                if pushed {
                                    cutoff = top_k.cutoff_for(6);
                                    fallback_can_win = max_fallback >= cutoff;
                                    min_col = cutoff.saturating_sub(150 + max_active);
                                }
                            } else if fallback_can_win {
                                let mut pushed = false;
                                for (p_ix, profile) in group.profiles.iter().enumerate() {
                                    let fb = if use_stack {
                                        fallbacks[p_ix]
                                    } else {
                                        extra_fallbacks[p_ix]
                                    };
                                    if let Some(f) = fb {
                                        let score = f - 150 + if profile.active { 120 } else { 0 };
                                        if top_k.push(
                                            score,
                                            6,
                                            Candidate::Column {
                                                profile,
                                                schema: schema_name,
                                                relation: rel_name,
                                                column: col,
                                                column_ix: col_ix,
                                            },
                                        ) {
                                            pushed = true;
                                        }
                                    }
                                }
                                if pushed {
                                    cutoff = top_k.cutoff_for(6);
                                    fallback_can_win = max_fallback >= cutoff;
                                    min_col = cutoff.saturating_sub(150 + max_active);
                                }
                            }
                        }
                    }
                } else {
                    let prof_scores = &group_prof_tokens[group_ix];
                    let schema_tok: Vec<Option<i32>> = tokens
                        .iter()
                        .map(|tok| fuzzy_score_only(schema_name, tok, i32::MIN))
                        .collect();
                    for (rel_ix, (rel_name, rel)) in rels.iter().enumerate() {
                        if rel_ix & 0x3f == 0 && is_cancelled(cancel) {
                            return None;
                        }
                        let Some(cols) = &rel.columns else {
                            continue;
                        };
                        if cols.is_empty() {
                            continue;
                        }
                        let rel_tok: Vec<Option<i32>> = tokens
                            .iter()
                            .map(|tok| fuzzy_score_only(rel_name, tok, i32::MIN))
                            .collect();
                        score_columns_multi_group(
                            &tokens,
                            group,
                            prof_scores,
                            &schema_tok,
                            &rel_tok,
                            schema_name,
                            rel_name,
                            cols,
                            &mut top_k,
                        );
                    }
                }
            }
        }

        if is_cancelled(cancel) {
            return None;
        }

        let winners = top_k.into_sorted_vec();
        if winners.is_empty() {
            return Some(Vec::new());
        }
        let items: Vec<PresentedItem> = winners
            .into_iter()
            .map(|candidate| {
                candidate.present(self.multiple_connections, &raw_tokens, &raw_segments)
            })
            .collect();
        Some(vec![PresentedSection {
            heading: None,
            items,
        }])
    }

    fn empty_quick_jump_sections(&self) -> Vec<PresentedSection> {
        let mut sections = Vec::new();

        if !self.tabs.is_empty() {
            let items = self
                .tabs
                .iter()
                .map(|tab| PresentedItem {
                    icon: RowIcon::Tab,
                    label: tab.title.clone().into(),
                    monospace: false,
                    highlights: Vec::new(),
                    detail: None,
                    path: plain_path(tab.profile_name.as_deref()),
                    tags: active_tag(tab.active, "Active"),
                    kind_label: None,
                    shortcut: None,
                    dimmed: false,
                    action: PaletteAction::Tab(tab.id),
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
                .map(|conn| PresentedItem {
                    icon: RowIcon::Connection(conn.database_type),
                    label: conn.name.clone().into(),
                    monospace: false,
                    highlights: Vec::new(),
                    detail: None,
                    path: plain_path(conn.location.as_deref()),
                    tags: connection_tags(conn),
                    kind_label: None,
                    shortcut: None,
                    dimmed: false,
                    action: PaletteAction::Connection(conn.id),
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
                    detail: None,
                    path: Vec::new(),
                    tags: active_tag(ws.active, "Current"),
                    kind_label: None,
                    shortcut: None,
                    dimmed: false,
                    action: PaletteAction::Workspace(ws.id),
                })
                .collect();
            sections.push(PresentedSection {
                heading: Some("Workspaces"),
                items,
            });
        }

        // O(EMPTY_RELATION_LIMIT): take first relations from active-first groups.
        let mut rel_items = Vec::with_capacity(EMPTY_RELATION_LIMIT);
        'rels: for group in &self.catalog_groups {
            for profile in &group.profiles {
                for (schema_name, schema) in &group.catalog.schemas {
                    let Some(rels) = &schema.relations else {
                        continue;
                    };
                    for (rel_name, rel) in rels {
                        let (icon, kind_label, action) =
                            relation_target(profile, schema_name, rel_name, rel.kind);
                        rel_items.push(PresentedItem {
                            icon,
                            label: rel_name.clone().into(),
                            monospace: true,
                            highlights: Vec::new(),
                            detail: None,
                            path: catalog_path(
                                self.multiple_connections,
                                &[&profile.name, schema_name],
                                Vec::new(),
                            ),
                            tags: Vec::new(),
                            // The section heading names tables; only other kinds show.
                            kind_label: (kind_label.as_ref() != "Table").then_some(kind_label),
                            shortcut: None,
                            dimmed: false,
                            action,
                        });
                        if rel_items.len() >= EMPTY_RELATION_LIMIT {
                            break 'rels;
                        }
                    }
                }
            }
        }
        if !rel_items.is_empty() {
            sections.push(PresentedSection {
                heading: Some("Tables & Views"),
                items: rel_items,
            });
        }

        // O(EMPTY_SCHEMA_LIMIT): take first schemas from active-first groups.
        let mut schema_items = Vec::with_capacity(EMPTY_SCHEMA_LIMIT);
        'schemas: for group in &self.catalog_groups {
            for profile in &group.profiles {
                for schema_name in group.catalog.schemas.keys() {
                    schema_items.push(PresentedItem {
                        icon: RowIcon::Schema,
                        label: schema_name.clone().into(),
                        monospace: true,
                        highlights: Vec::new(),
                        detail: None,
                        path: catalog_path(self.multiple_connections, &[&profile.name], Vec::new()),
                        tags: Vec::new(),
                        kind_label: None,
                        shortcut: None,
                        dimmed: false,
                        action: PaletteAction::Catalog(CatalogTarget::Schema {
                            profile: profile.id,
                            schema: schema_name.clone(),
                        }),
                    });
                    if schema_items.len() >= EMPTY_SCHEMA_LIMIT {
                        break 'schemas;
                    }
                }
            }
        }
        if !schema_items.is_empty() {
            sections.push(PresentedSection {
                heading: Some("Schemas"),
                items: schema_items,
            });
        }

        sections
    }
}

fn is_cancelled(cancel: Option<(&AtomicU64, u64)>) -> bool {
    cancel.is_some_and(|(generation, expected)| generation.load(Ordering::Relaxed) != expected)
}

fn best_option(a: Option<i32>, b: Option<i32>) -> Option<i32> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

/// Minimum second-segment score required so `(first + second) / 2 + bonus >= cutoff`.
fn min_second_segment_score(first: i32, bonus: i32, cutoff: i32) -> i32 {
    if cutoff == i32::MIN {
        return i32::MIN;
    }
    let need = cutoff.saturating_sub(bonus);
    need.saturating_mul(2).saturating_sub(first)
}

/// Minimum third-segment score required so `(first + second + third) / 3 + bonus >= cutoff`.
fn min_third_segment_score(first: i32, second: i32, bonus: i32, cutoff: i32) -> i32 {
    if cutoff == i32::MIN {
        return i32::MIN;
    }
    let need = cutoff.saturating_sub(bonus);
    need.saturating_mul(3)
        .saturating_sub(first)
        .saturating_sub(second)
}

/// Borrowed candidate stored in the bounded Top-K heap so Quick Jump allocates
/// zero `PresentedItem` strings or highlight vectors until the final winners.
enum Candidate<'a> {
    Tab(&'a TabItem),
    Connection(&'a ConnectionItem),
    Workspace(&'a WorkspaceItem),
    Schema {
        profile: &'a CatalogProfile,
        schema: &'a str,
    },
    Relation {
        profile: &'a CatalogProfile,
        schema: &'a str,
        relation: &'a str,
        kind: RelationKind,
    },
    Column {
        profile: &'a CatalogProfile,
        schema: &'a str,
        relation: &'a str,
        column: &'a CatalogColumn,
        column_ix: usize,
    },
}

impl Candidate<'_> {
    fn present(
        self,
        multiple_connections: bool,
        tokens: &[&str],
        segments: &[&str],
    ) -> PresentedItem {
        match self {
            Candidate::Tab(tab) => {
                let highlights = primary_highlights(tokens, &tab.title);
                PresentedItem {
                    icon: RowIcon::Tab,
                    label: tab.title.clone().into(),
                    monospace: false,
                    highlights,
                    detail: None,
                    path: plain_path(tab.profile_name.as_deref()),
                    tags: active_tag(tab.active, "Active"),
                    kind_label: Some("Tab".into()),
                    shortcut: None,
                    dimmed: false,
                    action: PaletteAction::Tab(tab.id),
                }
            }
            Candidate::Connection(conn) => {
                let highlights = primary_highlights(tokens, &conn.name);
                PresentedItem {
                    icon: RowIcon::Connection(conn.database_type),
                    label: conn.name.clone().into(),
                    monospace: false,
                    highlights,
                    detail: None,
                    path: plain_path(conn.location.as_deref()),
                    tags: connection_tags(conn),
                    kind_label: Some("Connection".into()),
                    shortcut: None,
                    dimmed: false,
                    action: PaletteAction::Connection(conn.id),
                }
            }
            Candidate::Workspace(ws) => {
                let highlights = primary_highlights(tokens, &ws.name);
                PresentedItem {
                    icon: RowIcon::Workspace,
                    label: ws.name.clone().into(),
                    monospace: false,
                    highlights,
                    detail: None,
                    path: Vec::new(),
                    tags: active_tag(ws.active, "Current"),
                    kind_label: Some("Workspace".into()),
                    shortcut: None,
                    dimmed: false,
                    action: PaletteAction::Workspace(ws.id),
                }
            }
            Candidate::Schema { profile, schema } => {
                let chain = [profile.name.as_str(), schema];
                let mut levels = chain_highlights(tokens, segments, &chain);
                let highlights = levels.pop().unwrap_or_default();
                PresentedItem {
                    icon: RowIcon::Schema,
                    label: schema.to_owned().into(),
                    monospace: true,
                    highlights,
                    detail: None,
                    path: catalog_path(multiple_connections, &chain[..1], levels),
                    tags: Vec::new(),
                    kind_label: Some("Schema".into()),
                    shortcut: None,
                    dimmed: false,
                    action: PaletteAction::Catalog(CatalogTarget::Schema {
                        profile: profile.id,
                        schema: schema.to_owned(),
                    }),
                }
            }
            Candidate::Relation {
                profile,
                schema,
                relation,
                kind,
            } => {
                let chain = [profile.name.as_str(), schema, relation];
                let mut levels = chain_highlights(tokens, segments, &chain);
                let highlights = levels.pop().unwrap_or_default();
                let path = catalog_path(multiple_connections, &chain[..2], levels);
                let (icon, kind_label, action) = relation_target(profile, schema, relation, kind);
                PresentedItem {
                    icon,
                    label: relation.to_owned().into(),
                    monospace: true,
                    highlights,
                    detail: None,
                    path,
                    tags: Vec::new(),
                    kind_label: Some(kind_label),
                    shortcut: None,
                    dimmed: false,
                    action,
                }
            }
            Candidate::Column {
                profile,
                schema,
                relation,
                column,
                column_ix,
            } => {
                let chain = [profile.name.as_str(), schema, relation, &column.name];
                let mut levels = chain_highlights(tokens, segments, &chain);
                let highlights = levels.pop().unwrap_or_default();
                PresentedItem {
                    icon: RowIcon::Column,
                    label: column.name.clone().into(),
                    monospace: true,
                    highlights,
                    detail: Some(display_type(&column.data_type).into()),
                    path: catalog_path(multiple_connections, &chain[..3], levels),
                    tags: Vec::new(),
                    kind_label: Some("Column".into()),
                    shortcut: None,
                    dimmed: false,
                    // A column of a table that a dbt resource builds opens
                    // at its definition in the dbt details.
                    action: match profile
                        .dbt
                        .as_ref()
                        .and_then(|lookup| lookup.badge(schema, relation, None))
                    {
                        Some(badge) => PaletteAction::DbtResource {
                            profile: profile.id,
                            unique_id: badge.unique_id,
                            column: Some(column.name.clone()),
                        },
                        None => PaletteAction::Catalog(CatalogTarget::Column {
                            profile: profile.id,
                            schema: schema.to_owned(),
                            relation: relation.to_owned(),
                            column: column.name.clone(),
                            column_ix: Some(column_ix),
                        }),
                    },
                }
            }
        }
    }
}

struct Ranked<T> {
    score: i32,
    tie_priority: u8,
    seq: usize,
    item: T,
}

impl<T> PartialEq for Ranked<T> {
    fn eq(&self, other: &Self) -> bool {
        self.score == other.score
            && self.tie_priority == other.tie_priority
            && self.seq == other.seq
    }
}

impl<T> Eq for Ranked<T> {}

impl<T> PartialOrd for Ranked<T> {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for Ranked<T> {
    /// Better items compare greater so `Reverse<Ranked<T>>` in a `BinaryHeap`
    /// surfaces the worst retained item at `peek()`.
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.score
            .cmp(&other.score)
            .then_with(|| other.tie_priority.cmp(&self.tie_priority))
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

struct TopK<T> {
    limit: usize,
    seq: usize,
    heap: BinaryHeap<Reverse<Ranked<T>>>,
}

impl<T> TopK<T> {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            seq: 0,
            heap: BinaryHeap::with_capacity(limit + 1),
        }
    }

    fn cutoff_for(&self, tie_priority: u8) -> i32 {
        if self.heap.len() < self.limit {
            return i32::MIN;
        }
        let worst = &self.heap.peek().expect("non-empty").0;
        if worst.tie_priority <= tie_priority {
            worst.score.saturating_add(1)
        } else {
            worst.score
        }
    }

    fn push(&mut self, score: i32, tie_priority: u8, item: T) -> bool {
        if score < self.cutoff_for(tie_priority) {
            return false;
        }
        let seq = self.seq;
        self.seq += 1;
        let entry = Ranked {
            score,
            tie_priority,
            seq,
            item,
        };
        if self.heap.len() < self.limit {
            self.heap.push(Reverse(entry));
            true
        } else if entry > self.heap.peek().expect("non-empty").0 {
            self.heap.pop();
            self.heap.push(Reverse(entry));
            true
        } else {
            false
        }
    }

    fn into_sorted_vec(self) -> Vec<T> {
        let mut items: Vec<Ranked<T>> = self.heap.into_iter().map(|Reverse(r)| r).collect();
        items.sort_by(|a, b| b.cmp(a));
        items.into_iter().map(|r| r.item).collect()
    }
}

/// Pre-lowercased query token for zero-allocation ASCII scoring.
struct Token<'a> {
    raw: &'a str,
    ascii_lower: Option<Vec<u8>>,
}

impl<'a> Token<'a> {
    fn new(raw: &'a str) -> Self {
        let ascii_lower = raw
            .is_ascii()
            .then(|| raw.bytes().map(|b| b.to_ascii_lowercase()).collect());
        Self { raw, ascii_lower }
    }
}

fn score_schema_plain_group<'a>(
    tokens: &[Token<'_>],
    group: &'a CatalogGroup,
    prof_scores: &[Vec<Option<i32>>],
    schema_kw: &[Option<i32>],
    schema_name: &'a str,
    top_k: &mut TopK<Candidate<'a>>,
) {
    let mut prim_stack: [Option<i32>; 8] = [None; 8];
    let use_stack = tokens.len() <= 8;
    let mut prim_extra: Vec<Option<i32>> = Vec::new();
    for (t_ix, tok) in tokens.iter().enumerate() {
        let sc = fuzzy_score_only(schema_name, tok, i32::MIN);
        if use_stack {
            prim_stack[t_ix] = sc;
        } else {
            prim_extra.push(sc);
        }
    }
    for (p_ix, profile) in group.profiles.iter().enumerate() {
        let mut total = 0i32;
        let mut matched_primary = false;
        let mut ok = true;
        for t_ix in 0..tokens.len() {
            let p = if use_stack {
                prim_stack[t_ix]
            } else {
                prim_extra[t_ix]
            };
            if let Some(sc) = p {
                total += sc;
                matched_primary = true;
            } else {
                let Some(best) = best_option(prof_scores[p_ix][t_ix], schema_kw[t_ix]) else {
                    ok = false;
                    break;
                };
                total += best - 2_000;
            }
        }
        if !ok {
            continue;
        }
        if matched_primary {
            total += 400;
        }
        total += if profile.active { 120 } else { 0 };
        top_k.push(
            total,
            4,
            Candidate::Schema {
                profile,
                schema: schema_name,
            },
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn score_relation_multi_group<'a>(
    tokens: &[Token<'_>],
    group: &'a CatalogGroup,
    prof_scores: &[Vec<Option<i32>>],
    schema_tok: &[Option<i32>],
    schema_name: &'a str,
    rel_name: &'a str,
    kind: RelationKind,
    top_k: &mut TopK<Candidate<'a>>,
) {
    let mut prim_stack: [Option<i32>; 8] = [None; 8];
    let use_stack = tokens.len() <= 8;
    let mut prim_extra: Vec<Option<i32>> = Vec::new();
    for (t_ix, tok) in tokens.iter().enumerate() {
        let sc = fuzzy_score_only(rel_name, tok, i32::MIN);
        if use_stack {
            prim_stack[t_ix] = sc;
        } else {
            prim_extra.push(sc);
        }
    }
    for (p_ix, profile) in group.profiles.iter().enumerate() {
        let mut total = 0i32;
        let mut matched_primary = false;
        let mut ok = true;
        for t_ix in 0..tokens.len() {
            let p = if use_stack {
                prim_stack[t_ix]
            } else {
                prim_extra[t_ix]
            };
            if let Some(sc) = p {
                total += sc;
                matched_primary = true;
            } else {
                let Some(best) = best_option(schema_tok[t_ix], prof_scores[p_ix][t_ix]) else {
                    ok = false;
                    break;
                };
                total += best - 2_000;
            }
        }
        if !ok {
            continue;
        }
        if matched_primary {
            total += 400;
        }
        total += if profile.active { 120 } else { 0 };
        top_k.push(
            total,
            5,
            Candidate::Relation {
                profile,
                schema: schema_name,
                relation: rel_name,
                kind,
            },
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn score_columns_multi_group<'a>(
    tokens: &[Token<'_>],
    group: &'a CatalogGroup,
    prof_scores: &[Vec<Option<i32>>],
    schema_tok: &[Option<i32>],
    rel_tok: &[Option<i32>],
    schema_name: &'a str,
    rel_name: &'a str,
    cols: &'a [CatalogColumn],
    top_k: &mut TopK<Candidate<'a>>,
) {
    // Identify tokens that failed to match any profile/schema/relation so we
    // can test those required tokens against `col.name` first and reject fast.
    let mut required_for_all: [bool; 8] = [false; 8];
    let use_stack = tokens.len() <= 8;
    for t_ix in 0..tokens.len().min(8) {
        if rel_tok[t_ix].is_none()
            && schema_tok[t_ix].is_none()
            && prof_scores.iter().all(|ps| ps[t_ix].is_none())
        {
            required_for_all[t_ix] = true;
        }
    }

    for (col_ix, col) in cols.iter().enumerate() {
        let mut col_stack: [Option<i32>; 8] = [None; 8];
        let mut col_extra: Vec<Option<i32>> = Vec::new();
        let mut rejected = false;

        if use_stack {
            // Check required tokens first for fast rejection.
            for t_ix in 0..tokens.len() {
                if required_for_all[t_ix] {
                    let sc = fuzzy_score_only(&col.name, &tokens[t_ix], i32::MIN);
                    if sc.is_none() {
                        rejected = true;
                        break;
                    }
                    col_stack[t_ix] = sc;
                }
            }
            if rejected {
                continue;
            }
            for t_ix in 0..tokens.len() {
                if !required_for_all[t_ix] {
                    col_stack[t_ix] = fuzzy_score_only(&col.name, &tokens[t_ix], i32::MIN);
                }
            }
        } else {
            for tok in tokens {
                col_extra.push(fuzzy_score_only(&col.name, tok, i32::MIN));
            }
        }

        for (p_ix, profile) in group.profiles.iter().enumerate() {
            let mut total = 0i32;
            let mut matched_column = false;
            let mut ok = true;
            for t_ix in 0..tokens.len() {
                let c = if use_stack {
                    col_stack[t_ix]
                } else {
                    col_extra[t_ix]
                };
                if let Some(sc) = c {
                    total += sc;
                    matched_column = true;
                } else if let Some(rs) = rel_tok[t_ix] {
                    total += rs - 1_200;
                } else if let Some(ss) = schema_tok[t_ix] {
                    total += ss - 2_200;
                } else if let Some(ps) = prof_scores[p_ix][t_ix] {
                    total += ps - 2_500;
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                continue;
            }
            if matched_column {
                total += 300;
            }
            total = total - 150 + if profile.active { 120 } else { 0 };
            top_k.push(
                total,
                6,
                Candidate::Column {
                    profile,
                    schema: schema_name,
                    relation: rel_name,
                    column: col,
                    column_ix: col_ix,
                },
            );
        }
    }
}

/// Match `tokens` across a primary label and secondary metadata fields,
/// returning only the integer score (zero allocations).
fn score_fields_only(tokens: &[Token<'_>], primary: &str, secondary: &[&str]) -> Option<i32> {
    if tokens.is_empty() {
        return Some(0);
    }
    let mut total = 0i32;
    let mut matched_primary = false;
    for tok in tokens {
        if let Some(score) = fuzzy_score_only(primary, tok, i32::MIN) {
            total += score;
            matched_primary = true;
        } else {
            let best_secondary = secondary
                .iter()
                .filter(|field| !field.is_empty())
                .filter_map(|field| fuzzy_score_only(field, tok, i32::MIN))
                .max()?;
            total += best_secondary - 2_000;
        }
    }
    if matched_primary {
        total += 400;
    }
    Some(total)
}

/// Match `tokens` across a primary label and secondary metadata fields,
/// returning score and primary-label highlights (used by Command Palette).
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

fn primary_highlights(tokens: &[&str], primary: &str) -> Vec<Range<usize>> {
    let mut highlights = Vec::new();
    for &token in tokens {
        if let Some((_, ranges)) = fuzzy_score(primary, token) {
            highlights.extend(ranges);
        }
    }
    merge_ranges(highlights)
}

/// Highlights for each level of `chain`: the outermost parent first, and the
/// row label last. Dotted `segments` match the innermost levels. Each plain
/// token highlights the label, or else the nearest parent that it matches.
fn chain_highlights(tokens: &[&str], segments: &[&str], chain: &[&str]) -> Vec<Vec<Range<usize>>> {
    let mut levels = vec![Vec::new(); chain.len()];
    if segments.len() >= 2 {
        if let Some(offset) = chain.len().checked_sub(segments.len()) {
            for (ix, segment) in segments.iter().enumerate() {
                if !segment.is_empty()
                    && let Some((_, ranges)) = fuzzy_score(chain[offset + ix], segment)
                {
                    levels[offset + ix] = ranges;
                }
            }
        }
    } else {
        for &token in tokens {
            let found =
                chain.iter().enumerate().rev().find_map(|(ix, text)| {
                    fuzzy_score(text, token).map(|(_, ranges)| (ix, ranges))
                });
            if let Some((ix, ranges)) = found {
                levels[ix].extend(ranges);
            }
        }
    }
    levels.into_iter().map(merge_ranges).collect()
}

/// Path segments for a catalog item. `chain` starts with the connection name,
/// which shows only when several connections are open.
fn catalog_path(
    multiple_connections: bool,
    chain: &[&str],
    highlights: Vec<Vec<Range<usize>>>,
) -> Vec<PathSegment> {
    let mut highlights = highlights.into_iter();
    chain
        .iter()
        .map(|text| PathSegment {
            text: (*text).to_owned().into(),
            highlights: highlights.next().unwrap_or_default(),
        })
        .skip(usize::from(!multiple_connections))
        .collect()
}

/// The icon, the kind, and the action of a table or view. A table that a dbt
/// resource builds has the kind of the resource, such as "dbt table", and
/// opens the dbt details. Other tables open in the Connections tree.
fn relation_target(
    profile: &CatalogProfile,
    schema: &str,
    relation: &str,
    kind: RelationKind,
) -> (RowIcon, SharedString, PaletteAction) {
    let (icon, kind_label) = match kind {
        RelationKind::Table => (RowIcon::Table, "Table"),
        RelationKind::View => (RowIcon::View, "View"),
    };
    match profile
        .dbt
        .as_ref()
        .and_then(|lookup| lookup.badge(schema, relation, None))
    {
        Some(badge) => (
            icon,
            badge.detail.into(),
            PaletteAction::DbtResource {
                profile: profile.id,
                unique_id: badge.unique_id,
                column: None,
            },
        ),
        None => (
            icon,
            kind_label.into(),
            PaletteAction::Catalog(CatalogTarget::Relation {
                profile: profile.id,
                schema: schema.to_owned(),
                relation: relation.to_owned(),
            }),
        ),
    }
}

fn plain_path(text: Option<&str>) -> Vec<PathSegment> {
    text.map(|text| PathSegment {
        text: text.to_owned().into(),
        highlights: Vec::new(),
    })
    .into_iter()
    .collect()
}

fn active_tag(active: bool, label: &'static str) -> Vec<SharedString> {
    if active {
        vec![label.into()]
    } else {
        Vec::new()
    }
}

fn connection_tags(conn: &ConnectionItem) -> Vec<SharedString> {
    let mut tags = active_tag(conn.active, "Active");
    if conn.read_only {
        tags.push("Read-only".into());
    }
    tags
}

/// Allocation-free fuzzy scorer with branch-and-bound `min_score` pruning.
///
/// Produces the exact same score as [`fuzzy_score`] whenever the true score is
/// `>= min_score`, and may return `None` early when the upper bound is below
/// `min_score`.
fn fuzzy_score_only(text: &str, token: &Token<'_>, min_score: i32) -> Option<i32> {
    if token.raw.is_empty() {
        return (0 >= min_score).then_some(0);
    }
    if text.is_empty() {
        return None;
    }
    if let Some(needle_lower) = token.ascii_lower.as_deref()
        && text.is_ascii()
    {
        return fuzzy_score_only_ascii(text.as_bytes(), needle_lower, min_score);
    }
    fuzzy_score_unicode(text, token.raw)
        .map(|(score, _)| score)
        .filter(|&score| score >= min_score)
}

fn fuzzy_score_only_ascii(text: &[u8], needle_lower: &[u8], min_score: i32) -> Option<i32> {
    let nlen = needle_lower.len();
    let tlen = text.len();
    if tlen < nlen || min_score > 10_000 {
        return None;
    }

    let first = needle_lower[0];
    let len_penalty = (tlen.saturating_sub(nlen).min(120) as i32) * 8;

    // 1. Exact or prefix match (checked first: O(1) byte reject, O(nlen) match).
    if text[0].to_ascii_lowercase() == first
        && (nlen == 1
            || text[1..nlen]
                .iter()
                .zip(&needle_lower[1..])
                .all(|(a, b)| a.to_ascii_lowercase() == *b))
    {
        let base = if tlen == nlen { 10_000 } else { 8_200 };
        let score = base - len_penalty;
        return (score >= min_score).then_some(score);
    }

    // Upper bound on subsequence score: base + 90*nlen + 110*(nlen - 1).
    let subseq_upper = 3_400 - len_penalty + (nlen as i32).saturating_mul(200);
    // Prune immediately when neither a contiguous nor a subsequence match can
    // beat `min_score`.
    if (6_800 - len_penalty).max(subseq_upper) < min_score {
        return None;
    }

    // Fast O(N) subsequence rejection before contiguous / boundary scans.
    let mut ni = 0usize;
    let mut target = first;
    for &b in text {
        if b.to_ascii_lowercase() == target {
            ni += 1;
            if ni == nlen {
                break;
            }
            target = needle_lower[ni];
        }
    }
    if ni < nlen {
        return None;
    }

    // 2. Contiguous match: prefer a word/segment boundary occurrence if any.
    let need_boundary = 5_200 - len_penalty < min_score;
    let mut best_contiguous: Option<(usize, bool)> = None;
    for start in 1..=tlen - nlen {
        if text[start].to_ascii_lowercase() == first
            && (nlen == 1
                || text[start + 1..start + nlen]
                    .iter()
                    .zip(&needle_lower[1..])
                    .all(|(a, b)| a.to_ascii_lowercase() == *b))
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
        if need_boundary && !boundary {
            return None;
        }
        let base = if boundary { 6_800 } else { 5_200 };
        let start_penalty = (start.min(80) as i32) * 12;
        let score = base - start_penalty - len_penalty;
        return (score >= min_score).then_some(score);
    }

    if subseq_upper < min_score {
        return None;
    }

    // 3. Ordered subsequence in registers (zero allocations).
    let mut score = 3_400i32 - len_penalty;
    let mut cursor = 0usize;
    let mut prev: Option<usize> = None;
    for (mi, &want_lo) in needle_lower.iter().enumerate() {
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
        let picked = match found {
            Some(ix) if has_ascii_subsequence_lower(&text[ix + 1..], &needle_lower[mi + 1..]) => ix,
            _ => fallback?,
        };
        if is_ascii_boundary(text, picked) {
            score += 90;
        }
        if let Some(p) = prev {
            if picked == p + 1 {
                score += 110;
            } else {
                score -= ((picked - p - 1).min(40) as i32) * 15;
            }
        } else {
            score -= (picked.min(40) as i32) * 10;
        }
        prev = Some(picked);
        cursor = picked + 1;
    }
    (score >= min_score).then_some(score)
}

fn has_ascii_subsequence_lower(text: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let mut ni = 0;
    for &b in text {
        if b.to_ascii_lowercase() == needle_lower[ni] {
            ni += 1;
            if ni == needle_lower.len() {
                return true;
            }
        }
    }
    false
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
    use crate::catalog::{Catalog, CatalogColumn, RelationEntry};
    use crate::model::CatalogSettings;
    use ::core::prelude::v1::test;
    use std::collections::BTreeMap;

    fn sample_dbt_index() -> Arc<crate::dbt::Index> {
        let manifest = r#"{
            "metadata": { "dbt_schema_version": "https://schemas.getdbt.com/dbt/manifest/v12.json" },
            "nodes": {
                "model.jaffle.stg_orders": {
                    "resource_type": "model",
                    "unique_id": "model.jaffle.stg_orders",
                    "name": "stg_orders",
                    "package_name": "jaffle",
                    "schema": "analytics",
                    "alias": "orders",
                    "relation_name": "\"warehouse\".\"analytics\".\"orders\"",
                    "config": { "materialized": "table" },
                    "tags": ["finance"],
                    "original_file_path": "models/stg_orders.sql",
                    "columns": {}
                }
            },
            "sources": {
                "source.warehouse.shop.orders": {
                    "resource_type": "source",
                    "unique_id": "source.warehouse.shop.orders",
                    "name": "orders",
                    "source_name": "shop",
                    "package_name": "warehouse",
                    "schema": "landing",
                    "identifier": "raw_orders",
                    "original_file_path": "models/sources.yml",
                    "columns": {}
                }
            }
        }"#;
        Arc::new(crate::dbt::parse(manifest.as_bytes()).expect("valid sample manifest"))
    }

    fn sample_catalog(profile: Uuid) -> Arc<Catalog> {
        let mut catalog = Catalog::empty(profile, None);
        catalog.apply_schemas(vec!["analytics".into()], &CatalogSettings::default(), 1);
        catalog.apply_relations(
            "analytics",
            None,
            vec![
                RelationEntry {
                    name: "orders".into(),
                    kind: RelationKind::Table,
                    comment: None,
                },
                RelationEntry {
                    name: "order_totals".into(),
                    kind: RelationKind::View,
                    comment: None,
                },
            ],
            1,
        );
        catalog.apply_columns(
            "analytics",
            None,
            BTreeMap::from([(
                "orders".into(),
                vec![
                    CatalogColumn {
                        name: "customer_id".into(),
                        data_type: "BIGINT".into(),
                        comment: None,
                    },
                    CatalogColumn {
                        name: "order_total".into(),
                        data_type: "NUMERIC".into(),
                        comment: None,
                    },
                ],
            )]),
            1,
        );
        Arc::new(catalog)
    }

    fn sample_snapshot() -> PaletteSnapshot {
        let p1 = Uuid::new_v4();
        let p2 = Uuid::new_v4();
        let t1 = Uuid::new_v4();
        let t2 = Uuid::new_v4();
        let w1 = Uuid::new_v4();
        let w2 = Uuid::new_v4();
        let prof1 = CatalogProfile {
            id: p1,
            name: "Rivendell".into(),
            active: true,
            dbt: Some(Arc::new(DbtLookup::new(
                sample_dbt_index(),
                &crate::model::DbtProject {
                    manifest: "/synthetic/manifest.json".into(),
                    refresh: crate::model::DbtRefresh::Automatic,
                    schema_mapping: Vec::new(),
                },
                false,
            ))),
        };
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
                    detail: "PostgreSQL analytics".into(),
                    location: Some("analytics".into()),
                    read_only: false,
                    active: true,
                },
                ConnectionItem {
                    id: p2,
                    name: "Warehouse".into(),
                    database_type: DatabaseType::Trino,
                    detail: "Trino hive Read-only".into(),
                    location: Some("hive".into()),
                    read_only: true,
                    active: false,
                },
            ],
            catalog_groups: vec![CatalogGroup {
                catalog: sample_catalog(p1),
                profiles: vec![prof1],
            }],
            commands: vec![
                CommandEntry {
                    id: "run_query",
                    label: "Run Query".into(),
                    group: shortcuts::Group::Query,
                    group_title: "Query",
                    shortcut: shortcuts::keystroke("secondary-enter"),
                    keywords: "execute sql",
                    unavailable: None,
                },
                CommandEntry {
                    id: "format_sql",
                    label: "Format SQL".into(),
                    group: shortcuts::Group::Query,
                    group_title: "Query",
                    shortcut: shortcuts::keystroke("alt-secondary-l"),
                    keywords: "prettify beautify",
                    unavailable: None,
                },
                CommandEntry {
                    id: "toggle_results",
                    label: "Toggle Results".into(),
                    group: shortcuts::Group::Results,
                    group_title: "Results",
                    shortcut: shortcuts::keystroke("secondary-j"),
                    keywords: "hide show",
                    unavailable: None,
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
    fn fuzzy_score_only_matches_fuzzy_score_and_respects_min_score() {
        let cases = [
            ("orders", "orders"),
            ("orders_v2", "orders"),
            ("stg_orders", "orders"),
            ("myorders", "orders"),
            ("customer_id", "cid"),
            ("order_totals", "orders"),
            ("CamelCaseName", "ccn"),
            ("bookings", "xyz"),
            ("Отчёт по заказам", "заказ"),
            (
                "customer_account_transaction_identifier",
                "customeraccounttransactionidentifier",
            ),
        ];
        for (text, needle) in cases {
            let tok = Token::new(needle);
            let full = fuzzy_score(text, needle).map(|(s, _)| s);
            let fast = fuzzy_score_only(text, &tok, i32::MIN);
            assert_eq!(fast, full, "mismatch for text={text:?} needle={needle:?}");
            if let Some(score) = full {
                assert_eq!(fuzzy_score_only(text, &tok, score), Some(score));
                assert_eq!(fuzzy_score_only(text, &tok, score + 1), None);
                if score > 7_000 {
                    assert_eq!(fuzzy_score_only(text, &tok, 7_000), Some(score));
                }
            }
        }
    }

    #[test]
    fn pruned_column_match_does_not_fall_back_to_higher_table_score() {
        let p = Uuid::new_v4();
        let mut catalog = Catalog::empty(p, None);
        catalog.apply_schemas(vec!["analytics".into()], &CatalogSettings::default(), 1);
        catalog.apply_relations(
            "analytics",
            None,
            vec![RelationEntry {
                name: "orders".into(),
                kind: RelationKind::Table,
                comment: None,
            }],
            1,
        );
        let cols: Vec<CatalogColumn> = (0..110)
            .map(|i| CatalogColumn {
                name: format!("orders_{i:03}"),
                data_type: "BIGINT".into(),
                comment: None,
            })
            .collect();
        catalog.apply_columns(
            "analytics",
            None,
            BTreeMap::from([("orders".into(), cols)]),
            1,
        );
        let snap = PaletteSnapshot {
            catalog_groups: vec![CatalogGroup {
                catalog: Arc::new(catalog),
                profiles: vec![CatalogProfile {
                    id: p,
                    name: "Prod".into(),
                    active: true,
                    dbt: None,
                }],
            }],
            ..PaletteSnapshot::default()
        };
        let sections = snap.search_quick_jump("orders");
        let labels: Vec<&str> = sections[0]
            .items
            .iter()
            .map(|item| item.label.as_ref())
            .collect();
        // Table `orders` ranks first, followed by earliest columns `orders_000`
        // onward (never displaced by later columns falling back to table score).
        assert_eq!(labels[0], "orders");
        assert_eq!(labels[1], "orders_000");
        assert!(!labels.contains(&"orders_109"));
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
        assert_eq!(top.label.as_ref(), "customer_id");
        // A dbt model builds `orders`, so its column opens in the dbt details.
        assert!(matches!(
            &top.action,
            PaletteAction::DbtResource { unique_id, column: Some(column), .. }
                if unique_id == "model.jaffle.stg_orders" && column == "customer_id"
        ));

        // Trailing dot lists columns of the matching table.
        let trailing = snap.search_quick_jump("orders.");
        assert_eq!(trailing.len(), 1);
        assert!(
            trailing[0]
                .items
                .iter()
                .any(|item| item.label.as_ref() == "customer_id")
        );
        assert!(
            trailing[0]
                .items
                .iter()
                .any(|item| item.label.as_ref() == "order_total")
        );

        // 3-segment schema.table.column match.
        let three = snap.search_quick_jump("an.ord.tot");
        assert_eq!(three[0].items[0].label.as_ref(), "order_total");
    }

    fn path_texts(item: &PresentedItem) -> Vec<&str> {
        item.path
            .iter()
            .map(|segment| segment.text.as_ref())
            .collect()
    }

    fn highlighted<'a>(text: &'a str, ranges: &[Range<usize>]) -> Vec<&'a str> {
        ranges.iter().map(|range| &text[range.clone()]).collect()
    }

    #[test]
    fn quick_jump_rows_show_path_type_and_tags_without_dot_separators() {
        let snap = sample_snapshot();

        // A column shows its own name, a lowercase type, and its location.
        let column = &snap.search_quick_jump("orders.cust")[0].items[0];
        assert_eq!(column.label.as_ref(), "customer_id");
        assert_eq!(column.detail.as_deref(), Some("bigint"));
        assert_eq!(path_texts(column), ["Rivendell", "analytics", "orders"]);
        assert_eq!(highlighted(&column.label, &column.highlights), ["cust"]);
        assert_eq!(
            highlighted(&column.path[2].text, &column.path[2].highlights),
            ["orders"]
        );

        // A dotted schema segment highlights the schema in the path.
        let relation = snap.search_quick_jump("analytics.orders")[0]
            .items
            .iter()
            .find(|item| item.label.as_ref() == "orders")
            .cloned()
            .expect("relation row");
        assert_eq!(path_texts(&relation), ["Rivendell", "analytics"]);
        assert_eq!(
            highlighted(&relation.path[1].text, &relation.path[1].highlights),
            ["analytics"]
        );
        assert!(relation.path[0].highlights.is_empty());

        // A plain token that only matches a parent highlights that parent.
        let by_schema = snap.search_quick_jump("analytics")[0]
            .items
            .iter()
            .find(|item| item.label.as_ref() == "orders")
            .cloned()
            .expect("relation found by schema");
        assert!(by_schema.highlights.is_empty());
        assert_eq!(
            highlighted(&by_schema.path[1].text, &by_schema.path[1].highlights),
            ["analytics"]
        );

        // States are tags, and a connection shows its database as its path.
        let warehouse = &snap.search_quick_jump("Warehouse")[0]
            .items
            .iter()
            .find(|item| matches!(item.action, PaletteAction::Connection(_)))
            .cloned()
            .expect("connection row");
        assert_eq!(path_texts(warehouse), ["hive"]);
        assert_eq!(warehouse.tags, [SharedString::from("Read-only")]);

        let empty = snap.search_quick_jump("");
        let tab = &empty[0].items[0];
        assert_eq!(tab.label.as_ref(), "Daily Revenue");
        assert_eq!(path_texts(tab), ["Rivendell"]);
        assert_eq!(tab.tags, [SharedString::from("Active")]);

        // No row joins its parts with a dot separator.
        for query in ["", "orders", "analytics.orders", "an.ord.tot", "Rivendell"] {
            for item in snap.search_quick_jump(query).iter().flat_map(|s| &s.items) {
                let texts = item
                    .path
                    .iter()
                    .map(|segment| segment.text.as_ref())
                    .chain(item.detail.as_deref())
                    .chain(item.tags.iter().map(|tag| tag.as_ref()));
                for text in texts {
                    assert!(!text.contains('·'), "{query:?}: {text:?}");
                }
            }
        }
    }

    #[test]
    fn display_type_lowercases_unquoted_names_only() {
        assert_eq!(display_type("BIGINT"), "bigint");
        assert_eq!(display_type("DECIMAL(10,2)"), "decimal(10,2)");
        assert_eq!(display_type("\"MyEnum\""), "\"MyEnum\"");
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
        // A table that a dbt model builds is one row that opens the model.
        let orders = &snap.search_quick_jump("analytics.orders")[0].items[0];
        assert_eq!(orders.label.as_ref(), "orders");
        assert_eq!(orders.kind_label.as_deref(), Some("dbt table"));
        assert!(matches!(
            &orders.action,
            PaletteAction::DbtResource { unique_id, .. } if unique_id == "model.jaffle.stg_orders"
        ));
        // A table without a dbt resource opens in the tree.
        let totals = &snap.search_quick_jump("order_totals")[0].items[0];
        assert_eq!(totals.kind_label.as_deref(), Some("View"));
        assert!(matches!(
            totals.action,
            PaletteAction::Catalog(CatalogTarget::Relation { .. })
        ));
        // dbt resources are not rows of their own, also when no table matches.
        for query in ["stg_orders", "shop.orders", "raw_orders"] {
            assert!(
                snap.search_quick_jump(query)
                    .iter()
                    .flat_map(|section| &section.items)
                    .all(|item| !matches!(
                        &item.action,
                        PaletteAction::DbtResource { unique_id, .. }
                            if unique_id == "source.warehouse.shop.orders"
                    )),
                "{query}"
            );
        }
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
    fn unavailable_commands_hide_from_the_list_and_show_dimmed_in_a_search() {
        let mut snap = sample_snapshot();
        snap.commands.push(CommandEntry {
            id: "export_results",
            label: "Export Results".into(),
            group: shortcuts::Group::Query,
            group_title: "Query",
            shortcut: shortcuts::keystroke("secondary-e"),
            keywords: "download csv parquet save",
            unavailable: Some("No results to export".into()),
        });
        snap.commands.push(CommandEntry {
            id: "run_and_export",
            label: "Run and Export".into(),
            group: shortcuts::Group::Query,
            group_title: "Query",
            shortcut: None,
            keywords: "execute download csv parquet",
            unavailable: None,
        });

        // The full list hides the command that cannot act now.
        let list = snap.search_commands("");
        let listed: Vec<&str> = list
            .iter()
            .flat_map(|section| &section.items)
            .map(|item| item.label.as_ref())
            .collect();
        assert!(!listed.contains(&"Export Results"));
        assert!(listed.contains(&"Run and Export"));

        // A search shows it last, dimmed, with the reason in the place of its
        // shortcut, even when it matches better.
        let found = snap.search_commands("export");
        let items = &found[0].items;
        assert_eq!(items[0].label.as_ref(), "Run and Export");
        let export = items.last().unwrap();
        assert_eq!(export.label.as_ref(), "Export Results");
        assert!(export.dimmed);
        assert_eq!(export.kind_label.as_deref(), Some("No results to export"));
        assert!(export.shortcut.is_none());
    }

    #[test]
    fn large_shared_catalog_search_caps_results_and_supports_cancellation() {
        let shared = Uuid::new_v4();
        let mut catalog = Catalog::empty(shared, None);
        let schema_names: Vec<String> = (0..20).map(|s| format!("schema_{s:02}")).collect();
        catalog.apply_schemas(schema_names.clone(), &CatalogSettings::default(), 1);
        let cols: Vec<CatalogColumn> = (0..50)
            .map(|c| CatalogColumn {
                name: format!("metric_col_{c}"),
                data_type: "BIGINT".into(),
                comment: None,
            })
            .collect();
        for (s_ix, schema) in schema_names.iter().enumerate() {
            let rels: Vec<RelationEntry> = (0..50)
                .map(|r| RelationEntry {
                    name: format!("events_{}", s_ix * 50 + r),
                    kind: RelationKind::Table,
                    comment: None,
                })
                .collect();
            catalog.apply_relations(schema, None, rels, 1);
            let mut col_map = BTreeMap::new();
            for r in 0..50 {
                col_map.insert(format!("events_{}", s_ix * 50 + r), cols.clone());
            }
            catalog.apply_columns(schema, None, col_map, 1);
        }
        // 20 schemas * 50 tables * 50 columns = 50,000 columns shared by 4 profiles
        // (200,000 logical column targets).
        let snap = PaletteSnapshot {
            multiple_connections: true,
            catalog_groups: vec![CatalogGroup {
                catalog: Arc::new(catalog),
                profiles: vec![
                    CatalogProfile {
                        id: Uuid::new_v4(),
                        name: "kyuubi-analytics-s".into(),
                        active: true,
                        dbt: None,
                    },
                    CatalogProfile {
                        id: Uuid::new_v4(),
                        name: "kyuubi-analytics-m".into(),
                        active: false,
                        dbt: None,
                    },
                    CatalogProfile {
                        id: Uuid::new_v4(),
                        name: "kyuubi-analytics-xl".into(),
                        active: false,
                        dbt: None,
                    },
                    CatalogProfile {
                        id: Uuid::new_v4(),
                        name: "kyuubi-analytics-xs".into(),
                        active: false,
                        dbt: None,
                    },
                ],
            }],
            ..PaletteSnapshot::default()
        };
        assert!(!snap.is_small());

        // Single-letter query matching all profile names still caps cleanly.
        let one_char = snap.search_quick_jump("t");
        assert_eq!(one_char.len(), 1);
        assert_eq!(one_char[0].items.len(), MAX_RESULTS);

        // Dotted column query skips non-matching tables and ranks exact match first.
        let found = snap.search_quick_jump("events_42.metric_col_7");
        assert_eq!(found.len(), 1);
        assert!(found[0].items.len() <= MAX_RESULTS);
        assert_eq!(found[0].items[0].label.as_ref(), "metric_col_7");

        // Stale cancellation token aborts immediately.
        let generation = AtomicU64::new(2);
        assert!(
            snap.search_quick_jump_cancellable("events", Some((&generation, 1)))
                .is_none()
        );
    }
}
