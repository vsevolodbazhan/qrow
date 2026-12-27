mod about_view;
mod activity_view;
mod assistant_tools;
mod assistant_view;
mod background;
mod button_pair;
mod catalog_tree;
mod cell_inspector;
mod commands;
mod comments;
mod connection_form;
mod connection_sharing;
mod dbt;
mod dbt_details;
mod demo;
mod environment;
mod export_dialog;
pub use export_dialog::ExportJobs;
mod format_sql;
mod log_row;
mod mcp;
mod motion;
mod output;
mod palette;
mod profile_view;
mod result_chart;
mod result_tabs;
mod result_toolbar;
mod results;
mod run_highlight;
mod setting_row;
mod settings_view;
mod settings_window;
mod shortcuts;
mod shortcuts_page;
mod sign_in_view;
mod sql_completion;
mod sql_definition;
mod sql_files;
mod status_dot;
mod status_tooltip;
mod tab_view;
mod toast;
mod unit_input;
mod updates;
mod workspace_view;
mod workspaces;
pub use crate::assets::Assets;
pub use assistant_view::CODEX_IDLE_TIMEOUT;
pub use environment::{Browser, Environment, HideWindow};
pub use workspace_view::WindowView;

use crate::themes;
use crate::{
    connector::DatabaseConnector,
    logs::{
        ExecutionId, LogChange, LogEntry, LogEvent, LogHistory, LogKind, Panel, PanelState,
        Severity,
    },
    model::{
        AssistantWorkspace, Authentication, CatalogRefresh, CatalogSettings, LINE_HEIGHT_STEP,
        MAX_EDITOR_FONT_SIZE, MAX_LINE_HEIGHT, MAX_TAB_TITLE, MAX_UI_SCALE, MIN_EDITOR_FONT_SIZE,
        MIN_LINE_HEIGHT, MIN_UI_SCALE, Profile, SYSTEM_FONT_FAMILY, SYSTEM_THEME, SavedTab,
        Settings, SharedCatalog, UI_SCALE_STEP, WORKSPACE_VERSION, Workspace,
        conversation_tab_title, copied_tab_title, unique_tab_title,
    },
    oidc, sql,
    storage::{self, Saver},
    worker::{Event, Worker},
};
use gpui_kit::component::{
    ActiveTheme, Disableable, IconName, Root, Sizable, Theme, WindowExt,
    button::{Button, ButtonVariant, ButtonVariants},
    dialog::DialogFooter,
    highlighter::{LanguageConfig, LanguageRegistry},
    input::{EditorState, Input, InputEvent, InputState, TabSize, TextareaState},
    menu::{PopupMenu, PopupMenuItem},
    select::{SearchableVec, SelectEvent},
    table::TableState,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use results::Results;
use status_dot::DotStatus;
use status_tooltip::StatusTooltip;
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::Zeroizing;

actions!(
    qrow,
    [
        RunQuery,
        FormatSql,
        ToggleComment,
        RunAndExport,
        SendAssistantMessage,
        ApproveAssistantQuery,
        CancelAssistantApproval,
        NewTab,
        ImportSqlFile,
        SaveAsSqlFile,
        PasteConnection,
        CloseTab,
        ToggleSidebar,
        ShowConnections,
        ShowSignIns,
        ToggleAssistant,
        MaximizeAssistant,
        MinimizeAssistant,
        ToggleResults,
        TransposeResult,
        InspectCell,
        InspectMenuCell,
        PreviousInspectedRow,
        NextInspectedRow,
        ToggleChart,
        ToggleActivity,
        OpenAbout,
        OpenSettings,
        IncreaseUiScale,
        DecreaseUiScale,
        SaveConnection,
        SaveSignIn,
        SubmitRename,
        CopyCatalogName,
        InsertCatalogName,
        MoveConnectionUp,
        MoveConnectionDown,
        Quit,
        CancelQuery,
        ExportResults,
        RenameTab,
        NextTab,
        PreviousTab,
        PinResult,
        CloseResult,
        NextResultTab,
        PreviousResultTab,
        CopyQuery,
        RefreshMetadata,
        NewConversation,
        FocusEditor,
        FocusResults,
        FocusCatalog,
        CheckForUpdates,
        NewWorkspace,
        ManageWorkspaces,
        ImportWorkspace,
        ExportWorkspace,
        BackupWorkspace,
        RevealWorkspaceFolder,
        SubmitWorkspaceName,
        OpenQuickJump,
        OpenCommandPalette,
        GoToDefinition,
        ShowInSchemaTree
    ]
);
#[derive(Action, Clone, PartialEq, Eq)]
#[action(namespace = qrow, no_json)]
struct SelectTab(usize);
#[derive(Action, Clone, PartialEq, Eq)]
#[action(namespace = qrow, no_json)]
pub struct SwitchToWorkspace(pub Uuid);

/// Initializes GPUI Kit, themes, the SQL language, key bindings, and menus.
/// Call once before opening a Qrow window.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    // Before the themes: they name the bundled monospace font.
    if let Err(error) = cx.text_system().add_fonts(crate::assets::fonts()) {
        eprintln!("Could not load the bundled fonts: {error:#}");
    }
    cx.set_global(ExportJobs::default());
    themes::init(cx);
    // Wide result sets need a persistent, discoverable horizontal scrollbar.
    Theme::set_scrollbar_mode(gpui_kit::component::scroll::ScrollbarMode::Always, cx);
    LanguageRegistry::singleton().register(
        "sql",
        &LanguageConfig::new(
            "sql",
            tree_sitter_sequel::LANGUAGE.into(),
            vec![],
            tree_sitter_sequel::HIGHLIGHTS_QUERY,
            "",
            "",
        ),
    );
    // Before Qrow binds keys: the keymap of GPUI Kit is the base of each
    // rebuild.
    shortcuts::init(cx);
    shortcuts::apply(&BTreeMap::new(), cx);
}

/// The start of each message about an action that waits for a connection save.
/// The end of the save clears the message.
const SAVING_NOTICE: &str = "Wait for the connection to finish saving";

/// Closes a dialog by its handle, because another one can be above it.
fn close_own_dialog(dialog: &FocusHandle, window: &mut Window, cx: &mut App) {
    Root::update(window, cx, |root, window, cx| {
        root.close_dialog_for(dialog, window, cx)
    });
}

/// Wraps a Qrow view in its window shell and the GPUI Kit root.
pub fn root(qrow: Entity<Qrow>, window: &mut Window, cx: &mut Context<Root>) -> Root {
    let shell = cx.new(|_| WindowView::new(qrow));
    Root::new(shell, window, cx)
}

fn set_menus(cx: &mut App, assistant_enabled: bool) {
    shortcuts::set_assistant_menu(cx, assistant_enabled);
    let mut menus = vec![
        Menu {
            disabled: false,
            name: "Qrow".into(),
            items: vec![
                MenuItem::action("About Qrow", OpenAbout),
                MenuItem::separator(),
                MenuItem::action("Settings…", OpenSettings),
                MenuItem::separator(),
                MenuItem::action("Quit Qrow", Quit),
            ],
        },
        Menu {
            disabled: false,
            name: "File".into(),
            items: vec![
                MenuItem::action("New query tab", NewTab),
                MenuItem::action("Import SQL file…", ImportSqlFile),
                MenuItem::action("Close tab", CloseTab),
                MenuItem::separator(),
                MenuItem::action("Paste connection", PasteConnection),
            ],
        },
        Menu {
            disabled: false,
            name: "Edit".into(),
            items: vec![
                MenuItem::os_action("Undo", gpui_kit::component::input::Undo, OsAction::Undo),
                MenuItem::os_action("Redo", gpui_kit::component::input::Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", gpui_kit::component::input::Cut, OsAction::Cut),
                MenuItem::os_action("Copy", gpui_kit::component::input::Copy, OsAction::Copy),
                MenuItem::os_action("Paste", gpui_kit::component::input::Paste, OsAction::Paste),
                MenuItem::os_action(
                    "Select all",
                    gpui_kit::component::input::SelectAll,
                    OsAction::SelectAll,
                ),
            ],
        },
    ];
    let mut view = vec![
        MenuItem::action("Command palette…", OpenCommandPalette),
        MenuItem::action("Quick jump…", OpenQuickJump),
        MenuItem::separator(),
        MenuItem::action("Connections", ShowConnections),
        MenuItem::action("Sign-Ins", ShowSignIns),
        MenuItem::action("Toggle sidebar", ToggleSidebar),
        MenuItem::action("Toggle results", ToggleResults),
        MenuItem::action("Transpose result", TransposeResult),
        MenuItem::action("Toggle chart", ToggleChart),
        MenuItem::action("Inspect cell", InspectCell),
        MenuItem::separator(),
    ];
    if assistant_enabled {
        view.push(MenuItem::action("Toggle assistant", ToggleAssistant));
        view.push(MenuItem::action("Maximize assistant", MaximizeAssistant));
        view.push(MenuItem::action("Minimize assistant", MinimizeAssistant));
    }
    view.push(MenuItem::action("Activity", ToggleActivity));
    menus.push(Menu {
        disabled: false,
        name: "View".into(),
        items: view,
    });
    let (workspaces, active_workspace) = shortcuts::workspace_menu(cx);
    if !workspaces.is_empty() {
        let mut items: Vec<MenuItem> = workspaces
            .into_iter()
            .map(|(id, name)| {
                MenuItem::action(name, SwitchToWorkspace(id)).checked(active_workspace == Some(id))
            })
            .collect();
        items.push(MenuItem::separator());
        items.push(MenuItem::action("New workspace…", NewWorkspace));
        items.push(MenuItem::action("Manage workspaces…", ManageWorkspaces));
        items.push(MenuItem::separator());
        items.push(MenuItem::action("Import workspace…", ImportWorkspace));
        items.push(MenuItem::action("Export workspace…", ExportWorkspace));
        items.push(MenuItem::action("Back up workspace…", BackupWorkspace));
        items.push(MenuItem::action(
            "Reveal workspace folder",
            RevealWorkspaceFolder,
        ));
        menus.push(Menu {
            disabled: false,
            name: "Workspace".into(),
            items,
        });
    }
    cx.set_menus(menus);
}
/// The panel of the left sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SidebarPanel {
    Connections,
    SignIns,
}

impl From<crate::model::SavedSidebarPanel> for SidebarPanel {
    fn from(panel: crate::model::SavedSidebarPanel) -> Self {
        match panel {
            crate::model::SavedSidebarPanel::Connections => Self::Connections,
            crate::model::SavedSidebarPanel::SignIns => Self::SignIns,
        }
    }
}

impl From<SidebarPanel> for crate::model::SavedSidebarPanel {
    fn from(panel: SidebarPanel) -> Self {
        match panel {
            SidebarPanel::Connections => Self::Connections,
            SidebarPanel::SignIns => Self::SignIns,
        }
    }
}

/// Computes the vertical space available to the editor + results split.
fn split_vertical_space(viewport_height: Pixels, scale: f32) -> f32 {
    (f32::from(viewport_height) - 194. * scale).max(200. * scale)
}

/// Converts a saved `editor_height_ratio` into pixel height for `viewport_height`.
fn editor_height_for_ratio(ratio: f32, viewport_height: Pixels, scale: f32) -> Pixels {
    let available = split_vertical_space(viewport_height, scale);
    let max_editor = (f32::from(viewport_height) - 294. * scale).max(100. * scale);
    px((available * ratio).clamp(100. * scale, max_editor))
}

/// Converts a pixel `editor_height` back to a clamped `editor_height_ratio`.
fn ratio_for_editor_height(editor_height: Pixels, viewport_height: Pixels, scale: f32) -> f32 {
    let available = split_vertical_space(viewport_height, scale);
    (f32::from(editor_height) / available).clamp(
        crate::model::MIN_EDITOR_HEIGHT_RATIO,
        crate::model::MAX_EDITOR_HEIGHT_RATIO,
    )
}

struct Tab {
    saved: SavedTab,
    /// Cached `(text_revision, sql)` so `snapshot()` does not flatten untouched
    /// tabs' `Rope` buffers on every autosave.
    cached_sql: std::cell::RefCell<(u64, String)>,
    revision: u64,
    pending_assistant_edit: Option<String>,
    input: Entity<EditorState>,
    /// The result tabs. A query tab always has at least one.
    results: Vec<ResultTab>,
    /// The result tab that Results shows.
    active_result: u64,
    /// The result tab of the last run. The worker sends its rows.
    live: Option<u64>,
    next_result: u64,
    /// A table for a new result tab. A run can start without a window, so
    /// pinning the last unpinned result tab makes it ready.
    spare_table: Option<(Entity<TableState<Results>>, Subscription)>,
    _subscription: Subscription,
    _observe: Subscription,
    _run_highlight: Subscription,
    worker: Option<Worker>,
    // The last Run target can differ from the profile selected for the next Run.
    worker_profile: Option<Uuid>,
    busy: bool,
    cancelling: bool,
    connected: bool,
    /// The cursor of the live result has more rows.
    more: bool,
    /// The live result holds all rows of its query.
    preview_complete: bool,
    pending_page: Option<usize>,
    status: String,
    status_detail: Option<String>,
    started: Option<Instant>,
    output: LogHistory,
    panel: PanelState,
    /// The rows of the Logs, one for each entry of `output`. Only the rows
    /// on screen are laid out and painted, so a long log keeps a drag
    /// selection fast. At the end, the list follows new entries.
    output_list: ListState,
    /// The Logs entries whose long code block shows in full.
    expanded_output: HashSet<u64>,
    current_execution: Option<ExecutionId>,
    result_session: Option<Uuid>,
    next_execution_id: u64,
    /// The SQL of the last Run, for a run after a browser sign-in.
    submitted_sql: Option<String>,
    cursor: crate::worker::Cursor,
    replay: Option<Arc<crate::export::spool::Spool>>,
    download: Option<Arc<crate::worker::Download>>,
    /// The query waits for this browser sign-in, and then runs.
    sign_in_wait: Option<sign_in_view::SignInWait>,
    cancelled_sign_in: Option<Uuid>,
    /// The query runs after an automatic sign-in, so a second sign-in
    /// error stays an error.
    signed_in_for_run: bool,
    /// A sign-out or another account released the session while the tab was
    /// busy. The next query closes it first.
    release_pending: bool,
    /// Current `(index, total)` while a multi-statement run executes.
    statement_progress: Option<(usize, usize)>,
    /// Total statements in the active or last run.
    batch_total: usize,
    /// Rows for the active statement's result are currently being fetched.
    fetching_result: bool,
    /// A result-producing statement already finished in the current batch.
    result_finished: bool,
    /// At least one statement in the current batch already executed on the server.
    batch_completed_any: bool,
}
impl Tab {
    fn set_status(&mut self, status: impl Into<String>) {
        self.status = status.into();
        self.status_detail = None;
    }

    fn set_status_detail(&mut self, status: &str, detail: impl Into<String>) {
        self.set_status(status);
        self.status_detail = Some(detail.into());
    }

    fn status_label(&self) -> String {
        match &self.status_detail {
            Some(detail) => format!("{}: {detail}", self.status),
            None => self.status.clone(),
        }
    }

    /// Show the tab name and dot state. A tab without a dot has the tooltip
    /// on the tab itself.
    fn status_tooltip(&self) -> StatusTooltip {
        StatusTooltip::new(
            self.saved.title.clone(),
            match self.dot_status() {
                Some(DotStatus::Connected) => "Idle",
                Some(DotStatus::Connecting) => "Connecting",
                Some(DotStatus::Working) => "Running",
                Some(DotStatus::Ready) => "Unread result",
                Some(DotStatus::Error) => "Unread error",
                Some(DotStatus::Attention) => unreachable!("SQL never needs approval"),
                None => "Not connected",
            },
        )
    }

    fn dot_status(&self) -> Option<DotStatus> {
        if self.panel.unread_error {
            Some(DotStatus::Error)
        } else if self.busy && !self.connected {
            Some(DotStatus::Connecting)
        } else if self.busy {
            Some(DotStatus::Working)
        } else if self.panel.has_unread_success() {
            Some(DotStatus::Ready)
        } else if self.connected {
            Some(DotStatus::Connected)
        } else {
            None
        }
    }

    fn status_suffix(&self) -> String {
        let mut label = String::new();
        if self.connected {
            label.push_str(if self.busy {
                ", connected"
            } else {
                ", connected, idle"
            });
        }
        label.push_str(self.work_suffix());
        if self.panel.unread_error {
            label.push_str(", unread error");
        }
        if self.panel.has_unread_success() {
            label.push_str(", unread query result");
        }
        label
    }

    fn work_suffix(&self) -> &'static str {
        if !self.busy {
            ""
        } else if self.connected {
            ", running"
        } else {
            ", connecting"
        }
    }

    fn can_disconnect(&self) -> bool {
        !self.busy
            && self.connected
            && self.worker_profile.is_some()
            && self.worker_profile == self.saved.profile
    }

    fn result(&self, id: u64) -> Option<&ResultTab> {
        self.results.iter().find(|result| result.id == id)
    }

    fn result_mut(&mut self, id: u64) -> Option<&mut ResultTab> {
        self.results.iter_mut().find(|result| result.id == id)
    }

    /// The result tab that Results shows.
    fn shown_result(&self) -> &ResultTab {
        self.result(self.active_result)
            .unwrap_or_else(|| &self.results[0])
    }

    fn shown_result_mut(&mut self) -> &mut ResultTab {
        let active = self.active_result;
        if let Some(pos) = self.results.iter().position(|result| result.id == active) {
            &mut self.results[pos]
        } else {
            &mut self.results[0]
        }
    }

    /// The result tab that receives the rows of the worker.
    fn live_result(&self) -> Option<&ResultTab> {
        self.live.and_then(|id| self.result(id))
    }

    /// The result holds all rows of its query.
    fn result_complete(&self, id: u64) -> bool {
        if self.live == Some(id) {
            self.preview_complete
        } else {
            self.result(id).is_some_and(|result| result.complete)
        }
    }

    /// The column names and downloaded rows of the live result. A closed live
    /// result has none.
    fn live_rows<'a>(
        &self,
        cx: &'a App,
    ) -> (Vec<&'a str>, &'a dyn crate::assistant::broker::ResultRows) {
        match self.live_result() {
            Some(result) => {
                let data = result.table.read(cx).delegate();
                (
                    data.columns
                        .iter()
                        .map(|column| column.name.as_str())
                        .collect(),
                    &data.rows,
                )
            }
            None => (Vec::new(), &[] as &[crate::model::Row; 0]),
        }
    }

    /// The column names and downloaded rows of one result tab by ID.
    fn result_rows<'a>(
        &self,
        id: u64,
        cx: &'a App,
    ) -> Option<(Vec<&'a str>, &'a dyn crate::assistant::broker::ResultRows)> {
        let result = self.result(id)?;
        let data = result.table.read(cx).delegate();
        Some((
            data.columns
                .iter()
                .map(|column| column.name.as_str())
                .collect(),
            &data.rows,
        ))
    }

    /// Summaries of the pinned result tabs kept in this query tab, bounded to
    /// `max_bytes` of JSON-encoded output so wide schemas never overflow tool
    /// responses or workspace context.
    fn pinned_result_summaries_bounded(
        &self,
        max_bytes: usize,
        cx: &App,
    ) -> Vec<crate::assistant::broker::PinnedResultSummary> {
        let summaries = self
            .results
            .iter()
            .filter(|result| result.pinned)
            .map(|result| {
                let data = result.table.read(cx).delegate();
                crate::assistant::broker::PinnedResultSummary {
                    id: result.id,
                    title: result.title.clone(),
                    columns: data
                        .columns
                        .iter()
                        .map(|column| column.name.clone())
                        .collect(),
                    columns_truncated: false,
                    downloaded_rows: data.rows.len(),
                    more_rows_available: self.can_fetch(result.id),
                    sql: result
                        .sql
                        .as_deref()
                        .map(crate::assistant::broker::bound_pinned_sql),
                }
            })
            .collect();
        crate::assistant::broker::bound_pinned_result_summaries_to(summaries, max_bytes)
    }

    /// Summaries of the pinned result tabs kept in this query tab under the
    /// default workspace-context budget.
    fn pinned_result_summaries(
        &self,
        cx: &App,
    ) -> Vec<crate::assistant::broker::PinnedResultSummary> {
        self.pinned_result_summaries_bounded(
            crate::assistant::broker::MAX_PINNED_RESULTS_SUMMARY_BYTES,
            cx,
        )
    }

    /// The result tab can fetch more rows from the server.
    fn can_fetch(&self, result: u64) -> bool {
        self.more && self.live == Some(result)
    }

    /// The live result cannot close while its query runs.
    fn can_close_result(&self, result: u64) -> bool {
        !(self.busy && self.live == Some(result))
    }

    /// The tables of all result tabs and the spare table.
    fn result_tables(&self) -> impl Iterator<Item = &Entity<TableState<Results>>> {
        self.results
            .iter()
            .map(|result| &result.table)
            .chain(self.spare_table.iter().map(|(table, _)| table))
    }

    fn pinned_results(&self) -> usize {
        self.results.iter().filter(|result| result.pinned).count()
    }

    /// Records the duration of the live result's work.
    fn stop_timing(&mut self) {
        let elapsed = self.started.take().map(|started| started.elapsed());
        if let Some(id) = self.live
            && let Some(result) = self.result_mut(id)
        {
            result.elapsed = elapsed;
        }
    }

    /// Adds an empty result tab. Its name skips the names that renamed
    /// result tabs took.
    fn add_result(
        &mut self,
        table: Entity<TableState<Results>>,
        table_observe: Subscription,
    ) -> u64 {
        let id = self.next_result;
        self.next_result += 1;
        let title = (id..)
            .map(|number| format!("Result {number}"))
            .find(|title| self.results.iter().all(|result| &result.title != title))
            .expect("an unused result name exists");
        self.results
            .push(ResultTab::new(id, title, table, table_observe));
        id
    }

    /// Marks the live result as partial when its cursor stops early.
    fn mark_partial(&mut self) {
        if let Some(id) = self.live
            && let Some(result) = self.result_mut(id)
        {
            result.unfetched = true;
        }
    }

    /// The session released the cursor. Rows that the live result did not
    /// fetch stay on the server.
    fn close_cursor(&mut self) {
        if self.more {
            self.mark_partial();
        }
        self.more = false;
        self.pending_page = None;
    }
}

/// The most result tabs that a query tab can pin. Each one can hold a full
/// preview in memory.
const MAX_PINNED_RESULTS: usize = 10;

/// One result of a query tab. The next run replaces an unpinned result.
struct ResultTab {
    id: u64,
    title: String,
    pinned: bool,
    /// The statement that made the result.
    sql: Option<String>,
    /// The connection that ran the statement.
    profile: Option<Profile>,
    table: Entity<TableState<Results>>,
    /// Whether this result tab currently shows the Chart view instead of the
    /// result table.
    chart_open: bool,
    /// Lazily created chart view for this result tab.
    chart: Option<Entity<result_chart::ResultChartView>>,
    _table_observe: Subscription,
    elapsed: Option<Duration>,
    /// The cursor closed before the server sent all rows.
    unfetched: bool,
    /// The result held all rows of its query when it stopped being live.
    complete: bool,
}

impl ResultTab {
    fn new(
        id: u64,
        title: String,
        table: Entity<TableState<Results>>,
        table_observe: Subscription,
    ) -> Self {
        Self {
            id,
            title,
            pinned: false,
            sql: None,
            profile: None,
            table,
            chart_open: false,
            chart: None,
            _table_observe: table_observe,
            elapsed: None,
            unfetched: false,
            complete: false,
        }
    }
}
struct ProfileEditor {
    transfer: connection_form::transfer::TransferForm,
    database_type: connection_form::RowSelect,
    _database_type_subscription: Subscription,
    postgres_ssl_mode: connection_form::RowSelect,
    _postgres_ssl_mode_subscription: Subscription,
    profile: Profile,
    fields: Vec<Entity<InputState>>,
    parameters: Entity<TextareaState>,
    /// The assistant notes. A change shows the byte count near the limit.
    assistant_notes: Entity<TextareaState>,
    /// Whether the form shows the byte count of the notes.
    notes_counted: bool,
    _assistant_notes_subscription: Subscription,
    idle_behavior: connection_form::ChoiceSelect,
    _idle_behavior_subscription: Subscription,
    /// Manual or automatic schema refresh.
    schema_refresh: connection_form::ChoiceSelect,
    _schema_refresh_subscription: Subscription,
    column_reads: connection_form::RowSelect,
    /// The catalog that the connection uses. A change loads the settings of
    /// the chosen catalog into the Schemas fields.
    catalog_select: connection_form::RowCombobox,
    catalog_choices: Vec<(connection_form::CatalogChoice, String)>,
    /// The catalog whose settings the fields show. The dialog compares it
    /// with the list, because the list does not report each choice.
    catalog_choice: connection_form::CatalogChoice,
    /// The ID that a new shared catalog gets.
    new_catalog: Uuid,
    shared_name: Entity<InputState>,
    preferred_select: connection_form::RowSelect,
    preferred_choices: Vec<(Option<Uuid>, String)>,
    authentication: connection_form::AuthenticationSelect,
    /// The Sign-in list and its choices, in the order of the sign-ins.
    sign_in: connection_form::RowCombobox,
    sign_in_choices: Vec<(Uuid, String)>,
    tls: bool,
    read_only: bool,
    _authentication_subscription: Subscription,
    _sign_in_subscription: Subscription,
    /// The dbt project fields.
    dbt: dbt::DbtForm,
    is_new: bool,
    /// The form came from Paste connection.
    pasted: Option<connection_sharing::PastedConnection>,
    error: Option<String>,
    /// The errors of single fields, by index in `fields`. Each shows below
    /// its field; `error` holds an error of the whole form for the footer.
    field_errors: Vec<(usize, String)>,
    /// The field to focus in the next frame: the first invalid one.
    focus_field: std::cell::Cell<Option<usize>>,
    saving: Option<mpsc::Receiver<Result<ProfileSave, String>>>,
    /// The dialog of the form, until the user dismisses it during a save. The
    /// error of a failed quit can open above it.
    dialog: Option<FocusHandle>,
}
struct ProfileSave {
    profile: Profile,
    /// The shared catalog that the connection uses, with its edited settings.
    shared: Option<SharedCatalog>,
    password_changed: bool,
    /// The sign-in of a pasted connection, which the workspace does not have.
    sign_in: Option<crate::model::SignIn>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProfileSaveAction {
    Keep,
    Update,
    Reconnect,
}

fn profile_save_action(
    previous: Option<&Profile>,
    updated: &Profile,
    password_changed: bool,
) -> ProfileSaveAction {
    let Some(previous) = previous else {
        return ProfileSaveAction::Keep;
    };
    if password_changed || !previous.connection_identity_eq(updated) {
        ProfileSaveAction::Reconnect
    } else if previous != updated {
        ProfileSaveAction::Update
    } else {
        ProfileSaveAction::Keep
    }
}
/// A tab keeps its identity while it is renamed, so the editor holds the tab's
/// id rather than its position in the bar.
struct TabEditor {
    tab: Uuid,
    title: Entity<InputState>,
    error: Option<String>,
}
/// Kit's `ContextMenu` wrapper cannot be handed back to `TabBar`, which accepts
/// `Tab` values only. Qrow therefore owns its context menus itself.
struct ContextMenu {
    position: Point<Pixels>,
    view: Entity<PopupMenu>,
    _subscription: Subscription,
}

/// Sidebar labels truncate long connection names without adding information.
const MAX_PROFILE_DISPLAY_NAME: usize = 40;

fn truncate_display_name(name: &str) -> String {
    let mut chars = name.chars();
    let truncated: String = chars.by_ref().take(MAX_PROFILE_DISPLAY_NAME).collect();
    if chars.next().is_none() {
        truncated
    } else {
        let mut display: String = name
            .chars()
            .take(MAX_PROFILE_DISPLAY_NAME.saturating_sub(1))
            .collect();
        display.push('…');
        display
    }
}

fn installed_fonts(cx: &App) -> Vec<String> {
    let mut fonts = cx.text_system().all_font_names();
    fonts.retain(|font| !font.is_empty());
    // The macOS font list has only the installed fonts; the bundled fonts
    // are in the GPUI text system and are always there.
    for font in [
        crate::model::INTERFACE_FONT_FAMILY,
        crate::model::MONOSPACE_FONT_FAMILY,
        "Menlo",
    ] {
        if !fonts.iter().any(|name| name == font) {
            fonts.insert(0, font.into());
        }
    }
    fonts
}

fn is_bundled_or_system_font(font: &str) -> bool {
    matches!(
        font,
        SYSTEM_FONT_FAMILY
            | crate::model::INTERFACE_FONT_FAMILY
            | crate::model::MONOSPACE_FONT_FAMILY
            | "Menlo"
    )
}

fn font_available(font: &str, installed: &[String]) -> bool {
    is_bundled_or_system_font(font) || installed.iter().any(|available| available == font)
}

/// The SQL editor indents with spaces, so a formatted query and a typed indent
/// look the same.
fn editor_tab_size(settings: &Settings) -> TabSize {
    TabSize {
        tab_size: usize::from(settings.editor_tab_size),
        hard_tabs: false,
    }
}

fn apply_ui_theme(settings: &Settings, window: &mut Window, cx: &mut App) {
    let font_size = {
        let theme = gpui_kit::component::Theme::global_mut(cx);
        theme.font_family = settings.ui_font_family.clone().into();
        theme.font_size = px(14. * settings.ui_scale);
        theme.mono_font_size = px(13. * settings.ui_scale);
        // Notifications start below the query tabs, so they never cover the
        // tab that a notification is about.
        theme.notification.margins.top = gpui_kit::component::TITLE_BAR_HEIGHT
            + px(workspace_view::TAB_BAR_HEIGHT * settings.ui_scale)
            + theme.notification.margins.right;
        theme.font_size
    };
    gpui_kit::component::Theme::sync_base(cx);
    window.set_rem_size(font_size);
    window.refresh();
    // The Settings window and the main window share the interface scale.
    let current = window.window_handle();
    for handle in cx.windows() {
        if handle != current {
            let _ = handle.update(cx, |_, window, _| {
                window.set_rem_size(font_size);
                window.refresh();
            });
        }
    }
}

/// The width of `text` on one line in `font` at `size`.
fn text_width(window: &mut Window, text: &str, font: &Font, size: Pixels) -> Pixels {
    if text.is_empty() {
        return px(0.);
    }
    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(SharedString::from(text.to_owned()), size, &[run], None)
        .width
}

fn panel_empty_state(message: impl Into<SharedString>, cx: &App) -> Div {
    let message = message.into();
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .font_family(cx.theme().font_family.clone())
        .text_size(rems(13. / 14.))
        .text_color(cx.theme().muted_foreground)
        .child(
            div()
                .id("panel-empty-state")
                .test_support()
                .aria_label(message.clone())
                .child(message),
        )
}

struct PendingQuit {
    workspace: Workspace,
    workspace_receipt: storage::SaveReceipt,
    workspace_done: Option<storage::SaveResult>,
    settings: Settings,
    settings_receipt: Option<storage::SaveReceipt>,
    settings_done: Option<storage::SaveResult>,
}

pub struct Qrow {
    mcp: crate::mcp::Service,
    /// The tabs that MCP clients asked for since the last tick.
    mcp_tabs: Vec<crate::mcp::NewTab>,
    settings: Settings,
    assistant: AssistantWorkspace,
    assistant_state: assistant_view::AssistantState,
    /// The assistant pane view. Qrow renders it beside the workspace.
    assistant_pane: Entity<assistant_view::AssistantPane>,
    /// The panel of the sidebar, in a view of its own.
    sidebar_view: Entity<workspace_view::QrowPart>,
    /// The SQL editor of the active tab, in a view of its own.
    sql_editor_view: Entity<workspace_view::QrowPart>,
    /// The result toolbar and the result table of the active tab, in a view
    /// of its own.
    results_view: Entity<workspace_view::QrowPart>,
    fonts: Vec<String>,
    /// Whether `fonts` has been populated from the OS font list.
    fonts_loaded: bool,
    settings_open: bool,
    /// The Settings window, while it is open. There is at most one.
    settings_window: Option<AnyWindowHandle>,
    /// The page that Settings shows when it opens.
    about_open: bool,
    /// Update checks of a release build and their state.
    updates: updates::Updates,
    settings_form: Option<settings_view::SettingsForm>,
    profiles: Vec<Profile>,
    /// The schema catalogs that several connections share.
    shared_catalogs: Vec<SharedCatalog>,
    tabs: Vec<Tab>,
    exports: Vec<export_dialog::background::Entry>,
    active: usize,
    active_tabs: BTreeMap<Uuid, Uuid>,
    /// Scrolls the query tab strip to show the active tab.
    tab_scroll: ScrollHandle,
    /// The Logs font, size, and line height that the Logs rows were measured
    /// with.
    output_typography: Option<(SharedString, Pixels, f32)>,
    form: Option<ProfileEditor>,
    tab_form: Option<TabEditor>,
    result_form: Option<result_tabs::ResultEditor>,
    menu: Option<ContextMenu>,
    /// The autocomplete popup of the SQL editor.
    completion: Option<sql_completion::CompletionPopup>,
    /// Pending pause-triggered autocomplete timer for the active SQL editor.
    completion_auto_pending: Option<sql_completion::AutoCompletionPending>,
    /// Programmatic edit `(tab_id, text_revision)` that must not arm pause autocomplete.
    completion_auto_suppressed: Option<(Uuid, u64)>,
    /// Edit `(tab_id, text_revision)` that arrived while a popup was open, consumed
    /// once the matching observe pass decides whether the popup closed.
    completion_pending_edit_rearm: Option<(Uuid, u64)>,
    /// For each connection, the idle report count of its catalog when the
    /// suggestions last started a read. Until the next report, the read
    /// counts as running, so the list does not show the last error.
    completion_reads: std::collections::HashMap<Uuid, u64>,
    /// The statements of the editor text of the query tab that last asked
    /// for suggestions, so that a cursor move or an edit does not read the
    /// whole SQL again.
    completion_statements: Option<(Uuid, crate::completion::Statements)>,
    /// A Go to Definition that waits for the metadata cache to load.
    pending_definition: Option<sql_definition::PendingDefinition>,
    /// The dbt details box of the table or column under the pointer.
    sql_hover: Option<sql_definition::SqlHover>,
    /// Changes when the box closes, so that a box that waits for its delay
    /// does not show after a key, a click, or a scroll.
    sql_hover_generation: u64,
    /// The names of the active editor that open dbt details.
    definition_marks: std::cell::RefCell<Option<sql_definition::DefinitionMarks>>,
    /// The statements of the editor text that Go to Definition last read.
    definition_statements: std::cell::RefCell<Option<(Uuid, crate::completion::Statements)>>,
    store: Option<storage::DataStore>,
    settings_saver: Option<storage::SettingsSaver>,
    last_saved_settings: Option<Settings>,
    saver: Option<Saver>,
    dirty: Option<Instant>,
    message: Option<String>,
    demo: bool,
    credentials: Arc<dyn storage::Credentials>,
    tokens: Arc<dyn storage::TokenStore>,
    browser: Option<environment::Browser>,
    hide_window: HideWindow,
    /// A closed full-screen window hides after it leaves full screen.
    leaving_full_screen: bool,
    /// A quit during that time replaces the hide, also when the quit fails.
    hide_after_full_screen: bool,
    workspace_manager_open: bool,
    workspace_manager_selected: Option<Uuid>,
    workspace_manager_focus: FocusHandle,
    workspace_manager_scroll: ScrollHandle,
    workspace_name_form: Option<workspaces::WorkspaceNameForm>,
    export_workspace_form: Option<workspaces::ExportWorkspaceForm>,
    workspace_switch_warning_open: bool,
    workspace_summaries: std::collections::HashMap<Uuid, (usize, usize)>,
    /// Reusable sign-ins. The service owns their tokens and identities.
    sign_ins: Vec<crate::model::SignIn>,
    oidc: Arc<oidc::Service>,
    external_auth: Arc<crate::external_auth::Service>,
    sign_in_ui: sign_in_view::SignInState,
    connector: Arc<DatabaseConnector>,
    sidebar: bool,
    /// The panel that the sidebar shows, also while it is hidden.
    sidebar_panel: SidebarPanel,
    sidebar_width: Pixels,
    /// The focus inside the sidebar, which a hidden sidebar gives back.
    sidebar_focus: FocusHandle,
    editor_height: Pixels,
    editor_height_ratio: Option<f32>,
    pending_editor_height_ratio: Option<f32>,
    resize: Option<(bool, Point<Pixels>, Pixels, bool)>,
    window_state_path: Option<std::path::PathBuf>,
    window_bounds_dirty: Option<(Instant, storage::SavedWindowBounds)>,
    window_bounds_save_lock: Arc<std::sync::Mutex<()>>,
    window_bounds_pending:
        Arc<std::sync::Mutex<Option<(std::path::PathBuf, storage::SavedWindowBounds)>>>,
    focus: FocusHandle,
    _quit: Subscription,
    _appearance: Subscription,
    _window_bounds: Subscription,
    /// Gives the focus back when the focused element leaves the window.
    _focus_lost: Subscription,
    _assistant_submit: Subscription,
    pending_quit: Option<PendingQuit>,
    /// The open question about closing or quitting, or the error of a failed
    /// quit. Close and Quit wait for its answer. Its dialog owns the value, so
    /// the question ends however the dialog closes.
    quit_question: std::rc::Weak<()>,
    quit_work_confirmed: bool,
    quit_confirmed: bool,
    finished: bool,
    wake: async_channel::Sender<()>,
    catalog: catalog_tree::CatalogTree,
    _catalog_subscriptions: [Subscription; 2],
    /// The background work of each connection. It covers the main area of
    /// the window while it is open.
    activity: Entity<activity_view::ActivityView>,
    _activity_events: Subscription,
    /// The indexes of the dbt manifests of the connections.
    dbt: dbt::DbtProjects,
    /// The dbt resource of the open dbt details sheet.
    dbt_details: Option<Entity<dbt_details::DbtDetailsView>>,
    /// The schema tree row that opened the dbt details sheet. Closing the
    /// sheet returns the focus to it.
    dbt_details_origin: Option<SharedString>,
    /// The open Cell Value Inspector sheet, if any.
    cell_inspector: Option<Entity<cell_inspector::CellInspectorView>>,
    /// Last rendered result table and whether it had a cell selection, so
    /// selection changes notify the cached results toolbar even after switching
    /// query tabs or pinned result tabs.
    last_result_selection: std::cell::Cell<Option<(EntityId, bool)>>,
    /// The open Command Palette / Quick Jump modal, if any.
    palette: Option<Entity<palette::PaletteView>>,
    /// The dialog of the palette. Another dialog can open above it.
    palette_dialog: Option<FocusHandle>,
    /// The height of the status bar in the last frame. Side sheets end
    /// above it.
    status_bar_height: std::rc::Rc<std::cell::Cell<Pixels>>,
    /// Measured space available to the workspace and Activity takeover.
    workspace_body_size: std::rc::Rc<std::cell::Cell<Size<Pixels>>>,
    _demo_manifest: Option<tempfile::NamedTempFile>,
}
impl Qrow {
    fn ui_px(&self, value: f32) -> Pixels {
        px(self.settings.ui_scale * value)
    }
    pub fn new(
        environment: Environment,
        started: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (wake, notifications) = async_channel::bounded(1);
        let save_wake = wake.clone();
        let demo = environment.is_demo();
        let (demo_manifest, demo_error) = if demo {
            match demo::manifest() {
                Ok(manifest) => (Some(manifest), None),
                Err(error) => (
                    None,
                    Some(format!("Cannot open the demo dbt project: {error}")),
                ),
            }
        } else {
            (None, None)
        };
        let (mut workspace, mut message, store, settings_saver, saver, workspace_local) =
            if let Some(data_dir) = environment.data_directory() {
                let data_dir = data_dir.clone();
                let local_dir = environment
                    .local_directory()
                    .cloned()
                    .unwrap_or_else(|| data_dir.clone());
                match storage::DataStore::open(data_dir, local_dir, move || {
                    let _ = save_wake.try_send(());
                }) {
                    Ok(opened) => {
                        let mut workspace = opened.workspace;
                        workspace.settings = opened.settings;
                        let notice = (!opened.notices.is_empty()).then(|| opened.notices.join(" "));
                        let local = Some(opened.store.active_local_directory());
                        (
                            workspace,
                            notice,
                            Some(opened.store),
                            Some(opened.settings_saver),
                            Some(opened.workspace_saver),
                            local,
                        )
                    }
                    Err(e) => (
                        Workspace::default(),
                        Some(format!(
                            "Cannot open workspace: {e}. Saving disabled to protect the existing file."
                        )),
                        None,
                        None,
                        None,
                        None,
                    ),
                }
            } else if let Some(path) = environment.workspace() {
                let path = path.clone();
                match Saver::open(path, move || {
                    let _ = save_wake.try_send(());
                }) {
                    Ok((workspace, saver)) => {
                        let notice = saver.newer.as_ref().map(storage::NewerData::notice);
                        (
                            workspace,
                            notice,
                            None,
                            None,
                            Some(saver),
                            environment.local_directory().cloned(),
                        )
                    }
                    Err(e) => (
                        Workspace::default(),
                        Some(format!(
                            "Cannot open workspace: {e}. Saving disabled to protect the existing file."
                        )),
                        None,
                        None,
                        None,
                        None,
                    ),
                }
            } else {
                (
                    demo_workspace(demo_manifest.as_ref()),
                    demo_error,
                    None,
                    None,
                    None,
                    None,
                )
            };
        workspace.normalize();
        workspace.settings.sanitize();
        let needs_system_fonts = ![
            workspace.settings.editor_font_family.as_str(),
            workspace.settings.logs_font_family.as_str(),
            workspace.settings.chart_font_family.as_str(),
            workspace.settings.assistant_font_family.as_str(),
            workspace.settings.ui_font_family.as_str(),
        ]
        .into_iter()
        .all(is_bundled_or_system_font);
        let fonts = if needs_system_fonts {
            installed_fonts(cx)
        } else {
            Vec::new()
        };
        let mut unavailable_theme = false;
        if !themes::is_available(&workspace.settings.theme, cx) {
            workspace.settings.theme = Settings::default().theme;
            unavailable_theme = true;
            let warning = "The saved theme is unavailable, so Qrow is using System.";
            if let Some(message) = &mut message {
                message.push(' ');
                message.push_str(warning);
            } else {
                message = Some(warning.into());
            }
        }
        let mut unavailable_font = !font_available(&workspace.settings.editor_font_family, &fonts);
        if unavailable_font {
            workspace.settings.editor_font_family = Settings::default().editor_font_family;
            let warning = "The saved editor font is unavailable, so Qrow is using JetBrains Mono.";
            if let Some(message) = &mut message {
                message.push(' ');
                message.push_str(warning);
            } else {
                message = Some(warning.into());
            }
        }
        if !font_available(&workspace.settings.logs_font_family, &fonts) {
            workspace.settings.logs_font_family = Settings::default().logs_font_family;
            unavailable_font = true;
            let warning = "The saved Logs font is unavailable, so Qrow is using JetBrains Mono.";
            if let Some(message) = &mut message {
                message.push(' ');
                message.push_str(warning);
            } else {
                message = Some(warning.into());
            }
        }
        if !font_available(&workspace.settings.chart_font_family, &fonts) {
            workspace.settings.chart_font_family = Settings::default().chart_font_family;
            unavailable_font = true;
            let warning = "The saved chart font is unavailable, so Qrow is using IBM Plex Sans.";
            if let Some(message) = &mut message {
                message.push(' ');
                message.push_str(warning);
            } else {
                message = Some(warning.into());
            }
        }
        if !font_available(&workspace.settings.assistant_font_family, &fonts) {
            workspace.settings.assistant_font_family = Settings::default().assistant_font_family;
            unavailable_font = true;
            let warning =
                "The saved assistant font is unavailable, so Qrow is using IBM Plex Sans.";
            if let Some(message) = &mut message {
                message.push(' ');
                message.push_str(warning);
            } else {
                message = Some(warning.into());
            }
        }
        if !font_available(&workspace.settings.ui_font_family, &fonts) {
            workspace.settings.ui_font_family = Settings::default().ui_font_family;
            unavailable_font = true;
            let warning =
                "The saved interface font is unavailable, so Qrow is using IBM Plex Sans.";
            if let Some(message) = &mut message {
                message.push(' ');
                message.push_str(warning);
            } else {
                message = Some(warning.into());
            }
        }
        let scale = workspace.settings.ui_scale;
        set_menus(cx, workspace.settings.assistant.enabled);
        shortcuts::apply(&workspace.settings.shortcuts, cx);
        themes::apply(&workspace.settings.theme, Some(window), cx);
        apply_ui_theme(&workspace.settings, window, cx);
        let quit = cx.on_app_quit(|this, cx| {
            this.finish(cx);
            async {}
        });
        let mut assistant_state = assistant_view::AssistantState::new(cx);
        let assistant_pane = {
            let qrow = cx.entity();
            cx.new(|cx| assistant_view::AssistantPane::new(&qrow, window, cx))
        };
        let (sidebar_view, sql_editor_view, results_view) = {
            let qrow = cx.entity();
            (
                cx.new(|cx| {
                    workspace_view::QrowPart::new(&qrow, Self::sidebar_content, |q| q.sidebar, cx)
                }),
                cx.new(|cx| workspace_view::QrowPart::new(&qrow, Self::sql_editor, |_| true, cx)),
                cx.new(|cx| {
                    workspace_view::QrowPart::new(
                        &qrow,
                        Self::results_content,
                        |q| {
                            !q.settings.results_minimized
                                && q.tabs[q.active].panel.selected != Panel::Output
                        },
                        cx,
                    )
                }),
            )
        };
        let composer = assistant_pane.read(cx).composer().clone();
        let assistant_submit = cx.subscribe_in(
            &composer,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = event {
                    this.send_assistant(window, cx);
                }
            },
        );
        let external_auth = Arc::new(crate::external_auth::Service::new(environment.browser()));
        external_auth.configure(&workspace.profiles);
        let external_wake = wake.clone();
        external_auth.set_on_change(Arc::new(move || {
            let _ = external_wake.try_send(());
        }));
        let oidc = oidc::Service::new(environment.tokens(), environment.trust());
        oidc.configure(&workspace.sign_ins, &workspace.profiles);
        let status_wake = wake.clone();
        oidc.set_on_change(Arc::new(move || {
            let _ = status_wake.try_send(());
        }));
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            if this.settings.theme == SYSTEM_THEME {
                themes::apply(SYSTEM_THEME, Some(window), cx);
                apply_ui_theme(&this.settings, window, cx);
                cx.notify();
            }
        });
        // A list draws only its rows on the screen, and a closed part draws
        // no content, so a focused field can leave the window. The keys then
        // go to no element, and Escape and the close button of a sheet or a
        // dialog do nothing. The focus goes to the nearest element around
        // the field that is still in the window, for example the sheet. In
        // the workspace, like after a failed query hides the focused result
        // table, the focus goes to the SQL editor, so that typing and
        // shortcuts like ⌘B continue to operate.
        let focus_lost = cx.on_focus_lost(window, |this: &mut Self, window, cx| {
            if let Some(target) = window.focus_lost_restore_target(cx)
                && !target.contains(&this.focus, window)
            {
                window.focus(&target, cx);
            } else {
                let editor = this.tabs[this.active].input.clone();
                editor.update(cx, |editor, cx| editor.focus(window, cx));
            }
        });
        let mut catalog = catalog_tree::CatalogTree::new(workspace_local.clone(), window, cx);
        catalog.scope = workspace.search_scope.clone();
        let catalog_subscriptions = [
            cx.subscribe(
                &catalog.state,
                |this, _, event: &gpui_kit::base::TreeEvent, cx| {
                    this.catalog_expansion_changed(event, cx)
                },
            ),
            cx.subscribe(&catalog.search, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.catalog_search_changed(cx);
                }
            }),
        ];
        let activity = cx.new(|cx| activity_view::ActivityView::new(window, cx));
        cx.set_global(toast::FailureSink(cx.weak_entity()));
        // The saved dbt indexes are in the local data directory, which the
        // workspace lock protects. Without a saved workspace, they stay in
        // memory.
        let dbt_directory = workspace_local
            .as_ref()
            .filter(|_| saver.is_some() && !demo)
            .map(|local| storage::dbt_index_directory(local));
        let dbt = dbt::DbtProjects::new(dbt_directory, wake.clone());
        // Assistant transcripts follow the same rule as the dbt indexes.
        assistant_state.store = assistant_view::transcript_store(
            workspace_local
                .as_deref()
                .filter(|_| saver.is_some() && !demo),
        );
        let activity_events = cx.subscribe_in(&activity, window, |this, _, event, window, cx| {
            this.activity_event(event, window, cx)
        });
        let window_bounds_sub = cx.observe_window_bounds(window, |this, window, cx| {
            this.record_window_bounds(window, cx);
        });
        let initial_layout = workspace.layout.clone().unwrap_or_default();
        let initial_editor_height = initial_layout
            .editor_height_ratio
            .map(|ratio| editor_height_for_ratio(ratio, window.viewport_size().height, scale))
            .unwrap_or_else(|| px(285. * scale));
        let window_state_path = environment
            .local_directory()
            .filter(|_| !demo && saver.is_some())
            .map(|local| storage::window_state_path(local));
        let last_saved_settings = Some(workspace.settings.clone());
        let mut this = Self {
            // One endpoint for the machine, so that a client configuration
            // stays valid in every workspace.
            mcp: crate::mcp::Service::new(
                environment
                    .local_directory()
                    .map(std::path::PathBuf::as_path)
                    .filter(|_| saver.is_some()),
            ),
            mcp_tabs: Vec::new(),
            settings: workspace.settings,
            assistant: workspace.assistant,
            assistant_state,
            assistant_pane,
            sidebar_view,
            sql_editor_view,
            results_view,
            fonts,
            fonts_loaded: needs_system_fonts,
            settings_open: false,
            settings_window: None,
            about_open: false,
            updates: updates::Updates::new(environment.updates(), &environment.trust()),
            settings_form: None,
            profiles: workspace.profiles,
            shared_catalogs: workspace.shared_catalogs,
            tabs: vec![],
            exports: vec![],
            active: workspace.active_tab,
            active_tabs: workspace.active_tabs.clone(),
            tab_scroll: ScrollHandle::new(),
            output_typography: None,
            form: None,
            tab_form: None,
            result_form: None,
            menu: None,
            completion: None,
            completion_auto_pending: None,
            completion_auto_suppressed: None,
            completion_pending_edit_rearm: None,
            completion_reads: std::collections::HashMap::new(),
            completion_statements: None,
            pending_definition: None,
            sql_hover: None,
            sql_hover_generation: 0,
            definition_statements: std::cell::RefCell::new(None),
            definition_marks: std::cell::RefCell::new(None),
            store,
            settings_saver,
            last_saved_settings,
            saver,
            dirty: (!demo && (unavailable_font || unavailable_theme)).then(Instant::now),
            message,
            demo,
            credentials: environment.credentials(),
            tokens: environment.tokens(),
            browser: environment.browser(),
            hide_window: environment.hide_window(),
            leaving_full_screen: false,
            hide_after_full_screen: false,
            workspace_manager_open: false,
            workspace_manager_selected: None,
            workspace_manager_focus: cx.focus_handle().tab_stop(true),
            workspace_manager_scroll: ScrollHandle::new(),
            workspace_name_form: None,
            export_workspace_form: None,
            workspace_switch_warning_open: false,
            workspace_summaries: std::collections::HashMap::new(),
            sign_ins: workspace.sign_ins,
            oidc,
            external_auth,
            sign_in_ui: sign_in_view::SignInState::new(environment.browser()),
            connector: Arc::new(DatabaseConnector::new(environment.trust())),
            sidebar: initial_layout.sidebar_open,
            sidebar_panel: initial_layout.sidebar_panel.into(),
            sidebar_width: px(initial_layout.sidebar_width * scale),
            sidebar_focus: cx.focus_handle(),
            editor_height: initial_editor_height,
            editor_height_ratio: initial_layout.editor_height_ratio,
            pending_editor_height_ratio: initial_layout.editor_height_ratio,
            resize: None,
            window_state_path,
            window_bounds_dirty: None,
            window_bounds_save_lock: Arc::new(std::sync::Mutex::new(())),
            window_bounds_pending: Arc::new(std::sync::Mutex::new(None)),
            focus: cx.focus_handle(),
            _quit: quit,
            _appearance: appearance,
            _window_bounds: window_bounds_sub,
            _focus_lost: focus_lost,
            _assistant_submit: assistant_submit,
            pending_quit: None,
            quit_question: Default::default(),
            quit_work_confirmed: false,
            quit_confirmed: false,
            finished: false,
            wake,
            catalog,
            _catalog_subscriptions: catalog_subscriptions,
            activity,
            _activity_events: activity_events,
            dbt,
            dbt_details: None,
            dbt_details_origin: None,
            cell_inspector: None,
            last_result_selection: std::cell::Cell::new(None),
            palette: None,
            palette_dialog: None,
            status_bar_height: Default::default(),
            workspace_body_size: Default::default(),
            _demo_manifest: demo_manifest,
        };
        for tab in workspace.tabs {
            let tab = this.make_tab(tab, window, cx);
            this.tabs.push(tab);
        }
        if this.tabs.is_empty() {
            let tab = this.make_tab(
                SavedTab::new(1, this.profiles.first().map(|p| p.id)),
                window,
                cx,
            );
            this.tabs.push(tab);
        }
        this.active = this.active.min(this.tabs.len() - 1);
        this.sync_catalog_keys();
        // The worker loads the saved dbt indexes and starts its watches.
        this.sync_dbt();
        this.assistant_state.composer_target = this
            .tabs
            .get(this.active)
            .map(|tab| assistant_view::ComposerTarget::Tab(tab.saved.id));
        if demo {
            let sql = this.tabs[this.active].input.read(cx).value().to_string();
            this.seed_demo(this.active, sql, cx);
        }
        if demo {
            this.expand_demo_catalog();
        }
        this.rebuild_catalog_tree(cx);
        this.sync_workspace_menus(cx);
        this.tabs[this.active]
            .input
            .update(cx, |s, cx| s.focus(window, cx));
        cx.spawn_in(window, async move |weak, cx| {
            let mut next_delay: Option<Duration> = None;
            loop {
                if let Some(delay) = next_delay {
                    use std::future::Future as _;
                    let mut timer = std::pin::pin!(cx.background_executor().timer(delay));
                    let mut recv = std::pin::pin!(notifications.recv());
                    let keep_going = std::future::poll_fn(|cx| {
                        if let std::task::Poll::Ready(res) = recv.as_mut().poll(cx) {
                            return std::task::Poll::Ready(res.is_ok());
                        }
                        if timer.as_mut().poll(cx).is_ready() {
                            return std::task::Poll::Ready(true);
                        }
                        std::task::Poll::Pending
                    })
                    .await;
                    if !keep_going {
                        break;
                    }
                } else if notifications.recv().await.is_err() {
                    break;
                }
                // Settings also renders this entity. Its last rendered window
                // can be closed, so resolve ticks through the main window.
                match cx
                    .update(|window, cx| weak.update(cx, |this, cx| this.tick(window, cx)))
                    .and_then(std::convert::identity)
                {
                    Ok(delay) => next_delay = delay,
                    Err(_) => break,
                }
            }
        })
        .detach();
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| {
                this.request_close(window, cx);
            })
            .is_err()
        });
        // Native termination may bypass our Quit action and the window close guard.
        cx.on_release(|this, cx| this.finish(cx)).detach();
        this.restore_mcp(workspace_local.as_deref(), cx);
        this.start_update_checks(window, cx);
        eprintln!(
            "Qrow GPUI initialized in {:.0} ms{}",
            started.elapsed().as_secs_f64() * 1000.,
            if demo { " (demo)" } else { "" }
        );
        this
    }
    fn make_tab(&self, mut saved: SavedTab, window: &mut Window, cx: &mut Context<Self>) -> Tab {
        let tab_id = saved.id;
        let input = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .soft_wrap(false)
                .tab_size(editor_tab_size(&self.settings))
                .placeholder(shortcuts::run_hint(cx))
                .default_value(saved.sql.clone())
        });
        self.install_definitions(&input, tab_id, cx);
        let subscription = cx.subscribe_in(&input, window, move |this, _, event, window, cx| {
            if matches!(event, InputEvent::Blur) {
                this.close_completion(cx);
            }
            if matches!(event, InputEvent::Focus) {
                this.preload_completion(tab_id);
            }
            if matches!(event, InputEvent::Change) {
                let mut assistant_edit = false;
                if let Some(tab) = this.tabs.iter_mut().find(|tab| tab.saved.id == tab_id) {
                    // Only an assistant edit needs the text: it does not
                    // count as a change of the user.
                    assistant_edit = tab
                        .pending_assistant_edit
                        .take()
                        .is_some_and(|edit| tab.input.read(cx).value() == edit.as_str());
                    if !assistant_edit {
                        tab.revision = tab.revision.saturating_add(1);
                    }
                }
                this.sql_changed(cx);
                this.note_completion_edit(tab_id, assistant_edit, window, cx);
            }
        });
        // The autocomplete popup follows the cursor and the text.
        let observe = cx.observe_in(&input, window, move |this, _, window, cx| {
            this.handle_completion_observe(tab_id, window, cx);
        });
        let run_highlight =
            run_highlight::track(&input, saved.id, self.tab_database_type(saved.profile), cx);
        let (table, table_observe) = self.result_table(saved.profile, window, cx);
        let initial_sql_rev = input.read(cx).text_revision();
        let initial_sql = std::mem::take(&mut saved.sql);
        Tab {
            saved,
            cached_sql: std::cell::RefCell::new((initial_sql_rev, initial_sql)),
            revision: 0,
            pending_assistant_edit: None,
            input,
            results: vec![ResultTab::new(1, "Result 1".into(), table, table_observe)],
            active_result: 1,
            live: None,
            next_result: 2,
            spare_table: None,
            _subscription: subscription,
            _observe: observe,
            _run_highlight: run_highlight,
            worker: None,
            worker_profile: None,
            busy: false,
            cancelling: false,
            connected: false,
            more: false,
            preview_complete: false,
            pending_page: None,
            status: "Not connected".into(),
            status_detail: None,
            started: None,
            output: LogHistory::default(),
            panel: PanelState::default(),
            output_list: output::output_list(),
            expanded_output: HashSet::new(),
            current_execution: None,
            result_session: None,
            submitted_sql: None,
            cursor: crate::worker::Cursor::Unavailable,
            replay: None,
            download: None,
            sign_in_wait: None,
            cancelled_sign_in: None,
            signed_in_for_run: false,
            release_pending: false,
            statement_progress: None,
            batch_total: 1,
            fetching_result: false,
            result_finished: false,
            batch_completed_any: false,
            next_execution_id: 1,
        }
    }
    /// An empty result table. `profile` is the connection of the query tab.
    fn result_table(
        &self,
        profile: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<TableState<Results>>, Subscription) {
        let scale = self.settings.ui_scale;
        let table = cx.new(|cx| {
            let mut results = Results::default();
            results.set_ui_scale(scale, cx);
            results.export = self.settings.export.clone();
            results.copy_format = self.settings.copy_format;
            if let Some(profile) = self
                .profiles
                .iter()
                .find(|candidate| Some(candidate.id) == profile)
            {
                results.set_export_profile(profile);
            }
            cx.subscribe_self(results::remember_resize).detach();
            // The results delegate owns the selection: a range of cells.
            TableState::new(results, window, cx)
                .col_selectable(false)
                .row_selectable(false)
        });
        let observe = cx.observe(&table, |this, table, cx| {
            this.on_result_table_changed(table, cx);
        });
        (table, observe)
    }

    /// Synchronize the Cell Value Inspector and selection-dependent toolbar
    /// controls when a result table changes, without redrawing the window on
    /// ordinary hover or scroll frames.
    fn on_result_table_changed(
        &mut self,
        table: Entity<TableState<Results>>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let shown = tab.shown_result();
        if shown.table != table {
            return;
        }
        let key = Some((
            table.entity_id(),
            table.read(cx).delegate().selection.is_some(),
        ));
        if key != self.last_result_selection.get() {
            self.last_result_selection.set(key);
            self.results_view.update(cx, |_, cx| cx.notify());
        }
        if self.cell_inspector.is_some() {
            self.sync_cell_inspector(cx);
        }
    }
    pub(super) fn current_layout(&self) -> crate::model::WorkspaceLayout {
        let mut layout = crate::model::WorkspaceLayout {
            sidebar_open: self.sidebar,
            sidebar_panel: self.sidebar_panel.into(),
            sidebar_width: f32::from(self.sidebar_width) / self.settings.ui_scale,
            editor_height_ratio: self.editor_height_ratio,
        };
        layout.sanitize();
        layout
    }

    pub(super) fn apply_workspace_layout(
        &mut self,
        layout: Option<crate::model::WorkspaceLayout>,
        window: &Window,
    ) {
        let mut layout = layout.unwrap_or_default();
        layout.sanitize();
        let scale = self.settings.ui_scale;
        self.sidebar = layout.sidebar_open;
        self.sidebar_panel = layout.sidebar_panel.into();
        self.sidebar_width = px(layout.sidebar_width * scale);
        self.editor_height_ratio = layout.editor_height_ratio;
        let viewport_height = window.viewport_size().height;
        if viewport_height > px(0.) {
            self.pending_editor_height_ratio = None;
            self.editor_height = layout
                .editor_height_ratio
                .map(|ratio| editor_height_for_ratio(ratio, viewport_height, scale))
                .unwrap_or_else(|| px(285. * scale));
        } else {
            self.pending_editor_height_ratio = layout.editor_height_ratio;
            self.editor_height = px(285. * scale);
        }
    }

    fn record_window_bounds(&mut self, window: &Window, cx: &App) {
        if self.window_state_path.is_none() {
            return;
        }
        let wb = window.window_bounds();
        let maximized = matches!(wb, WindowBounds::Maximized(_));
        if matches!(wb, WindowBounds::Fullscreen(_)) {
            return;
        }
        let rect = wb.get_bounds();
        let display_uuid = window.display(cx).and_then(|display| display.uuid().ok());
        let bounds = storage::SavedWindowBounds {
            x: f32::from(rect.origin.x),
            y: f32::from(rect.origin.y),
            width: f32::from(rect.size.width),
            height: f32::from(rect.size.height),
            maximized,
            display_uuid,
        };
        if bounds.is_finite_and_sized() {
            self.window_bounds_dirty = Some((Instant::now(), bounds));
            let _ = self.wake.try_send(());
        }
    }

    fn flush_window_bounds(&mut self, force: bool, cx: &App) -> Option<Duration> {
        if let Some((since, bounds)) = self.window_bounds_dirty {
            let elapsed = since.elapsed();
            let debounce = Duration::from_millis(500);
            if !force && elapsed < debounce {
                return Some(debounce - elapsed);
            }
            self.window_bounds_dirty = None;
            if let Some(path) = self.window_state_path.clone() {
                *crate::sync::LockExt::lock_unpoisoned(&*self.window_bounds_pending) =
                    Some((path, bounds));
                if !force {
                    let lock = Arc::clone(&self.window_bounds_save_lock);
                    let pending = Arc::clone(&self.window_bounds_pending);
                    cx.background_executor()
                        .spawn(async move {
                            let _guard = crate::sync::LockExt::lock_unpoisoned(&*lock);
                            let next = crate::sync::LockExt::lock_unpoisoned(&*pending).take();
                            if let Some((path, bounds)) = next {
                                let _ = storage::save_window_bounds(&path, bounds);
                            }
                        })
                        .detach();
                    return None;
                }
            }
        }
        if force {
            // Serialize with any in-flight background write and flush any queued
            // bounds synchronously before process exit.
            let _guard = crate::sync::LockExt::lock_unpoisoned(&*self.window_bounds_save_lock);
            let next = crate::sync::LockExt::lock_unpoisoned(&*self.window_bounds_pending).take();
            if let Some((path, bounds)) = next {
                let _ = storage::save_window_bounds(&path, bounds);
            }
        }
        None
    }

    fn snapshot(&self, cx: &App) -> Workspace {
        Workspace {
            version: WORKSPACE_VERSION,
            settings: self.settings.clone(),
            assistant: {
                let mut assistant = self.assistant.clone();
                assistant.remove_unstarted(&self.assistant_state.unstarted_threads);
                assistant
            },
            profiles: self.profiles.clone(),
            shared_catalogs: self.shared_catalogs.clone(),
            tabs: self
                .tabs
                .iter()
                .map(|t| {
                    let mut saved = t.saved.clone();
                    let editor = t.input.read(cx);
                    let rev = editor.text_revision();
                    let mut cached = t.cached_sql.borrow_mut();
                    if cached.0 != rev {
                        cached.0 = rev;
                        cached.1 = editor.value().to_string();
                    }
                    saved.sql = cached.1.clone();
                    saved
                })
                .collect(),
            active_tab: self.active,
            active_tabs: self.active_tabs.clone(),
            sign_ins: self.sign_ins.clone(),
            search_scope: self.catalog.scope.clone(),
            layout: Some(self.current_layout()),
        }
    }
    fn finish(&mut self, cx: &App) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.mcp.shutdown();
        self.flush_window_bounds(true, cx);
        cx.global::<ExportJobs>().cancel();
        self.sign_in_ui.cancel_all();
        self.assistant_state.save_transcripts = None;
        self.save_transcripts(None);
        if let Some(store) = &self.assistant_state.store
            && !store.flush(Duration::from_secs(2))
        {
            eprintln!("Could not save all assistant transcripts before quit");
        }
        if self.demo {
            self.assistant_state.shutdown_demo(
                self.assistant
                    .conversations
                    .iter()
                    .map(|conversation| conversation.thread_id.clone())
                    .collect(),
            );
        } else {
            self.assistant_state.shutdown();
        }
        if let Some(mut settings_saver) = self.settings_saver.take() {
            let result = if self.quit_confirmed {
                settings_saver.stop()
            } else {
                settings_saver.finish(self.settings.clone())
            };
            if let Err(error) = result {
                eprintln!("Could not save settings during native termination: {error:#}");
            }
        }
        if let Some(mut saver) = self.saver.take() {
            let result = if self.quit_confirmed {
                saver.stop()
            } else {
                saver.finish(self.snapshot(cx))
            };
            if let Err(error) = result {
                eprintln!("Could not save workspace during native termination: {error:#}");
            }
        }
        for tab in &self.tabs {
            if let Some(worker) = &tab.worker {
                worker.shutdown();
            }
        }
        self.catalog.shutdown();
        let deadline = Instant::now() + Duration::from_secs(1);
        for tab in &self.tabs {
            if let Some(worker) = &tab.worker {
                worker.wait_for_shutdown(deadline.saturating_duration_since(Instant::now()));
            }
        }
        self.catalog.wait_for_shutdown(deadline);
        self.mcp.wait_for_shutdown(deadline);
        if !cx
            .global::<ExportJobs>()
            .cancel_and_wait(Duration::from_secs(2))
        {
            eprintln!("An export destination did not stop before the shutdown deadline");
        }
    }
    fn active_work_description(&self, cx: &App) -> Option<&'static str> {
        let assistant = self.assistant_working();
        let query = self.mcp.busy() || self.tabs.iter().any(|tab| tab.busy);
        if cx.global::<ExportJobs>().active_count() > 0 {
            return Some(if assistant || query {
                "Exports and other work are still running. Quit now to stop them?"
            } else {
                "An export is still running. Quit now to stop it?"
            });
        }
        match (assistant, query) {
            (true, true) => {
                Some("An assistant turn and a query are still running. Quit now to stop both?")
            }
            (true, false) => Some("The assistant is still working. Quit now to stop the turn?"),
            (false, true) => Some("A query is still running. Quit now to stop it?"),
            (false, false) => None,
        }
    }

    fn quit_question_open(&self) -> bool {
        self.quit_question.strong_count() > 0
    }

    /// Starts a question about closing or quitting. The builder of its dialog
    /// must keep the value.
    fn ask_quit_question(&mut self) -> std::rc::Rc<()> {
        let question = std::rc::Rc::new(());
        self.quit_question = std::rc::Rc::downgrade(&question);
        question
    }

    fn confirm_quit_while_working(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quit_question_open() {
            return;
        }
        let Some(description) = self.active_work_description(cx) else {
            return;
        };
        let question = self.ask_quit_question();
        let keep_working = cx.weak_entity();
        let quit_anyway = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let _open = &question;
            let keep_working = keep_working.clone();
            let quit_anyway = quit_anyway.clone();
            alert
                .title("Work is still running")
                .description(description)
                .width(px(560.))
                .footer(
                    DialogFooter::new()
                        .justify_end()
                        .child(
                            Button::new("keep-working")
                                .primary()
                                .label("Keep working")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = keep_working.update(cx, |this, cx| {
                                        this.updates.restarting = false;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new("quit-anyway")
                                .label("Quit anyway")
                                .with_variant(ButtonVariant::Danger)
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = quit_anyway.update(cx, |this, cx| {
                                        this.quit_work_confirmed = true;
                                        cx.global::<ExportJobs>().cancel();
                                        this.request_quit(window, cx);
                                    });
                                }),
                        ),
                )
        });
        cx.notify();
    }

    /// Quit that the user asks for: the Quit command, or closing a window that
    /// does not keep running.
    /// It replaces an earlier Restart to update that did not finish.
    pub(super) fn request_user_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.updates.restarting = false;
        self.request_quit(window, cx);
    }

    pub(super) fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hide_after_full_screen = false;
        if self.pending_quit.is_some() || self.quit_confirmed || self.quit_question_open() {
            return;
        }
        if self.form.as_ref().is_some_and(|form| form.saving.is_some()) {
            self.message = Some(format!("{SAVING_NOTICE}, then quit again."));
            cx.notify();
            return;
        }
        if !self.quit_work_confirmed && self.active_work_description(cx).is_some() {
            self.confirm_quit_while_working(window, cx);
            return;
        }
        if self.demo {
            self.quit_confirmed = true;
            self.exit(cx);
            return;
        }
        let snapshot = self.snapshot(cx);
        let settings = self.settings.clone();
        let workspace_result = self
            .saver
            .as_ref()
            .ok_or_else(|| {
                anyhow::anyhow!("Workspace saving is disabled. Your edits have not been saved.")
            })
            .and_then(|saver| saver.flush(snapshot.clone()));
        let settings_result = match &self.settings_saver {
            Some(saver) => saver.flush(settings.clone()).map(Some),
            None => Ok(None),
        };
        match (workspace_result, settings_result) {
            (Ok(workspace_receipt), Ok(settings_receipt)) => {
                let settings_done = settings_receipt.is_none().then_some(Ok(()));
                self.pending_quit = Some(PendingQuit {
                    workspace: snapshot,
                    workspace_receipt,
                    workspace_done: None,
                    settings,
                    settings_receipt,
                    settings_done,
                });
                self.message = Some("Saving workspace before quitting…".into());
                let _ = self.wake.try_send(());
            }
            (Err(error), _) | (_, Err(error)) => self.quit_failed(format!("{error:#}"), window, cx),
        }
        cx.notify();
    }

    fn quit_failed(&mut self, error: String, window: &mut Window, cx: &mut Context<Self>) {
        self.message = Some(error.clone());
        let question = self.ask_quit_question();
        let weak = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let _open = &question;
            let retry = weak.clone();
            let discard = weak.clone();
            let keep_editing = weak.clone();
            let dismiss = weak.clone();
            alert
                .title("Could not save workspace")
                .description(format!(
                    "{error} Your edits are still available in this window."
                ))
                .width(px(560.))
                .on_close(move |_, _, cx| {
                    let _ = dismiss.update(cx, |this, cx| {
                        this.quit_work_confirmed = false;
                        cx.notify();
                    });
                })
                .footer(
                    DialogFooter::new()
                        .justify_end()
                        .child(
                            Button::new("quit-without-saving")
                                .label("Quit without saving")
                                .with_variant(ButtonVariant::Danger)
                                .on_click(move |_, _, cx| {
                                    let _ = discard.update(cx, |this, cx| {
                                        this.quit_confirmed = true;
                                        this.exit(cx);
                                    });
                                }),
                        )
                        .child(Button::new("keep-editing").label("Keep editing").on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                // A failed save cancels the earlier quit decision.
                                // Ask again if work is still active on the next quit.
                                let _ = keep_editing.update(cx, |this, cx| {
                                    this.quit_work_confirmed = false;
                                    this.updates.restarting = false;
                                    cx.notify();
                                });
                            },
                        ))
                        .child(
                            Button::new("retry-save-and-quit")
                                .primary()
                                .label("Retry save and quit")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ =
                                        retry.update(cx, |this, cx| this.request_quit(window, cx));
                                }),
                        ),
                )
        });
        cx.notify();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.oidc.configure(&self.sign_ins, &self.profiles);
        self.external_auth.configure(&self.profiles);
        self.dirty = Some(Instant::now());
        let _ = self.wake.try_send(());
        self.sync_search_scope(cx);
        // The UI scale and the Logs and chart font settings change here.
        self.sync_activity_typography(cx);
        self.sync_output_typography();
        self.sync_chart_typography(cx);
        cx.notify();
    }
    /// Notes an edit of the SQL of a tab, which the workspace saves after a
    /// pause. The editor draws the edit itself. The workspace draws again
    /// only when its save status changes.
    fn sql_changed(&mut self, cx: &mut Context<Self>) {
        let was_saved = self.dirty.is_none();
        self.dirty = Some(Instant::now());
        let _ = self.wake.try_send(());
        if was_saved {
            cx.notify();
        }
    }
    fn record_log(tab: &mut Tab, event: LogEvent) {
        match tab.output.record(event) {
            LogChange::Appended => {
                let last = tab.output.entries().len() - 1;
                tab.output_list.splice(last..last, 1);
            }
            // A new entry can also remove old groups, from any place in the log.
            LogChange::Rewritten { before } => {
                let after: Vec<u64> = tab.output.entries().map(LogEntry::id).collect();
                output::splice_rows(&tab.output_list, &before, &after);
            }
        }
    }
    fn record_local_log(tab: &mut Tab, severity: Severity, kind: LogKind, text: impl Into<String>) {
        Self::record_log(
            tab,
            LogEvent::new(tab.current_execution, severity, kind, text),
        );
    }
    fn record_failure(tab: &mut Tab, active: bool) {
        tab.output_list.scroll_to_end();
        tab.panel.failure(active);
    }
    fn allocate_execution_id(tab: &mut Tab) -> ExecutionId {
        let execution_id = ExecutionId(tab.next_execution_id);
        tab.next_execution_id = tab.next_execution_id.saturating_add(1);
        execution_id
    }
    fn clear_output(&mut self, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.active];
        tab.output.clear();
        tab.output_list.reset(0);
        tab.expanded_output.clear();
        cx.notify();
    }
    fn copy_output(&self, cx: &mut App) {
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.tabs[self.active].output.copy_all(),
        ));
    }
    fn copy_output_error(&self, cx: &mut App) {
        if let Some(error) = self.tabs[self.active].output.copy_error() {
            cx.write_to_clipboard(ClipboardItem::new_string(error));
        }
    }
    /// Applies what the workers, the assistant, the workspace saver, and a
    /// connection form save sent since the last tick. Returns the delay until
    /// the next timed step (autosave, window bounds, quit, connection form
    /// save, or catalog tool call), or `None` when idle.
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Duration> {
        let mcp_delay = self.tick_mcp(window, cx);
        let mut changed = self.drain_workers(cx);
        let catalog_changed = self.drain_catalogs(cx);
        if catalog_changed {
            changed = true;
            if self.completion.is_some() {
                self.update_completion(sql_completion::Trigger::Metadata, cx);
            }
            if self.pending_definition.is_some() {
                self.follow_pending_definition(window, cx);
            }
        }
        self.sync_dbt();
        let dbt_changed = self.drain_dbt(cx);
        changed |= dbt_changed;
        if catalog_changed || dbt_changed {
            self.forget_dbt_marks();
        }
        if (catalog_changed || dbt_changed) && self.palette.is_some() {
            self.refresh_open_palette(cx);
        }
        self.activity
            .update(cx, |activity, cx| activity.sync_labels(window, cx));
        changed |= self.tick_sign_ins(window, cx);
        changed |= self.tick_assistant(window, cx);
        // Catalog tool calls, also the calls that the assistant just made,
        // wait for the catalogs and for their deadline.
        let catalog_calls = self.resume_catalog_calls(cx);
        changed |= self.autosave(cx);
        changed |= self.finish_profile_save(window, cx);
        changed |= self.finish_quit(window, cx);
        let window_bounds_delay = self.flush_window_bounds(false, cx);
        self.sync_catalog_warmth();
        if changed {
            cx.notify();
        }
        let mut next: Option<Duration> = None;
        let mut schedule = |delay: Duration| {
            let clamped = delay.max(Duration::from_millis(1));
            next = Some(next.map_or(clamped, |existing| existing.min(clamped)));
        };
        if let Some(since) = self.dirty {
            schedule(Duration::from_millis(400).saturating_sub(since.elapsed()));
        }
        if let Some(delay) = mcp_delay {
            schedule(delay);
        }
        if let Some(delay) = window_bounds_delay {
            schedule(delay);
        }
        if catalog_calls
            || self.pending_quit.is_some()
            || self.form.as_ref().is_some_and(|f| f.saving.is_some())
        {
            schedule(Duration::from_millis(50));
        }
        next
    }
    /// Applies the Logs entries and the events that the tab workers sent.
    /// Each entry also goes to the Activity of the connection of the tab.
    fn drain_workers(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        let mut activity = Vec::new();
        let workspace_visible = !self.activity.read(cx).is_open()
            && !self.assistant_maximized()
            && !self.settings.results_minimized;
        let mut waits = Vec::new();
        let active_result_before = self.tabs.get(self.active).map(|tab| tab.shown_result().id);
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            let events: Vec<_> = tab
                .worker
                .as_ref()
                .map(|w| w.events.try_iter().collect())
                .unwrap_or_default();
            // A query that needs a new sign-in never reached the server. Its
            // first such error opens the browser, and the query waits.
            let wait = events
                .iter()
                .any(|event| {
                    matches!(
                        event,
                        Event::Error {
                            sign_in_required: true,
                            ..
                        }
                    )
                })
                .then(|| sign_in_view::automatic_sign_in(tab, &events, &self.profiles))
                .flatten();
            let logs: Vec<_> = tab
                .worker
                .as_ref()
                .map(|worker| worker.logs.try_iter().collect())
                .unwrap_or_default();
            changed |= !logs.is_empty();
            let connection = tab.worker_profile.or(tab.saved.profile);
            for event in logs {
                if let Some(connection) = connection
                    && let Some(entry) =
                        crate::activity::from_tab(&event, tab.saved.id, &tab.saved.title)
                {
                    activity.push((connection, entry));
                }
                let Some(event) = crate::activity::tab_event(event) else {
                    continue;
                };
                // The sign-in error explains why the browser opens; the
                // query has not failed yet.
                let error = event.severity == Severity::Error && wait.is_none();
                Self::record_log(tab, event);
                if error {
                    Self::record_failure(tab, workspace_visible && index == self.active);
                }
            }
            changed |= !events.is_empty();
            // A query that waits for a sign-in keeps its tab busy and its
            // status while the session of the tab sends keep-alives or
            // closes.
            let waiting = tab
                .sign_in_wait
                .is_some()
                .then(|| (tab.status.clone(), tab.status_detail.clone()));
            for event in events {
                if wait.is_some() && matches!(event, Event::Error { .. }) {
                    continue;
                }
                Self::apply_worker_event(
                    tab,
                    event,
                    workspace_visible && index == self.active,
                    &self.profiles,
                    u64::from(self.settings.export_replay_limit_mib) * 1024 * 1024,
                    cx,
                );
                if let Some((status, detail)) = &waiting {
                    tab.busy = true;
                    tab.status = status.clone();
                    tab.status_detail = detail.clone();
                }
            }
            if let Some(wait) = wait {
                waits.push((index, wait));
            }
        }
        for (connection, entry) in activity {
            self.record_activity(connection, entry, cx);
        }
        for (index, (sign_in, sql)) in waits {
            self.tabs[index].busy = false;
            self.wait_for_sign_in(index, sign_in, sql, cx);
        }
        if self.tabs.get(self.active).map(|tab| tab.shown_result().id) != active_result_before {
            self.sync_cell_inspector(cx);
        }
        changed
    }
    /// Applies one worker event to its tab. `active` is true for the shown tab.
    fn apply_worker_event(
        tab: &mut Tab,
        event: Event,
        active: bool,
        profiles: &[Profile],
        replay_limit: u64,
        cx: &mut Context<Self>,
    ) {
        let live = tab.live_result().map(|result| result.table.clone());
        // A fetch that stops early after rows arrived leaves a partial result.
        let fetching = tab.fetching_result && tab.sign_in_wait.is_none();
        let has_rows = |cx: &App| {
            live.as_ref()
                .is_some_and(|table| !table.read(cx).delegate().rows.is_empty())
        };
        if tab.started.is_some()
            && !tab.result_finished
            && let Some(table) = &live
        {
            table.update(cx, |table, cx| {
                if table
                    .delegate_mut()
                    .query_event(&event, tab.cancelling, tab.batch_total)
                {
                    cx.notify();
                }
            });
        }
        match event {
            Event::Cursor { execution, state } => {
                if tab.current_execution == Some(execution) {
                    tab.cursor = state;
                    if state == crate::worker::Cursor::Draining {
                        tab.busy = true;
                        tab.more = false;
                        tab.pending_page = None;
                        tab.set_status("Downloading export…");
                    }
                }
            }
            Event::DownloadProgress {
                execution,
                rows,
                bytes,
                elapsed,
                percentage,
            } => {
                if tab.current_execution == Some(execution) {
                    let mib = bytes as f64 / (1024. * 1024.);
                    let seconds = elapsed.as_secs_f64();
                    let query =
                        percentage.map_or(String::new(), |value| format!(", query {value:.0}%"));
                    tab.set_status_detail(
                        if bytes == 0 {
                            "Executing export…"
                        } else {
                            "Downloading export…"
                        },
                        format!(
                            "{rows} rows, {mib:.1} MiB, {:.0} rows/s, {seconds:.0}s{query}",
                            rows as f64 / seconds.max(0.001)
                        ),
                    );
                }
            }
            Event::Downloaded { execution, spool } => {
                if tab.current_execution == Some(execution) {
                    tab.busy = false;
                    tab.cancelling = false;
                    tab.more = false;
                    tab.download = None;
                    tab.cursor = crate::worker::Cursor::Downloaded;
                    tab.stop_timing();
                    tab.panel.success(active);
                    tab.set_status_detail("Preview", "Export download complete");
                    tab.replay =
                        (replay_limit > 0 && spool.bytes() <= replay_limit).then_some(spool);
                }
            }
            Event::DownloadFailed {
                execution,
                message,
                consumed,
                disconnected,
            } => {
                if tab.current_execution == Some(execution) {
                    tab.busy = false;
                    tab.cancelling = false;
                    tab.download = None;
                    if consumed {
                        tab.cursor = crate::worker::Cursor::Consumed;
                        if !tab.preview_complete {
                            tab.mark_partial();
                        }
                        tab.close_cursor();
                    }
                    if disconnected {
                        tab.connected = false;
                    }
                    tab.stop_timing();
                    Self::record_failure(tab, active);
                    tab.set_status_detail("Export download stopped", message);
                }
            }
            Event::Connecting => {
                tab.connected = false;
                tab.busy = true;
                tab.set_status("Connecting…");
            }
            Event::Authenticating(waiting) => {
                if waiting {
                    tab.set_status("Waiting for browser sign-in…");
                } else if !tab.cancelling {
                    tab.set_status(if tab.connected {
                        "Executing…"
                    } else {
                        "Connecting…"
                    });
                }
            }
            Event::Connected => tab.connected = true,
            Event::Running => {
                tab.busy = true;
                tab.set_status("Executing…");
            }
            Event::StatementStarted { index, total } => {
                tab.busy = true;
                tab.statement_progress = Some((index, total));
                if index > 1 {
                    tab.batch_completed_any = true;
                }
                tab.set_status(format!("Executing {index}/{total}…"));
            }
            Event::ResultStarted { sql } => {
                tab.close_cursor();
                tab.preview_complete = false;
                tab.cursor = crate::worker::Cursor::Unavailable;
                tab.replay = None;
                tab.download = None;
                tab.result_finished = false;
                if let Some(id) = tab.live
                    && let Some(result) = tab.result_mut(id)
                {
                    result.sql = Some(sql);
                    result.elapsed = None;
                    result.unfetched = false;
                    result.complete = false;
                    result.table.update(cx, |t, cx| {
                        t.delegate_mut().clear();
                        t.delegate_mut().empty_message = Some("Waiting for query results…".into());
                        t.clear_selection(cx);
                        t.horizontal_scroll_handle.set_offset(point(px(0.), px(0.)));
                        t.scroll_to_row(0, cx);
                        results::refresh(t, cx);
                    });
                }
            }
            Event::ResultFinished { duration, partial } => {
                tab.fetching_result = false;
                tab.result_finished = true;
                if let Some(id) = tab.live
                    && let Some(result) = tab.result_mut(id)
                {
                    result.elapsed = Some(duration);
                }
                if partial {
                    tab.mark_partial();
                    tab.preview_complete = false;
                } else {
                    tab.preview_complete = true;
                }
            }
            Event::KeepAliveStarted => {
                tab.busy = true;
                tab.set_status("Sending keep-alive…");
            }
            Event::KeepAliveFinished => {
                tab.busy = false;
                tab.cancelling = false;
                if profiles
                    .iter()
                    .find(|profile| Some(profile.id) == tab.worker_profile)
                    .is_some_and(|profile| profile.lifecycle.keep_alive_seconds > 0)
                {
                    tab.set_status_detail("Connected", "Keep-alive enabled");
                } else {
                    tab.set_status("Connected");
                }
            }
            Event::Session {
                execution,
                generation,
            } => {
                if tab.current_execution == Some(execution) {
                    tab.result_session = Some(generation);
                }
            }
            Event::PreviewRows { execution, rows } => {
                if tab.current_execution == Some(execution)
                    && let Some(table) = &live
                {
                    table.update(cx, |table, cx| {
                        table.delegate_mut().rows.append_shared(&rows);
                        results::rows_changed(table, cx);
                    });
                }
            }
            Event::PreviewComplete {
                execution,
                complete,
            } => {
                if tab.current_execution == Some(execution) {
                    tab.preview_complete = complete;
                }
            }
            Event::Columns(columns) => {
                tab.fetching_result = true;
                if let Some(table) = &live {
                    table.update(cx, |t, cx| {
                        t.delegate_mut().schema(columns, cx);
                        results::refresh(t, cx);
                    });
                }
                if let Some((index, total)) = tab.statement_progress {
                    tab.set_status(format!("Fetching preview {index}/{total}…"));
                } else {
                    tab.set_status("Fetching preview…");
                }
            }
            // The result table records the count in `query_event` above.
            Event::RowCount(_) => {}
            Event::Rows(rows) => {
                if let Some(table) = &live {
                    table.update(cx, |t, cx| {
                        t.delegate_mut().rows.extend(rows);
                        results::rows_changed(t, cx);
                    });
                    if let Some(page) = tab.pending_page.take() {
                        results::select_page(table, page, cx);
                    }
                }
            }
            Event::ExportContext(context) => {
                if let Some(table) = &live {
                    table.update(cx, |table, _| {
                        table.delegate_mut().rows.set_context(context)
                    });
                }
            }
            Event::Ready { more, limited } => {
                let was_cancelling = tab.cancelling;
                let result_unfetched = tab.live_result().is_some_and(|result| result.unfetched);
                tab.more = more && live.is_some();
                tab.preview_complete = !more && !limited && !was_cancelling && !result_unfetched;
                tab.pending_page = None;
                tab.busy = false;
                tab.cancelling = false;
                tab.fetching_result = false;
                tab.statement_progress = None;
                if tab.result_finished {
                    tab.started = None;
                } else {
                    tab.stop_timing();
                }
                if limited || was_cancelling && has_rows(cx) {
                    tab.mark_partial();
                }
                if limited {
                    tab.set_status_detail("Preview", "Limit reached");
                } else if more {
                    tab.set_status_detail("Preview", "More rows available");
                } else {
                    tab.set_status("Complete");
                }
                if !was_cancelling {
                    // The finished result shows, even if another result tab
                    // was selected while it ran.
                    if let Some(id) = tab.live {
                        tab.active_result = id;
                    }
                    tab.panel.success(active);
                }
            }
            Event::Cancelled => {
                tab.cursor = crate::worker::Cursor::Consumed;
                tab.busy = false;
                tab.cancelling = false;
                tab.fetching_result = false;
                tab.statement_progress = None;
                if fetching && has_rows(cx) {
                    tab.mark_partial();
                }
                tab.close_cursor();
                if tab.result_finished {
                    tab.started = None;
                } else {
                    tab.stop_timing();
                }
                tab.set_status_detail("Cancelled", "Partial preview retained");
            }
            Event::Error {
                message: _,
                disconnected,
                sign_in_required,
                statement_error: _,
            } => {
                tab.busy = false;
                tab.cancelling = false;
                tab.fetching_result = false;
                tab.statement_progress = None;
                if fetching && has_rows(cx) {
                    tab.mark_partial();
                }
                tab.close_cursor();
                // A session that never opened failed to connect; it was not lost.
                let was_connected = tab.connected;
                if disconnected {
                    tab.connected = false;
                }
                if tab.result_finished {
                    tab.started = None;
                } else {
                    tab.stop_timing();
                }
                if sign_in_required {
                    tab.set_status_detail("Error", "Sign-in required");
                } else if disconnected && !was_connected {
                    tab.set_status_detail("Error", "Connection failed");
                } else if disconnected {
                    tab.set_status_detail("Error", "Connection lost");
                } else {
                    tab.set_status_detail("Error", "Query failed");
                }
                Self::record_failure(tab, active);
            }
            Event::CancelError(message) => {
                Self::record_local_log(tab, Severity::Error, LogKind::Error, message);
                Self::record_failure(tab, active);
                tab.cancelling = false;
            }
            Event::Disconnected | Event::IdleDisconnected => {
                tab.cursor = crate::worker::Cursor::Unavailable;
                tab.connected = false;
                tab.close_cursor();
                tab.busy = false;
                tab.cancelling = false;
                tab.fetching_result = false;
                tab.statement_progress = None;
                if matches!(event, Event::IdleDisconnected) {
                    tab.set_status_detail("Disconnected", "Idle timeout");
                } else {
                    tab.set_status("Disconnected");
                }
            }
        }
    }
    /// Saves the workspace 400 ms after the last change, and shows the errors
    /// of earlier saves.
    fn autosave(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        if self
            .dirty
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(400))
        {
            if self.pending_quit.is_none() {
                if let Some(settings_saver) = &self.settings_saver
                    && self.last_saved_settings.as_ref() != Some(&self.settings)
                {
                    if let Err(error) = settings_saver.save(self.settings.clone()) {
                        self.last_saved_settings = None;
                        self.message = Some(format!("{error:#}"));
                    } else {
                        self.last_saved_settings = Some(self.settings.clone());
                    }
                }
                if let Some(saver) = &self.saver
                    && let Err(error) = saver.save(self.snapshot(cx))
                {
                    self.message = Some(format!("{error:#}"));
                }
            }
            self.dirty = None;
            changed = true;
        }
        if let Some(saver) = &self.saver {
            for error in saver.errors.try_iter() {
                self.message = Some(error);
                changed = true;
            }
        }
        if let Some(settings_saver) = &self.settings_saver {
            for error in settings_saver.errors.try_iter() {
                self.last_saved_settings = None;
                self.message = Some(error);
                changed = true;
            }
        }
        changed
    }
    /// Applies the result of a connection form save.
    fn finish_profile_save(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let result = self
            .form
            .as_ref()
            .and_then(|f| f.saving.as_ref())
            .and_then(|r| r.try_recv().ok());
        let Some(result) = result else {
            return false;
        };
        if self
            .message
            .as_deref()
            .is_some_and(|message| message.starts_with(SAVING_NOTICE))
        {
            self.message = None;
        }
        match result {
            Ok(saved) => {
                let ProfileSave {
                    profile,
                    shared,
                    password_changed,
                    sign_in,
                } = saved;
                if let Some(mut sign_in) = sign_in
                    && !self.sign_ins.iter().any(|other| other.id == sign_in.id)
                {
                    sign_in.name = crate::model::unique_sign_in_name(&sign_in.name, |name| {
                        self.sign_ins.iter().any(|other| other.name == name)
                    });
                    self.sign_ins.push(sign_in);
                }
                let id = profile.id;
                let is_new = self.form.as_ref().is_some_and(|form| form.is_new);
                let had_profiles = !self.profiles.is_empty();
                let previous = self.profiles.iter().find(|p| p.id == id).cloned();
                let action = profile_save_action(previous.as_ref(), &profile, password_changed);
                let had_mcp_access = self.mcp.allows(id);
                self.revoke_mcp(id, cx);
                if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == id) {
                    *existing = profile.clone();
                } else {
                    self.profiles.push(profile.clone());
                }
                if let Some(shared) = shared {
                    match self
                        .shared_catalogs
                        .iter_mut()
                        .find(|catalog| catalog.id == shared.id)
                    {
                        Some(existing) => *existing = shared,
                        None => self.shared_catalogs.push(shared),
                    }
                }
                crate::model::prune_shared_catalogs(&mut self.profiles, &mut self.shared_catalogs);
                if is_new {
                    // The error of a failed quit keeps the keyboard.
                    let focus_editor = !self.quit_question_open();
                    if had_profiles {
                        let tab = self.make_tab(SavedTab::new(1, Some(id)), window, cx);
                        self.tabs.push(tab);
                        self.show_tab(self.tabs.len() - 1, focus_editor, window, cx);
                    } else {
                        for tab in &mut self.tabs {
                            tab.saved.profile = Some(id);
                        }
                        if let Some(index) = self
                            .tabs
                            .iter()
                            .position(|tab| tab.saved.profile == Some(id))
                        {
                            self.show_tab(index, focus_editor, window, cx);
                        }
                    }
                }
                if action == ProfileSaveAction::Reconnect {
                    for tab in &mut self.tabs {
                        if tab.worker_profile != Some(id) {
                            continue;
                        }
                        if let Some(worker) = tab.worker.take() {
                            worker.shutdown();
                        }
                        tab.worker_profile = None;
                        tab.connected = false;
                        tab.busy = false;
                        tab.cancelling = false;
                        tab.close_cursor();
                        tab.set_status("Not connected");
                    }
                } else if action == ProfileSaveAction::Update {
                    for tab in &mut self.tabs {
                        if tab.worker_profile == Some(id) {
                            if let Some(worker) = &tab.worker {
                                let _ = worker.update_profile(profile.clone());
                            }
                            if profile.lifecycle.keep_alive_seconds == 0
                                && tab.status == "Connected"
                                && tab.status_detail.as_deref() == Some("Keep-alive enabled")
                            {
                                tab.set_status("Connected");
                            }
                        }
                    }
                }
                self.oidc.configure(&self.sign_ins, &self.profiles);
                for tab in &self.tabs {
                    let results = tab
                        .results
                        .iter()
                        .filter(|result| {
                            result
                                .profile
                                .as_ref()
                                .map(|profile| profile.id)
                                .or(tab.saved.profile)
                                == Some(id)
                        })
                        .map(|result| &result.table);
                    let spare = tab
                        .spare_table
                        .iter()
                        .filter(|_| tab.saved.profile == Some(id))
                        .map(|(table, _)| table);
                    for table in results.chain(spare) {
                        table.update(cx, |table, _| {
                            table.delegate_mut().set_export_profile(&profile)
                        });
                    }
                }
                self.external_auth.configure(&self.profiles);
                self.sync_catalogs(previous.as_ref(), cx);
                if !is_new && self.tabs[self.active].saved.profile.is_none() {
                    self.tabs[self.active].saved.profile = Some(id);
                }
                for tab in &self.tabs {
                    if tab.saved.profile == Some(id) {
                        tab.input.update(cx, |_, cx| cx.notify());
                    }
                }
                if let Some(dialog) = self.form.take().and_then(|form| form.dialog) {
                    close_own_dialog(&dialog, window, cx);
                }
                if had_mcp_access {
                    window.push_notification(
                        toast::notice(
                            toast::NotificationType::Info,
                            "mcp-access-removed",
                            format!("MCP access turned off for {}", profile.name),
                            Some("Restore access in Settings.".into()),
                        ),
                        cx,
                    );
                }
                self.dirty = Some(Instant::now());
            }
            Err(error) => {
                let form = self.form.as_mut().unwrap();
                if form.dialog.is_some() {
                    form.error = Some(error);
                    form.saving = None;
                } else {
                    // The user dismissed the form during the save.
                    self.form = None;
                    self.message = Some(error);
                }
            }
        }
        true
    }
    /// Quits after the final save, or reports a failed save.
    fn finish_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(pending) = &mut self.pending_quit else {
            return false;
        };
        if pending.workspace_done.is_none() {
            match pending.workspace_receipt.try_recv() {
                Ok(result) => pending.workspace_done = Some(result),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    pending.workspace_done = Some(Err(
                        "Workspace saver stopped before confirming the save".into(),
                    ));
                }
            }
        }
        if pending.settings_done.is_none()
            && let Some(receipt) = &pending.settings_receipt
        {
            match receipt.try_recv() {
                Ok(result) => pending.settings_done = Some(result),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    pending.settings_done = Some(Err(
                        "Settings saver stopped before confirming the save".into(),
                    ));
                }
            }
        }
        if pending.workspace_done.is_none() || pending.settings_done.is_none() {
            return false;
        }
        let pending = self.pending_quit.take().unwrap();
        let workspace_done = pending.workspace_done.unwrap();
        let settings_done = pending.settings_done.unwrap();
        match &settings_done {
            Ok(()) if pending.settings_receipt.is_some() => {
                self.last_saved_settings = Some(pending.settings.clone());
            }
            Err(_) => {
                self.last_saved_settings = None;
            }
            Ok(()) => {}
        }
        let result = workspace_done.and(settings_done);
        match result {
            Ok(())
                if pending.workspace == self.snapshot(cx)
                    && pending.settings == self.settings
                    && !self.form.as_ref().is_some_and(|f| f.saving.is_some()) =>
            {
                self.quit_confirmed = true;
                self.exit(cx);
            }
            Ok(()) => self.request_quit(window, cx),
            Err(error) => self.quit_failed(error, window, cx),
        }
        true
    }
    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tab(index, true, window, cx);
    }
    /// Shows the tab at `index`. With `focus_editor`, its editor takes the focus.
    fn show_tab(
        &mut self,
        index: usize,
        focus_editor: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.tabs.len() {
            return;
        }
        self.active = index;
        if let Some(profile) = self.tabs[index].saved.profile {
            self.active_tabs.insert(profile, self.tabs[index].saved.id);
        }
        // A new or selected tab can be outside the visible part of a full tab
        // strip. The scroll applies at the next layout, after the tab renders.
        if let Some(position) = self
            .visible_tab_indices()
            .iter()
            .position(|visible| *visible == index)
        {
            self.tab_scroll.scroll_to_item(position);
        }
        if !self.activity.read(cx).is_open() && !self.assistant_maximized() {
            if !self.settings.results_minimized {
                self.tabs[index].panel.content_visible();
            }
            if focus_editor {
                self.tabs[index]
                    .input
                    .update(cx, |s, cx| s.focus(window, cx));
            }
        } else if self.activity.read(cx).is_open() {
            let focus = self.tabs[index].input.read(cx).focus_handle(cx);
            self.activity
                .update(cx, |view, _| view.return_focus_to(focus));
        }
        self.show_tab_conversation(window, cx);
        self.sync_cell_inspector(cx);
        self.changed(cx);
    }
    fn active_profile(&self) -> Option<Uuid> {
        self.tabs.get(self.active).and_then(|tab| tab.saved.profile)
    }
    fn visible_tab_indices(&self) -> Vec<usize> {
        let profile = self.active_profile();
        self.tabs
            .iter()
            .enumerate()
            .filter_map(|(index, tab)| (tab.saved.profile == profile).then_some(index))
            .collect()
    }
    fn active_tab_for_profile(&self, profile: Uuid) -> Option<usize> {
        self.active_tabs
            .get(&profile)
            .and_then(|id| self.tabs.iter().position(|tab| tab.saved.id == *id))
            .filter(|index| self.tabs[*index].saved.profile == Some(profile))
            .or_else(|| {
                self.tabs
                    .iter()
                    .position(|tab| tab.saved.profile == Some(profile))
            })
    }
    /// A modal owns the window, so tab and profile commands wait for it.
    /// Whether a dialog of the main window is open. The Settings window is a
    /// window of its own and leaves the main window usable.
    fn dialog_open(&self) -> bool {
        self.form.is_some()
            || self.about_open
            || self.tab_form.is_some()
            || self.result_form.is_some()
            || self.assistant_state.rename_form.is_some()
            || self.sign_in_ui.editor.is_some()
            || self.workspace_manager_open
            || self.workspace_name_form.is_some()
            || self.export_workspace_form.is_some()
            || self.workspace_switch_warning_open
            || self.palette.is_some()
    }
    fn select_tab(&mut self, action: &SelectTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open() {
            return;
        }
        // The maximized assistant hides the tab strip but shows the
        // conversation list, so the number selects a conversation.
        if self.assistant_covers_workspace(cx) {
            let thread = self
                .assistant_pane
                .read(cx)
                .listed_conversations(self, cx)
                .get(action.0)
                .map(|(conversation, _)| conversation.thread_id.clone());
            if let Some(thread) = thread {
                self.select_assistant_thread(&thread, window, cx);
                self.assistant_pane.read(cx).reveal_thread_in_list(thread);
            }
            return;
        }
        if let Some(index) = self.visible_tab_indices().get(action.0).copied() {
            self.activate(index, window, cx);
        }
    }
    fn new_tab(&mut self, _: &NewTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open() {
            return;
        }
        // The maximized assistant shows a conversation, not the tab strip.
        if self.assistant_covers_workspace(cx) {
            self.create_assistant_conversation(window, cx);
            return;
        }
        let profile = self.active_profile();
        if profile.is_none() {
            return;
        }
        let index = self.add_tab(profile, window, cx);
        self.activate(index, window, cx);
    }
    /// Adds a blank tab with the next free number of the connection.
    fn add_tab(
        &mut self,
        profile: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        self.add_tab_with_sql(profile, String::new(), window, cx)
    }

    /// Adds a new tab on `profile` populated with `sql`.
    fn add_tab_with_sql(
        &mut self,
        profile: Option<Uuid>,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let number = self
            .tabs
            .iter()
            .filter(|tab| tab.saved.profile == profile)
            .filter_map(|t| {
                t.saved
                    .title
                    .strip_prefix("Query ")
                    .and_then(|n| n.parse::<usize>().ok())
            })
            .max()
            .unwrap_or(0)
            + 1;
        let mut saved = SavedTab::new(number, profile);
        saved.sql = sql;
        let tab = self.make_tab(saved, window, cx);
        self.tabs.push(tab);
        self.tabs.len() - 1
    }
    /// Adds a tab on `profile` with a cleaned, unique form of `title`.
    fn add_titled_tab(
        &mut self,
        profile: Uuid,
        title: &str,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let title: String = title
            .chars()
            .filter(|ch| !ch.is_control())
            .take(MAX_TAB_TITLE)
            .collect();
        let title = if title.trim().is_empty() {
            "Query"
        } else {
            title.trim()
        };
        let mut saved = SavedTab::new(1, Some(profile));
        saved.title = unique_tab_title(title, |candidate| {
            self.tabs
                .iter()
                .any(|tab| tab.saved.profile == Some(profile) && tab.saved.title == candidate)
        });
        saved.sql = sql;
        let tab = self.make_tab(saved, window, cx);
        self.tabs.push(tab);
        self.tabs.len() - 1
    }
    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open()
            || index >= self.tabs.len()
            || self.tabs[index].busy
            || self.assistant_tab_busy(self.tabs[index].saved.id)
        {
            return;
        }
        if index == self.active {
            window.release_pointer();
        }
        // The menu names a tab that is about to disappear.
        self.menu = None;
        if let Some(w) = &self.tabs[index].worker {
            w.shutdown();
        }
        let profile = self.tabs[index].saved.profile;
        let tab_id = self.tabs[index].saved.id;
        self.tabs.remove(index);
        self.sync_catalog_warmth();
        self.assistant_tab_removed(tab_id, profile);
        self.activity
            .update(cx, |activity, cx| activity.tab_closed(tab_id, cx));
        if let Some(profile) = profile
            && !self
                .tabs
                .iter()
                .any(|tab| tab.saved.profile == Some(profile))
        {
            let t = self.make_tab(SavedTab::new(1, Some(profile)), window, cx);
            self.tabs.push(t);
        }
        if self.tabs.is_empty() {
            let t = self.make_tab(
                SavedTab::new(1, self.profiles.first().map(|p| p.id)),
                window,
                cx,
            );
            self.tabs.push(t);
        }
        let old_active = self.active;
        let active = if index < old_active {
            old_active - 1
        } else if index > old_active {
            old_active
        } else {
            self.tabs
                .iter()
                .enumerate()
                .find(|(candidate, tab)| *candidate >= index && tab.saved.profile == profile)
                .map(|(candidate, _)| candidate)
                .or_else(|| {
                    self.tabs
                        .iter()
                        .enumerate()
                        .rev()
                        .find(|(candidate, tab)| *candidate < index && tab.saved.profile == profile)
                        .map(|(candidate, _)| candidate)
                })
                .or_else(|| self.tabs.len().checked_sub(1))
                .unwrap_or(0)
        };
        self.activate(active, window, cx);
    }
    fn switch_profile(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if !self.profiles.iter().any(|profile| profile.id == id) {
            return;
        }
        if let Some(index) = self.active_tab_for_profile(id) {
            // A connection selection changes the visible tab group. It does
            // not change the owning connection of either tab, so it is not a
            // query Logs event. The tree keeps the focus.
            self.show_tab(index, false, window, cx);
            if let Some(profile) = self
                .profiles
                .iter()
                .find(|profile| profile.id == id)
                .cloned()
            {
                self.authenticate_connection(profile, cx);
            }
        }
        self.select_catalog_connection(id, window, cx);
    }
    fn run(&mut self, _: &RunQuery, window: &mut Window, cx: &mut Context<Self>) {
        // Do not run SQL from an editor that the maximized assistant hides.
        if self.assistant_covers_workspace(cx) {
            return;
        }
        if self.form.is_none() && self.notify_unavailable("run_query", window, cx) {
            return;
        }
        self.run_selected_query(window, cx);
    }
    fn run_selected_query(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.form.is_some() {
            return false;
        }
        self.run_tab_query(self.active, window, cx)
    }
    /// Runs the selected SQL of a tab, or the statement at its cursor when nothing is
    /// selected.
    fn run_tab_query(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.tabs.get(index).is_none_or(|tab| tab.busy) {
            return false;
        }
        self.restore_results(cx);
        let query = self.selected_tab_sql(index, window, cx);
        let active = index == self.active
            && !self.activity.read(cx).is_open()
            && !self.assistant_maximized();
        let tab = &mut self.tabs[index];
        let query = match query {
            Ok(query) => query,
            // The demo always shows its results.
            Err(_) if self.demo => tab.input.read(cx).value().to_string(),
            Err(message) => {
                Self::record_log(
                    tab,
                    LogEvent::new(None, Severity::Error, LogKind::Error, message),
                );
                Self::record_failure(tab, active);
                tab.set_status_detail("Rejected", message);
                cx.notify();
                return false;
            }
        };
        self.run_tab_sql(index, query, false, cx)
    }

    fn selected_tab_sql(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<String, &'static str> {
        let database_type = self.tab_database_type(self.tabs[index].saved.profile);
        self.tabs[index].input.update(cx, |s, cx| {
            let selected = s
                .selected_text_range(false, window, cx)
                .filter(|s| !s.range.is_empty());
            selected
                .and_then(|r| s.text_for_range(r.range, &mut None, window, cx))
                .map(Ok)
                .unwrap_or_else(|| {
                    let text = s.value();
                    sql::statement_range_at_for(&text, s.selected_range().start, database_type)
                        .map(|range| text[range].to_string())
                        .or_else(|| {
                            sql::statement_ranges_for(&text, database_type)
                                .is_empty()
                                .then(String::new)
                        })
                        .ok_or("Move the cursor into a SQL statement or select SQL to run.")
                })
        })
    }
    fn tab_database_type(&self, profile: Option<Uuid>) -> crate::model::DatabaseType {
        self.profiles
            .iter()
            .find(|candidate| Some(candidate.id) == profile)
            .map(|profile| profile.database_type)
            .unwrap_or_default()
    }

    /// Runs `query` in the tab `index`. A connection whose sign-in needs the
    /// browser waits for it first, unless the query runs `after_sign_in`.
    fn run_tab_sql(
        &mut self,
        index: usize,
        query: String,
        after_sign_in: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tabs.get(index).is_none_or(|tab| tab.busy) {
            return false;
        }
        self.restore_results(cx);
        if self.demo {
            self.seed_demo(index, query, cx);
            cx.notify();
            return true;
        }
        let active = index == self.active
            && !self.activity.read(cx).is_open()
            && !self.assistant_maximized();
        let database_type = self.tab_database_type(self.tabs[index].saved.profile);
        let tab = &mut self.tabs[index];
        let statements = match sql::statements_for(&query, database_type) {
            Ok(statements) => statements,
            Err(e) => {
                let message = e.to_string();
                Self::record_log(
                    tab,
                    LogEvent::new(None, Severity::Error, LogKind::Error, message.clone()),
                );
                Self::record_failure(tab, active);
                tab.set_status_detail("Rejected", message);
                cx.notify();
                return false;
            }
        };
        let Some(profile) = self
            .profiles
            .iter()
            .find(|p| Some(p.id) == tab.saved.profile)
            .cloned()
        else {
            let message = "Choose a connection before running SQL.";
            Self::record_log(
                tab,
                LogEvent::new(None, Severity::Error, LogKind::Error, message),
            );
            Self::record_failure(tab, active);
            tab.set_status_detail("Rejected", message);
            cx.notify();
            return false;
        };
        if let Err(error) = profile
            .validate()
            .and_then(|()| profile.check_read_only(&query))
        {
            let message = error.to_string();
            Self::record_log(
                tab,
                LogEvent::new(None, Severity::Error, LogKind::Error, message.clone()),
            );
            Self::record_failure(tab, active);
            tab.set_status_detail("Rejected", message);
            cx.notify();
            return false;
        }
        // An open session of the connection continues without a new token,
        // but not while a browser sign-in or a sign-out can change the
        // account of the sign-in.
        let live = tab.connected && tab.worker_profile == Some(profile.id) && !tab.release_pending;
        if !after_sign_in
            && matches!(profile.authentication, Authentication::Oidc { .. })
            && let Some(sign_in) = profile.authentication.sign_in()
            && (self.sign_in_changing(sign_in) || !live && self.sign_in_needs_browser(sign_in))
        {
            self.wait_for_sign_in(index, sign_in, query, cx);
            return true;
        }
        let tab = &mut self.tabs[index];
        tab.signed_in_for_run = after_sign_in;
        tab.submitted_sql = Some(query.clone());
        tab.result_session = None;
        // A session that a sign-out or another account released while the
        // tab was busy closes now, so the query opens a new one.
        if tab.release_pending {
            tab.release_pending = false;
            if let Some(worker) = tab.worker.take() {
                worker.shutdown();
            }
            tab.worker_profile = None;
            tab.connected = false;
        }
        if tab.worker.is_none() {
            let wake = self.wake.clone();
            let credentials = self.credential_provider();
            let tab = &mut self.tabs[index];
            tab.worker = Some(Worker::with_connector(
                Arc::new(move || {
                    let _ = wake.try_send(());
                }),
                self.connector.clone(),
                credentials,
            ));
        }
        let tab = &mut self.tabs[index];
        Self::start_result(
            tab,
            query.clone(),
            Some(&profile),
            Some("Waiting for query results…"),
            cx,
        );
        tab.busy = true;
        tab.batch_total = statements.len();
        tab.statement_progress = None;
        tab.fetching_result = false;
        tab.result_finished = false;
        tab.batch_completed_any = false;
        tab.panel.execution_started();
        tab.cancelling = false;
        tab.started = Some(Instant::now());
        tab.set_status("Preparing query…");
        let execution_id = Self::allocate_execution_id(tab);
        tab.worker_profile = Some(profile.id);
        let multi = statements.len() > 1;
        tab.worker.as_ref().unwrap().run_statements_with_id(
            profile.clone(),
            statements,
            execution_id,
        );
        tab.current_execution = Some(execution_id);
        if !multi {
            let submission = LogEvent::new(
                Some(execution_id),
                Severity::Info,
                LogKind::Submitted,
                format!("Submitted query:\n{query}"),
            )
            .with_connection(profile.name)
            .with_sql(query);
            let entry = crate::activity::from_tab(&submission, tab.saved.id, &tab.saved.title);
            Self::record_log(tab, submission);
            if let Some(entry) = entry {
                self.record_activity(profile.id, entry, cx);
            }
        }
        cx.notify();
        true
    }
    /// The result tab that a new run fills: the shown result tab when it is
    /// not pinned, then the last unpinned one, then a new one.
    fn run_target(tab: &mut Tab) -> u64 {
        if let Some(shown) = tab
            .result(tab.active_result)
            .filter(|result| !result.pinned)
        {
            return shown.id;
        }
        if let Some(unpinned) = tab.results.iter().rev().find(|result| !result.pinned) {
            return unpinned.id;
        }
        let Some((table, table_observe)) = tab.spare_table.take() else {
            // Pinning the last unpinned result tab prepares the spare table.
            debug_assert!(false, "all result tabs are pinned without a spare table");
            return tab.shown_result().id;
        };
        tab.add_result(table, table_observe)
    }
    /// Empties the result tab of a new run and shows it. The new operation
    /// closes the cursor of the previous result.
    fn start_result(
        tab: &mut Tab,
        sql: String,
        profile: Option<&Profile>,
        message: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> u64 {
        tab.close_cursor();
        let complete = tab.preview_complete;
        if let Some(id) = tab.live
            && let Some(previous) = tab.result_mut(id)
        {
            previous.complete = complete;
        }
        tab.preview_complete = false;
        tab.cursor = crate::worker::Cursor::Unavailable;
        tab.replay = None;
        tab.download = None;
        tab.statement_progress = None;
        tab.batch_total = 1;
        tab.fetching_result = false;
        tab.result_finished = false;
        tab.batch_completed_any = false;
        let target = Self::run_target(tab);
        let result = tab.result_mut(target).expect("the run target exists");
        result.sql = Some(sql);
        result.profile = profile.cloned();
        result.elapsed = None;
        result.unfetched = false;
        result.complete = false;
        result.table.update(cx, |t, cx| {
            t.delegate_mut().clear();
            if let Some(profile) = profile {
                t.delegate_mut().set_export_profile(profile);
            }
            t.delegate_mut().empty_message = message.map(Into::into);
            t.clear_selection(cx);
            t.horizontal_scroll_handle.set_offset(point(px(0.), px(0.)));
            t.scroll_to_row(0, cx);
            results::refresh(t, cx);
        });
        tab.live = Some(target);
        tab.active_result = target;
        target
    }
    fn next_page(&mut self, cx: &mut Context<Self>) {
        self.next_tab_page(self.active, cx);
    }
    fn next_tab_page(&mut self, index: usize, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[index];
        let shown = tab.shown_result();
        let (id, table) = (shown.id, shown.table.clone());
        let data = table.read(cx).delegate();
        let page = data.pagination.page() + 1;
        if page < data.pagination.pages(data.rows.len()) {
            if tab.live == Some(id) {
                tab.pending_page = None;
            }
            results::select_page(&table, page, cx);
        } else if !tab.busy
            && tab.can_fetch(id)
            && let Some(worker) = &tab.worker
        {
            tab.pending_page = Some(page);
            tab.busy = true;
            tab.cancelling = false;
            tab.fetching_result = true;
            tab.result_finished = false;
            tab.started = Some(Instant::now());
            worker.more();
            tab.set_status("Fetching next page…");
        }
        cx.notify();
    }

    fn previous_page(&mut self, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.active];
        let table = tab.shown_result().table.clone();
        let page = table.read(cx).delegate().pagination.page();
        if tab.live == Some(tab.active_result) {
            tab.pending_page = None;
        }
        results::select_page(&table, page.saturating_sub(1), cx);
        cx.notify();
    }
    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.cancel_tab(self.active, cx);
    }
    fn cancel_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.tabs[index].sign_in_wait.is_some() {
            self.cancel_sign_in_wait(index, cx);
            return;
        }
        let t = &mut self.tabs[index];
        if t.busy && !t.cancelling && t.worker.is_some() {
            Self::record_local_log(
                t,
                Severity::Info,
                LogKind::CancelRequested,
                "Cancellation requested by user",
            );
            t.worker.as_ref().unwrap().cancel();
            t.cancelling = true;
            t.set_status("Cancelling…");
        }
        cx.notify();
    }
    fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.disconnect_tab(self.active, cx);
    }
    fn disconnect_profile(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.profile_busy(id) || self.dialog_open() {
            return;
        }
        for index in 0..self.tabs.len() {
            if self.tabs[index].saved.profile == Some(id) {
                self.disconnect_tab(index, cx);
            }
        }
    }
    fn disconnect_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[index];
        if !tab.can_disconnect() || self.form.is_some() {
            return;
        }
        if tab.worker.is_some() {
            let event = LogEvent::new(
                None,
                Severity::Info,
                LogKind::Disconnected,
                "Disconnect requested",
            );
            let entry = crate::activity::from_tab(&event, tab.saved.id, &tab.saved.title);
            let connection = tab.worker_profile;
            Self::record_log(tab, event);
            tab.worker.as_ref().unwrap().disconnect();
            tab.busy = true;
            tab.set_status("Disconnecting…");
            if let (Some(connection), Some(entry)) = (connection, entry) {
                self.record_activity(connection, entry, cx);
            }
        }
        cx.notify();
    }
    /// Open the Settings window, or bring the open one to the front.
    fn open_settings(&mut self, _: &OpenSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.cancel_auto_completion();
        if let Some(handle) = self.settings_window {
            if handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
            {
                return;
            }
            self.settings_window = None;
            self.settings_form = None;
        }
        // The window creates its form inside Qrow, so it opens after this
        // update of Qrow ends.
        let qrow = cx.weak_entity();
        cx.defer(move |cx| settings_window::open(qrow, cx));
    }

    /// The Settings window, while it is open.
    pub fn settings_window(&self) -> Option<AnyWindowHandle> {
        self.settings_window
    }
    fn open_about(&mut self, _: &OpenAbout, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dialog_open() {
            self.about_open = true;
            self.open_about_dialog(window, cx);
            cx.notify();
        }
    }
    fn set_theme(&mut self, theme: String, window: &mut Window, cx: &mut Context<Self>) {
        if theme == self.settings.theme || !themes::is_available(&theme, cx) {
            return;
        }
        self.settings.theme = theme;
        themes::apply(&self.settings.theme, Some(window), cx);
        apply_ui_theme(&self.settings, window, cx);
        self.changed(cx);
    }
    fn apply_ui_scale(&mut self, scale: f32, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.settings.ui_scale;
        self.settings.ui_scale = scale;
        self.settings.sanitize();
        let scale = self.settings.ui_scale;
        if scale == previous {
            return;
        }
        let ratio = scale / previous;
        self.sidebar_width *= ratio;
        self.editor_height *= ratio;
        apply_ui_theme(&self.settings, window, cx);
        self.resize_result_columns(cx);
        self.changed(cx);
    }
    /// Size result columns again for the current interface scale and font.
    fn resize_result_columns(&self, cx: &mut Context<Self>) {
        let scale = self.settings.ui_scale;
        for tab in &self.tabs {
            for table in tab.result_tables() {
                table.update(cx, |table, cx| {
                    table.delegate_mut().set_ui_scale(scale, cx);
                    results::refresh(table, cx);
                });
            }
        }
    }
    fn adjust_ui_scale(&mut self, change: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_ui_scale(self.settings.ui_scale + change, window, cx);
    }
    fn increase_ui_scale(
        &mut self,
        _: &IncreaseUiScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.adjust_ui_scale(UI_SCALE_STEP, window, cx);
    }
    fn decrease_ui_scale(
        &mut self,
        _: &DecreaseUiScale,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.adjust_ui_scale(-UI_SCALE_STEP, window, cx);
    }
    fn set_editor_tab_size(&mut self, size: u8, cx: &mut Context<Self>) {
        if self.settings.editor_tab_size == size {
            return;
        }
        self.settings.editor_tab_size = size;
        let tab = editor_tab_size(&self.settings);
        for editor in self.tabs.iter().map(|tab| tab.input.clone()) {
            editor.update(cx, |editor, cx| editor.set_tab_size(tab, cx));
        }
        self.changed(cx);
    }
    pub(super) fn ensure_fonts(&mut self, cx: &App) -> &[String] {
        if !self.fonts_loaded {
            self.fonts = installed_fonts(cx);
            self.fonts_loaded = true;
        }
        &self.fonts
    }
    fn set_editor_font(&mut self, font: String, cx: &mut Context<Self>) {
        if (is_bundled_or_system_font(&font) || font_available(&font, self.ensure_fonts(cx)))
            && self.settings.editor_font_family != font
        {
            self.settings.editor_font_family = font;
            self.changed(cx);
        }
    }
    fn set_logs_font(&mut self, font: String, cx: &mut Context<Self>) {
        if (is_bundled_or_system_font(&font) || font_available(&font, self.ensure_fonts(cx)))
            && self.settings.logs_font_family != font
        {
            self.settings.logs_font_family = font;
            self.changed(cx);
        }
    }
    fn set_chart_font(&mut self, font: String, cx: &mut Context<Self>) {
        if (is_bundled_or_system_font(&font) || font_available(&font, self.ensure_fonts(cx)))
            && self.settings.chart_font_family != font
        {
            self.settings.chart_font_family = font;
            self.changed(cx);
        }
    }
    /// The axis label font of Result Charts, with the UI scale.
    fn chart_font(&self) -> result_chart::ChartFont {
        result_chart::ChartFont {
            family: self.settings.chart_font_family.clone().into(),
            size: self.ui_px(self.settings.chart_font_size),
        }
    }
    /// Give the open charts of all tabs the chart font from Settings.
    fn sync_chart_typography(&mut self, cx: &mut Context<Self>) {
        let font = self.chart_font();
        for tab in &self.tabs {
            for result in &tab.results {
                if let Some(chart) = &result.chart {
                    chart.update(cx, |view, cx| view.set_font(font.clone(), cx));
                }
            }
        }
    }
    fn set_assistant_font(&mut self, font: String, cx: &mut Context<Self>) {
        if (is_bundled_or_system_font(&font) || font_available(&font, self.ensure_fonts(cx)))
            && self.settings.assistant_font_family != font
        {
            self.settings.assistant_font_family = font;
            self.changed(cx);
        }
    }
    fn set_ui_font(&mut self, font: String, window: &mut Window, cx: &mut Context<Self>) {
        if (is_bundled_or_system_font(&font) || font_available(&font, self.ensure_fonts(cx)))
            && self.settings.ui_font_family != font
        {
            self.settings.ui_font_family = font;
            apply_ui_theme(&self.settings, window, cx);
            self.resize_result_columns(cx);
            self.changed(cx);
        }
    }
    fn reset_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = Settings::default();
        self.settings.theme = settings.theme;
        let font_changed = self.settings.ui_font_family != settings.ui_font_family;
        self.settings.ui_font_family = settings.ui_font_family;
        self.settings.editor_font_family = settings.editor_font_family;
        self.settings.editor_font_size = settings.editor_font_size;
        self.settings.editor_line_height = settings.editor_line_height;
        self.settings.editor_smooth_caret = settings.editor_smooth_caret;
        self.settings.editor_smooth_scrolling = settings.editor_smooth_scrolling;
        self.settings.editor_autocomplete = settings.editor_autocomplete;
        self.settings.editor_autocomplete_on_pause = settings.editor_autocomplete_on_pause;
        self.cancel_auto_completion();
        self.settings.smooth_transitions = settings.smooth_transitions;
        self.set_editor_tab_size(settings.editor_tab_size, cx);
        self.settings.assistant.sql_keyword_case = settings.assistant.sql_keyword_case;
        self.settings.logs_font_family = settings.logs_font_family;
        self.settings.logs_font_size = settings.logs_font_size;
        self.settings.logs_line_height = settings.logs_line_height;
        self.settings.chart_font_family = settings.chart_font_family;
        self.settings.chart_font_size = settings.chart_font_size;
        self.settings.assistant_font_family = settings.assistant_font_family;
        self.settings.assistant_font_size = settings.assistant_font_size;
        self.settings.assistant_line_height = settings.assistant_line_height;
        self.settings.assistant_smooth_caret = settings.assistant_smooth_caret;
        self.settings.assistant_smooth_resize = settings.assistant_smooth_resize;
        self.settings.assistant_buffer_replies = settings.assistant_buffer_replies;
        self.reveal_assistant_replies(cx);
        self.apply_ui_scale(settings.ui_scale, window, cx);
        themes::apply(&self.settings.theme, Some(window), cx);
        apply_ui_theme(&self.settings, window, cx);
        if font_changed {
            self.resize_result_columns(cx);
        }
        self.changed(cx);
    }
    /// Open a context menu at the pointer. Callers defer this from their right
    /// mouse down so an already open menu dismisses itself first.
    pub(crate) fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        items: impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_context_menu_from(position, None, items, window, cx);
    }

    /// Open a context menu like [`Self::open_context_menu`]. The menu shows
    /// the shortcuts that `trigger`, the focus of the clicked view, binds.
    pub(crate) fn open_context_menu_from(
        &mut self,
        position: Point<Pixels>,
        trigger: Option<FocusHandle>,
        items: impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Ask the window rather than mirroring "a dialog is up" into a flag of
        // our own: a flag only stays true until some close path forgets to
        // clear it, and then no menu ever opens again.
        if self.dialog_open() || window.has_active_dialog(cx) {
            return;
        }
        // Dismissing the menu returns focus to the view that opened it, like
        // the schema tree. Other menus return it to the SQL editor rather
        // than the row or tab that was clicked.
        let restore = trigger
            .clone()
            .unwrap_or_else(|| self.tabs[self.active].input.read(cx).focus_handle(cx));
        let view = PopupMenu::build(window, cx, move |menu, window, cx| {
            items(menu.action_context(restore), window, cx)
        });
        let subscription = cx.subscribe(&view, |this, dismissed, _: &DismissEvent, cx| {
            // A replacement menu may already be open; only drop the one dismissed.
            if this
                .menu
                .as_ref()
                .is_some_and(|menu| menu.view.entity_id() == dismissed.entity_id())
            {
                this.menu = None;
                cx.notify();
            }
        });
        if trigger.is_some() {
            view.update(cx, |menu, cx| menu.set_trigger_focus(trigger, cx));
        }
        view.focus_handle(cx).focus(window, cx);
        self.menu = Some(ContextMenu {
            position,
            view,
            _subscription: subscription,
        });
        cx.notify();
    }
    fn open_tab_menu(
        &mut self,
        tab: Uuid,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.tabs.iter().any(|t| t.saved.id == tab) {
            return;
        }
        let Some(source) = self.tabs.iter().find(|t| t.saved.id == tab) else {
            return;
        };
        let source_profile = source.saved.profile;
        let source_busy = source.busy || self.assistant_tab_busy(tab);
        // A tab has at most one conversation.
        let conversation = self
            .settings
            .assistant
            .enabled
            .then(|| self.tab_assistant_status(tab).is_none());
        let start_conversation = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.start_tab_conversation(tab, window, cx)
        });
        let rename = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.open_tab_rename(tab, window, cx)
        });
        let save = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.save_sql_tab(tab, window, cx);
        });
        let duplicate = cx.listener(move |this, _: &ClickEvent, window, cx| {
            if let Some(profile) = this
                .tabs
                .iter()
                .find(|t| t.saved.id == tab)
                .and_then(|t| t.saved.profile)
            {
                this.copy_tab(tab, profile, false, window, cx);
            }
        });
        let destinations: Vec<_> = self
            .profiles
            .iter()
            .filter(|profile| Some(profile.id) != source_profile)
            .map(|profile| (profile.id, profile.name.clone()))
            .collect();
        let weak = cx.weak_entity();
        self.open_context_menu(
            position,
            move |menu, window, cx| {
                let menu = menu
                    .item(PopupMenuItem::new("Save as SQL file…").on_click(save))
                    .item(PopupMenuItem::new("Rename…").on_click(rename))
                    .item(PopupMenuItem::new("Duplicate").on_click(duplicate));
                let menu = if destinations.is_empty() {
                    menu.item(PopupMenuItem::new("Copy to connection…").disabled(true))
                } else {
                    let destinations = destinations.clone();
                    let weak = weak.clone();
                    menu.submenu("Copy to connection…", window, cx, move |menu, _, _| {
                        destinations.iter().cloned().fold(
                            menu.scrollable(true),
                            |menu, (id, name)| {
                                let weak = weak.clone();
                                menu.item(PopupMenuItem::new(name).on_click(
                                    move |_, window, cx| {
                                        let _ = weak.update(cx, |this, cx| {
                                            this.copy_tab(tab, id, false, window, cx)
                                        });
                                    },
                                ))
                            },
                        )
                    })
                };
                let menu = if destinations.is_empty() || source_busy {
                    menu.item(PopupMenuItem::new("Move to connection…").disabled(true))
                } else {
                    let weak = weak.clone();
                    menu.submenu("Move to connection…", window, cx, move |menu, _, _| {
                        destinations.iter().cloned().fold(
                            menu.scrollable(true),
                            |menu, (id, name)| {
                                let weak = weak.clone();
                                menu.item(PopupMenuItem::new(name).on_click(
                                    move |_, window, cx| {
                                        let _ = weak.update(cx, |this, cx| {
                                            this.copy_tab(tab, id, true, window, cx)
                                        });
                                    },
                                ))
                            },
                        )
                    })
                };
                match conversation {
                    Some(available) => menu.separator().item(
                        PopupMenuItem::new("Start conversation")
                            .on_click(start_conversation)
                            .disabled(!available),
                    ),
                    None => menu,
                }
            },
            window,
            cx,
        );
    }
    /// The menu of a connection row. Qrow owns it like the tab menu; GPUI Kit's
    /// `context_menu` keeps each dismissed menu alive through a reference cycle.
    pub(crate) fn open_profile_menu(
        &mut self,
        id: Uuid,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self
            .profiles
            .iter()
            .find(|profile| profile.id == id)
            .cloned()
        else {
            return;
        };
        let busy = self.profile_busy(id);
        let in_use = self.profile_in_use(id);
        let disconnect_enabled = !busy
            && self
                .tabs
                .iter()
                .any(|tab| tab.saved.profile == Some(id) && tab.can_disconnect());
        let disconnect =
            cx.listener(move |this, _: &ClickEvent, _, cx| this.disconnect_profile(id, cx));
        let index = self
            .profiles
            .iter()
            .position(|candidate| candidate.id == id)
            .unwrap_or(0);
        let first = index == 0;
        let last = index + 1 >= self.profiles.len();
        let move_up =
            cx.listener(move |this, _: &ClickEvent, _, cx| this.move_connection(id, false, cx));
        let move_down =
            cx.listener(move |this, _: &ClickEvent, _, cx| this.move_connection(id, true, cx));
        let has_dbt = profile.dbt.is_some();
        let dbt_parsing = self.dbt_parsing(id);
        let edited = profile.clone();
        let edit = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.edit_profile(edited.clone(), false, window, cx)
        });
        let duplicate = cx.listener(move |this, _: &ClickEvent, window, cx| {
            let mut profile = profile.clone();
            profile.id = Uuid::new_v4();
            profile.name = crate::model::copied_profile_name(&profile.name, |name| {
                this.profiles.iter().any(|existing| existing.name == name)
            });
            this.edit_profile(profile, true, window, cx);
        });
        let copy_settings =
            cx.listener(move |this, _: &ClickEvent, _, cx| this.copy_connection_settings(id, cx));
        let delete = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.confirm_delete_profile(id, window, cx)
        });
        let show_activity = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.open_activity(Some(id), window, cx)
        });
        let browses = self
            .profiles
            .iter()
            .any(|profile| profile.id == id && profile.catalog.browses());
        let has_expanded = self.has_expanded_descendants(id, None, cx);
        let collapse =
            cx.listener(move |this, _: &ClickEvent, _, cx| this.collapse_catalog(id, None, cx));

        let refresh_dbt = cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.refresh_dbt(id);
            cx.notify();
        });
        let refreshing = self.catalog.is_refreshing(id);
        let refresh = cx.listener(move |this, _: &ClickEvent, _, cx| {
            if refreshing {
                this.cancel_catalog_refresh(id);
            } else {
                this.refresh_catalog(id, crate::catalog::Scope::Connection, cx);
            }
        });
        let tree = self.catalog.state.read(cx).focus_handle(cx);
        self.open_context_menu_from(
            position,
            Some(tree),
            move |menu, _, _| {
                // Labeled sections: what the row is, then what it contains.
                menu.item(menu_section("Connection"))
                    .item(
                        PopupMenuItem::new("Disconnect")
                            .on_click(disconnect)
                            .disabled(!disconnect_enabled),
                    )
                    .item(PopupMenuItem::new("Edit").on_click(edit).disabled(busy))
                    .item(PopupMenuItem::new("Duplicate").on_click(duplicate))
                    .item(PopupMenuItem::new("Copy settings").on_click(copy_settings))
                    .item(PopupMenuItem::new("Show activity").on_click(show_activity))
                    // The actions only show the shortcuts: a click runs the handler.
                    .item(
                        PopupMenuItem::new("Move up")
                            .action(Box::new(MoveConnectionUp))
                            .on_click(move_up)
                            .disabled(first),
                    )
                    .item(
                        PopupMenuItem::new("Move down")
                            .action(Box::new(MoveConnectionDown))
                            .on_click(move_down)
                            .disabled(last),
                    )
                    .item(
                        PopupMenuItem::new("Delete")
                            .on_click(delete)
                            .disabled(in_use),
                    )
                    .when(browses, |menu| {
                        menu.separator()
                            .item(menu_section("Schemas"))
                            .item(
                                PopupMenuItem::new(if refreshing {
                                    "Stop refresh"
                                } else {
                                    "Refresh metadata"
                                })
                                .on_click(refresh),
                            )
                            .item(
                                PopupMenuItem::new("Collapse")
                                    .on_click(collapse)
                                    .disabled(!has_expanded),
                            )
                    })
                    .when(has_dbt, |menu| {
                        menu.separator().item(menu_section("dbt")).item(
                            PopupMenuItem::new("Refresh manifest")
                                .on_click(refresh_dbt)
                                .disabled(dbt_parsing),
                        )
                    })
            },
            window,
            cx,
        );
    }
    fn copy_tab(
        &mut self,
        tab_id: Uuid,
        destination: Uuid,
        move_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source_index) = self.tabs.iter().position(|tab| tab.saved.id == tab_id) else {
            return;
        };
        if !self
            .profiles
            .iter()
            .any(|profile| profile.id == destination)
        {
            return;
        }
        if move_tab && (self.tabs[source_index].busy || self.assistant_tab_busy(tab_id)) {
            return;
        }
        let source_profile = self.tabs[source_index].saved.profile;
        let source_was_active =
            source_profile.is_some_and(|profile| self.active_tabs.get(&profile) == Some(&tab_id));
        let source_title = self.tabs[source_index].saved.title.clone();
        let title = if move_tab {
            unique_tab_title(&source_title, |candidate| {
                self.tabs.iter().enumerate().any(|(index, tab)| {
                    index != source_index
                        && tab.saved.profile == Some(destination)
                        && tab.saved.title == candidate
                })
            })
        } else {
            copied_tab_title(&source_title, |candidate| {
                self.tabs.iter().any(|tab| {
                    tab.saved.profile == Some(destination) && tab.saved.title == candidate
                })
            })
        };
        let mut saved = self.tabs[source_index].saved.clone();
        saved.profile = Some(destination);
        saved.title = title;
        saved.sql = self.tabs[source_index].input.read(cx).value().to_string();
        if move_tab {
            saved.id = tab_id;
            if let Some(worker) = self.tabs[source_index].worker.take() {
                worker.shutdown();
            }
            self.tabs.remove(source_index);
        } else {
            saved.id = Uuid::new_v4();
        }
        let new_tab = self.make_tab(saved, window, cx);
        self.tabs.push(new_tab);
        let new_index = self.tabs.len() - 1;
        if move_tab
            && let Some(source_profile) = source_profile
            && !self
                .tabs
                .iter()
                .any(|tab| tab.saved.profile == Some(source_profile))
        {
            let replacement = self.make_tab(SavedTab::new(1, Some(source_profile)), window, cx);
            let replacement_id = replacement.saved.id;
            self.tabs.push(replacement);
            self.active_tabs.insert(source_profile, replacement_id);
        } else if move_tab
            && source_was_active
            && let Some(source_profile) = source_profile
            && let Some(source_tab) = self
                .tabs
                .iter()
                .find(|tab| tab.saved.profile == Some(source_profile))
        {
            self.active_tabs.insert(source_profile, source_tab.saved.id);
        }
        self.activate(new_index, window, cx);
    }
    fn open_tab_rename(&mut self, tab: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog_open() {
            return;
        }
        let Some(current_title) = self
            .tabs
            .iter()
            .find(|current| current.saved.id == tab)
            .map(|current| current.saved.title.clone())
        else {
            return;
        };
        let title = cx.new(|cx| InputState::new(window, cx).default_value(current_title));
        self.tab_form = Some(TabEditor {
            tab,
            title,
            error: None,
        });
        self.open_rename_dialog(tab_view::TAB_RENAME, window, cx);
        cx.notify();
    }
    pub(super) fn rename_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.tab_form else {
            return;
        };
        let title = form.title.read(cx).value().trim().to_owned();
        if title.chars().count() > MAX_TAB_TITLE {
            if let Some(form) = &mut self.tab_form {
                form.error = Some(format!(
                    "Tab name must be {MAX_TAB_TITLE} characters or fewer."
                ));
            }
            cx.notify();
            return;
        }
        let tab = form.tab;
        if !title.is_empty()
            && let Some(profile) = self
                .tabs
                .iter()
                .find(|current| current.saved.id == tab)
                .and_then(|current| current.saved.profile)
            && self.tabs.iter().any(|current| {
                current.saved.id != tab
                    && current.saved.profile == Some(profile)
                    && current.saved.title == title
            })
        {
            if let Some(form) = &mut self.tab_form {
                form.error = Some("A tab with this name already exists on this connection.".into());
            }
            cx.notify();
            return;
        }
        if !title.is_empty()
            && let Some(current) = self.tabs.iter_mut().find(|t| t.saved.id == tab)
        {
            current.saved.title = title;
            if let Some(conversation) = self
                .assistant
                .conversations
                .iter_mut()
                .find(|conversation| conversation.tab_id == Some(tab))
            {
                conversation.title_follows_conversation = false;
            }
            self.assistant_state.new_conversation_tabs.remove(&tab);
        }
        self.tab_form = None;
        // Programmatic close_dialog does not invoke Dialog::on_close.
        window.close_dialog(cx);
        self.changed(cx);
    }
    fn edit_profile(
        &mut self,
        profile: Profile,
        is_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_profile_editor(profile, is_new, None, window, cx);
    }
    /// Opens Connection Settings with the settings of `profile`. `pasted`
    /// comes from Paste connection.
    fn open_profile_editor(
        &mut self,
        profile: Profile,
        is_new: bool,
        pasted: Option<connection_sharing::PastedConnection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A new form would drop the result of the save.
        if self.form.as_ref().is_some_and(|form| form.saving.is_some()) {
            self.message = Some(format!("{SAVING_NOTICE}, then try again."));
            cx.notify();
            return;
        }
        // A menu that was open before a dialog can still get here.
        let dialog = self.form.as_ref().and_then(|form| form.dialog.clone());
        if dialog.is_none() && window.has_active_dialog(cx) {
            return;
        }
        if !is_new && self.profile_busy(profile.id) {
            self.message =
                Some("Wait for queries using this connection to finish before editing it.".into());
            cx.notify();
            return;
        }
        let shared = profile.shared_catalog.and_then(|id| {
            self.shared_catalogs
                .iter()
                .find(|catalog| catalog.id == id)
                .cloned()
        });
        let settings = crate::model::shown_catalog(&profile, &self.shared_catalogs);
        let values = [
            profile.name.clone(),
            profile.host.clone(),
            profile.port.to_string(),
            profile.username.clone(),
            String::new(),
            profile.database.clone(),
            serde_json::to_string_pretty(&profile.parameters).unwrap(),
            profile.lifecycle.idle_seconds.to_string(),
            if profile.lifecycle.keep_alive_seconds == 0 {
                "300".into()
            } else {
                profile.lifecycle.keep_alive_seconds.to_string()
            },
            profile.lifecycle.keep_alive_sql.clone(),
            settings.include.join(", "),
            settings.exclude.join(", "),
            settings.refresh_minutes.to_string(),
            settings.timeout_minutes.to_string(),
            profile.lifecycle.response_timeout_seconds.to_string(),
            profile.trino_schema.clone(),
        ];
        let fields = values
            .into_iter()
            .enumerate()
            .map(|(i, value)| {
                cx.new(|cx| {
                    let input = InputState::new(window, cx).default_value(value);
                    if i == 4 {
                        input.masked(true).placeholder(if is_new {
                            ""
                        } else {
                            "Keep the stored password"
                        })
                    } else {
                        input
                    }
                })
            })
            .collect::<Vec<_>>();
        let parameters = cx.new(|cx| {
            // The field is as tall as its text, so a short object has no
            // empty lines below its closing brace.
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .default_value(serde_json::to_string_pretty(&profile.parameters).unwrap())
        });
        let assistant_notes = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 12)
                .default_value(profile.assistant_notes.clone())
        });
        let assistant_notes_subscription = cx.subscribe_in(
            &assistant_notes,
            window,
            |this, notes, event: &InputEvent, _, cx| {
                // The form renders again only while it shows the byte count.
                let counted = connection_form::counts_notes(notes.read(cx).value().len());
                if let (InputEvent::Change, Some(form)) = (event, &mut this.form)
                    && (counted || form.notes_counted)
                {
                    form.notes_counted = counted;
                    cx.notify();
                }
            },
        );
        let keep_connected = profile.lifecycle.keep_alive_seconds > 0;
        let idle_behavior = connection_form::idle_behavior_select(keep_connected, window, cx);
        let schema_refresh = connection_form::schema_refresh_select(
            connection_form::RefreshMode::of(settings.refresh),
            window,
            cx,
        );
        let column_reads = connection_form::choice_select(
            &connection_form::column_read_choices(),
            &profile.catalog_column_reads,
            window,
            cx,
        );
        let catalog_choices = connection_form::catalog_choices(&self.shared_catalogs);
        let catalog = match &shared {
            Some(shared) => connection_form::CatalogChoice::Shared(shared.id),
            None => connection_form::CatalogChoice::Private,
        };
        let catalog_select =
            connection_form::catalog_combobox(&catalog_choices, &catalog, window, cx);
        let shared_name = cx.new(|cx| {
            InputState::new(window, cx).default_value(
                shared
                    .as_ref()
                    .map(|shared| shared.name.clone())
                    .unwrap_or_default(),
            )
        });
        let preferred_choices =
            connection_form::preferred_choices(&profile, catalog, &self.profiles);
        let preferred = shared.as_ref().and_then(|shared| shared.preferred);
        let preferred_select =
            connection_form::choice_select(&preferred_choices, &preferred, window, cx);
        // The choice decides which Schemas fields show.
        let schema_refresh_subscription =
            cx.subscribe_in(&schema_refresh, window, |_this, _, event, _, cx| {
                if matches!(event, SelectEvent::Confirm(Some(_))) {
                    cx.notify();
                }
            });
        let idle_behavior_subscription =
            cx.subscribe_in(&idle_behavior, window, |_this, _, event, _, cx| {
                if connection_form::keep_connected_from_event(event).is_some() {
                    cx.notify();
                }
            });
        let sign_ins =
            self.offered_sign_ins(pasted.as_ref().and_then(|pasted| pasted.sign_in.as_ref()));
        let sign_in_choices = connection_form::sign_in_choices(&sign_ins, profile.database_type);
        let authentication = connection_form::authentication_select(
            profile.authentication,
            profile.database_type,
            window,
            cx,
        );
        let sign_in = connection_form::sign_in_combobox(
            &sign_in_choices,
            &sign_ins,
            profile.authentication.sign_in(),
            window,
            cx,
        );
        if profile.database_type == crate::model::DatabaseType::Trino
            && matches!(profile.authentication, Authentication::Oidc { .. })
        {
            authentication.update(cx, |select, cx| {
                select.set_selected_value(&"Sign-in".to_owned(), window, cx)
            });
        }
        let authentication_subscription =
            cx.subscribe_in(&authentication, window, |_, _, event, _, cx| {
                if connection_form::uses_sign_in_from_event(event).is_some() {
                    cx.notify();
                }
            });
        let sign_in_subscription = Self::subscribe_sign_in_list(&sign_in, window, cx);
        let dbt = dbt::DbtForm::new(profile.dbt.as_ref(), window, cx);
        // The match summary needs the saved schemas of the connection.
        if !is_new && profile.dbt.is_some() {
            self.ensure_catalog(profile.id);
        }
        let database_type = connection_form::choice_select(
            &connection_form::database_type_choices(),
            &profile.database_type,
            window,
            cx,
        );
        let database_type_subscription =
            cx.subscribe_in(&database_type, window, |this, _, event, window, cx| {
                if matches!(event, SelectEvent::Confirm(Some(_))) {
                    if let Some(form) = &mut this.form {
                        let selected = connection_form::chosen(
                            &form.database_type,
                            &connection_form::database_type_choices(),
                            cx,
                        );
                        let previous = form.profile.database_type;
                        if selected != previous {
                            let default_name = |kind| match kind {
                                crate::model::DatabaseType::Kyuubi => "Spark",
                                crate::model::DatabaseType::Postgres => "Postgres",
                                crate::model::DatabaseType::Trino => "Trino",
                            };
                            if form.is_new
                                && form.fields[0].read(cx).value().as_ref()
                                    == default_name(previous)
                            {
                                form.fields[0].update(cx, |field, cx| {
                                    field.set_value(default_name(selected), window, cx)
                                });
                            }
                            if form.fields[2].read(cx).value().as_ref()
                                == previous.default_port().to_string()
                            {
                                form.fields[2].update(cx, |field, cx| {
                                    field.set_value(selected.default_port().to_string(), window, cx)
                                });
                            }
                            if form.fields[5].read(cx).value().as_ref()
                                == match previous {
                                    crate::model::DatabaseType::Kyuubi => "avia",
                                    crate::model::DatabaseType::Postgres => "postgres",
                                    crate::model::DatabaseType::Trino => "tpch",
                                }
                            {
                                form.fields[5].update(cx, |field, cx| {
                                    field.set_value(
                                        match selected {
                                            crate::model::DatabaseType::Kyuubi => "avia",
                                            crate::model::DatabaseType::Postgres => "postgres",
                                            crate::model::DatabaseType::Trino => "tpch",
                                        },
                                        window,
                                        cx,
                                    )
                                });
                            }
                            form.transfer.switch_engine(previous, selected, window, cx);
                            connection_form::reset_authentication(
                                &form.authentication,
                                selected,
                                window,
                                cx,
                            );
                            form.profile.database_type = selected;
                        }
                    }
                    let selected = this.form.as_ref().and_then(|form| {
                        connection_form::chosen_sign_in(&form.sign_in, &form.sign_in_choices, cx)
                    });
                    this.replace_sign_in_list(selected, window, cx);
                    cx.notify();
                }
            });
        let postgres_ssl_mode = connection_form::choice_select(
            &connection_form::postgres_ssl_mode_choices(),
            // A copied connection keeps its mode.
            &if is_new && profile.postgres_ssl_mode.is_none() {
                crate::model::PostgresSslMode::Require
            } else {
                profile.postgres_ssl_mode()
            },
            window,
            cx,
        );
        let postgres_ssl_mode_subscription =
            cx.subscribe_in(&postgres_ssl_mode, window, |_, _, event, _, cx| {
                if matches!(event, SelectEvent::Confirm(Some(_))) {
                    cx.notify();
                }
            });
        self.form = Some(ProfileEditor {
            transfer: connection_form::transfer::TransferForm::new(&profile.transfer, window, cx),
            dbt,
            database_type,
            _database_type_subscription: database_type_subscription,
            postgres_ssl_mode,
            _postgres_ssl_mode_subscription: postgres_ssl_mode_subscription,
            parameters,
            notes_counted: connection_form::counts_notes(profile.assistant_notes.len()),
            assistant_notes,
            _assistant_notes_subscription: assistant_notes_subscription,
            idle_behavior,
            _idle_behavior_subscription: idle_behavior_subscription,
            schema_refresh,
            _schema_refresh_subscription: schema_refresh_subscription,
            column_reads,
            catalog_select,
            catalog_choices,
            catalog_choice: catalog,
            new_catalog: Uuid::new_v4(),
            shared_name,
            preferred_select,
            preferred_choices,
            authentication,
            sign_in,
            sign_in_choices,
            tls: profile.tls,
            read_only: profile.read_only,
            _authentication_subscription: authentication_subscription,
            _sign_in_subscription: sign_in_subscription,
            profile,
            fields,
            is_new,
            pasted,
            error: None,
            field_errors: Vec::new(),
            focus_field: Default::default(),
            saving: None,
            dialog,
        });
        self.open_profile_dialog(window, cx);
        if let Some(form) = &mut self.form
            && form.dialog.is_none()
        {
            form.dialog = Root::read(window, cx).dialog_focus_handle().cloned();
        }
        cx.notify();
    }
    /// Choose a new shared catalog, and move to its name. A new list
    /// replaces the open one, because GPUI Kit 0.6.6 cannot close it.
    fn new_shared_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else {
            return;
        };
        connection_form::add_new_catalog(&mut form.catalog_choices);
        form.catalog_select = connection_form::catalog_combobox(
            &form.catalog_choices,
            &connection_form::CatalogChoice::New,
            window,
            cx,
        );
        let name = form.shared_name.clone();
        self.catalog_choice_changed(connection_form::CatalogChoice::New, window, cx);
        name.update(cx, |input, cx| input.focus(window, cx));
    }
    /// Load the settings of the chosen catalog into the Schemas fields. A new
    /// shared catalog starts with the settings in the fields.
    fn catalog_choice_changed(
        &mut self,
        choice: connection_form::CatalogChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = &mut self.form else {
            return;
        };
        form.catalog_choice = choice;
        // Another choice drops the new shared catalog, so the list shows the
        // New shared catalog button again.
        if choice != connection_form::CatalogChoice::New
            && connection_form::remove_new_catalog(&mut form.catalog_choices)
        {
            connection_form::set_catalog_choices(
                &form.catalog_select,
                &form.catalog_choices,
                &choice,
                window,
                cx,
            );
        }
        let shared = match choice {
            connection_form::CatalogChoice::Shared(id) => {
                self.shared_catalogs.iter().find(|catalog| catalog.id == id)
            }
            connection_form::CatalogChoice::Private | connection_form::CatalogChoice::New => None,
        };
        let settings = match (choice, shared) {
            (connection_form::CatalogChoice::Private, _) => Some(&form.profile.catalog),
            (_, Some(shared)) => Some(&shared.settings),
            _ => None,
        };
        if let Some(settings) = settings {
            let values = [
                (10, settings.include.join(", ")),
                (11, settings.exclude.join(", ")),
                (12, settings.refresh_minutes.to_string()),
                (13, settings.timeout_minutes.to_string()),
            ];
            for (index, value) in values {
                form.fields[index].update(cx, |input, cx| input.set_value(value, window, cx));
            }
            // A private catalog that is off still shows schemas once chosen.
            let mode = match connection_form::RefreshMode::of(settings.refresh) {
                connection_form::RefreshMode::Disabled => connection_form::RefreshMode::Manual,
                mode => mode,
            };
            form.schema_refresh = connection_form::schema_refresh_select(mode, window, cx);
            form._schema_refresh_subscription =
                cx.subscribe_in(&form.schema_refresh, window, |_this, _, event, _, cx| {
                    if matches!(event, SelectEvent::Confirm(Some(_))) {
                        cx.notify();
                    }
                });
        }
        let name = shared.map(|shared| shared.name.clone()).unwrap_or_default();
        form.shared_name
            .update(cx, |input, cx| input.set_value(name, window, cx));
        form.preferred_choices =
            connection_form::preferred_choices(&form.profile, choice, &self.profiles);
        let preferred = shared.and_then(|shared| shared.preferred);
        form.preferred_select =
            connection_form::choice_select(&form.preferred_choices, &preferred, window, cx);
        cx.notify();
    }
    fn save_profile(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else {
            return;
        };
        if form.saving.is_some() {
            return;
        }
        let mut values: Vec<String> = form
            .fields
            .iter()
            .enumerate()
            .map(|(i, f)| {
                if i == 4 {
                    String::new()
                } else {
                    f.read(cx).value().to_string()
                }
            })
            .collect();
        values[6] = form.parameters.read(cx).value().to_string();
        let mut profile = form.profile.clone();
        let mut shared = None;
        profile.database_type = connection_form::chosen(
            &form.database_type,
            &connection_form::database_type_choices(),
            cx,
        );
        profile.name = values[0].trim().into();
        profile.host = values[1].trim().into();
        profile.username = values[3].trim().into();
        profile.database = values[5].trim().into();
        profile.trino_schema = values[15].trim().into();
        // Report every invalid text field at once, and focus the first one.
        form.field_errors = connection_form::field_errors(&values);
        if let Some((first, _)) = form.field_errors.first() {
            form.focus_field.set(Some(*first));
            form.error = None;
            cx.notify();
            return;
        }
        let parse = (|| -> anyhow::Result<()> {
            profile.transfer = form
                .transfer
                .value(&profile.transfer, profile.database_type, cx)?;
            profile.port = values[2]
                .trim()
                .parse()
                .map_err(|_| anyhow::anyhow!("Port must be a number from 1 to 65535."))?;
            profile.parameters = serde_json::from_str::<BTreeMap<String, String>>(&values[6])
                .map_err(|e| {
                    anyhow::anyhow!(
                        "Session parameters must be a JSON object with string values: {e}"
                    )
                })?;
            let mode = connection_form::refresh_mode(&form.schema_refresh, cx);
            // Disabled hides the other Schemas fields and keeps their values,
            // also the shared catalog of the connection.
            if mode == connection_form::RefreshMode::Disabled {
                profile.catalog.refresh = CatalogRefresh::Disabled;
                shared = profile.shared_catalog.and_then(|id| {
                    self.shared_catalogs
                        .iter()
                        .find(|catalog| catalog.id == id)
                        .cloned()
                });
            } else {
                profile.catalog_column_reads = connection_form::chosen(
                    &form.column_reads,
                    &connection_form::column_read_choices(),
                    cx,
                );
                let choice = connection_form::chosen_catalog(
                    &form.catalog_select,
                    &form.catalog_choices,
                    cx,
                );
                let preferred =
                    connection_form::chosen(&form.preferred_select, &form.preferred_choices, cx);
                // A member keeps its own settings for a later private catalog.
                // A shared catalog keeps the values of the fields that the
                // mode hides, like the period of a manual refresh.
                let mut settings = match choice {
                    connection_form::CatalogChoice::Private => profile.catalog.clone(),
                    connection_form::CatalogChoice::Shared(id) => self
                        .shared_catalogs
                        .iter()
                        .find(|catalog| catalog.id == id)
                        .map_or_else(
                            || profile.catalog.clone(),
                            |catalog| catalog.settings.clone(),
                        ),
                    connection_form::CatalogChoice::New => profile.catalog.clone(),
                };
                settings.include = connection_form::parse_patterns(&values[10]);
                settings.exclude = connection_form::parse_patterns(&values[11]);
                connection_form::parse_refresh_policy(
                    &values[12],
                    &values[13],
                    mode,
                    &mut settings,
                )?;
                let id = match choice {
                    connection_form::CatalogChoice::Private => None,
                    connection_form::CatalogChoice::Shared(id) => Some(id),
                    connection_form::CatalogChoice::New => Some(form.new_catalog),
                };
                match id {
                    None => {
                        profile.catalog = settings;
                        profile.shared_catalog = None;
                    }
                    Some(id) => {
                        profile.catalog.refresh = settings.refresh;
                        profile.shared_catalog = Some(id);
                        let catalog = SharedCatalog {
                            id,
                            name: form.shared_name.read(cx).value().trim().to_owned(),
                            settings,
                            preferred,
                        };
                        catalog.validate()?;
                        anyhow::ensure!(
                            !connection_form::shared_name_is_taken(&self.shared_catalogs, &catalog),
                            "Shared metadata or a choice with this name already exists."
                        );
                        shared = Some(catalog);
                    }
                }
            }
            profile.lifecycle.response_timeout_seconds =
                values[14].trim().parse().map_err(|_| {
                    anyhow::anyhow!("Response timeout must be a whole number of seconds.")
                })?;
            profile.lifecycle = connection_form::parse_lifecycle(
                &values[7..10],
                connection_form::keeps_connected(&form.idle_behavior, cx),
                &profile.lifecycle,
            )?;
            if profile.database_type == crate::model::DatabaseType::Postgres {
                let mode = connection_form::chosen(
                    &form.postgres_ssl_mode,
                    &connection_form::postgres_ssl_mode_choices(),
                    cx,
                );
                profile.postgres_ssl_mode = Some(mode);
                profile.tls = mode != crate::model::PostgresSslMode::Disable;
            } else {
                profile.tls = form.tls;
            }
            profile.read_only = form.read_only;
            profile.assistant_notes = form.assistant_notes.read(cx).value().trim().to_owned();
            profile.dbt = form.dbt.project(cx)?;
            profile.authentication = if profile.database_type == crate::model::DatabaseType::Trino
                && connection_form::uses_external(&form.authentication, cx)
            {
                Authentication::TrinoExternal
            } else if profile.database_type != crate::model::DatabaseType::Postgres
                && connection_form::uses_sign_in(&form.authentication, cx)
            {
                let pasted = form
                    .pasted
                    .as_ref()
                    .and_then(|pasted| pasted.sign_in.as_ref());
                let sign_in =
                    connection_form::chosen_sign_in(&form.sign_in, &form.sign_in_choices, cx)
                        .and_then(|id| {
                            self.sign_ins
                                .iter()
                                .chain(pasted)
                                .find(|sign_in| sign_in.id == id)
                        })
                        .ok_or_else(|| anyhow::anyhow!("Choose a sign-in for this connection."))?;
                match sign_in.provider {
                    crate::model::SignInProvider::Oidc => Authentication::Oidc {
                        sign_in: sign_in.id,
                    },
                    crate::model::SignInProvider::TrinoExternal => Authentication::TrinoExternal,
                }
            } else {
                Authentication::Password
            };
            profile.validate()?;
            anyhow::ensure!(
                !connection_form::profile_name_is_taken(&self.profiles, &profile),
                "A connection with this name already exists."
            );
            Ok(())
        })();
        if let Err(e) = parse {
            let error = e.to_string();
            match connection_form::field_of_error(&error) {
                Some(field) => {
                    form.field_errors = vec![(field, error)];
                    form.focus_field.set(Some(field));
                    form.error = None;
                }
                None => form.error = Some(error),
            }
            cx.notify();
            return;
        }
        let password = if profile.authentication == Authentication::Password {
            Zeroizing::new(form.fields[4].read(cx).unmask_value().to_string())
        } else {
            Zeroizing::new(String::new())
        };
        // A profile that used a sign-in may have no stored password.
        let needs_password = form.is_new || form.profile.authentication != Authentication::Password;
        if profile.authentication == Authentication::Password
            && needs_password
            && password.is_empty()
            && profile.database_type != crate::model::DatabaseType::Trino
            && !self.demo
        {
            form.field_errors = vec![(4, "Enter the password for this connection.".into())];
            form.focus_field.set(Some(4));
            cx.notify();
            return;
        }
        let (send, recv) = mpsc::channel();
        form.saving = Some(recv);
        let _ = self.wake.try_send(());
        form.error = None;
        form.field_errors.clear();
        let demo = self.demo;
        let credentials = self.credentials.clone();
        let password_changed = !password.is_empty();
        // The sign-in of a pasted connection joins the workspace with it.
        let sign_in = form
            .pasted
            .as_ref()
            .and_then(|pasted| pasted.sign_in.clone())
            .filter(|sign_in| profile.authentication.sign_in() == Some(sign_in.id));
        std::thread::spawn(move || {
            let result = if !demo
                && (!password.is_empty()
                    || (needs_password
                        && profile.database_type == crate::model::DatabaseType::Trino
                        && profile.authentication == Authentication::Password))
            {
                credentials
                    .set_password(profile.id, &password)
                    .map_err(|e| e.to_string())
            } else {
                Ok(())
            };
            let _ = send.send(result.map(|()| ProfileSave {
                profile,
                shared,
                password_changed,
                sign_in,
            }));
        });
        cx.notify();
    }
    fn confirm_delete_profile(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile_in_use(id) {
            return;
        }
        let Some(profile) = self.profiles.iter().find(|p| p.id == id) else {
            return;
        };
        let name = profile.name.clone();
        let display_name = truncate_display_name(&name);
        let tab_count = self
            .tabs
            .iter()
            .filter(|tab| tab.saved.profile == Some(id))
            .count();
        let weak = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let confirm = weak.clone();
            alert
                .width(px(360.))
                .title(format!("Delete connection \"{display_name}\"?"))
                .description(format!(
                    "This deletes the connection, its {tab_count} query tab{} and all SQL in those tabs. This cannot be undone.",
                    if tab_count == 1 { "" } else { "s" }
                ))
                .footer(
                    DialogFooter::new()
                        .justify_end()
                        .child(
                            Button::new("cancel-delete-connection")
                                .label("Cancel")
                                .on_click(|_, window, cx| {
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            Button::new("confirm-delete-connection")
                                .label("Delete connection")
                                .with_variant(ButtonVariant::Danger)
                                .on_click(move |_, window, cx| {
                                    let _ = confirm.update(cx, |this, cx| {
                                        this.delete_profile(id, window, cx)
                                    });
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
        cx.notify();
    }
    fn delete_profile(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile_in_use(id) || !self.profiles.iter().any(|p| p.id == id) {
            return;
        }
        let old_active_profile = self.active_profile();
        let replacement_profile = self
            .profiles
            .iter()
            .position(|profile| profile.id == id)
            .and_then(|index| {
                self.profiles
                    .get(index + 1)
                    .or_else(|| {
                        index
                            .checked_sub(1)
                            .and_then(|previous| self.profiles.get(previous))
                    })
                    .map(|profile| profile.id)
            });
        for tab in self
            .tabs
            .iter_mut()
            .filter(|tab| tab.saved.profile == Some(id))
        {
            if let Some(worker) = tab.worker.take() {
                worker.shutdown();
            }
        }
        let removed: Vec<_> = self
            .tabs
            .iter()
            .filter(|tab| tab.saved.profile == Some(id))
            .map(|tab| tab.saved.id)
            .collect();
        self.tabs.retain(|tab| tab.saved.profile != Some(id));
        for tab in removed {
            self.assistant_tab_removed(tab, None);
            self.activity
                .update(cx, |activity, cx| activity.tab_closed(tab, cx));
        }
        self.revoke_mcp(id, cx);
        self.forget_mcp_history(id, cx);
        self.activity
            .update(cx, |activity, cx| activity.remove(id, cx));
        self.profiles.retain(|p| p.id != id);
        self.catalog.scope.sanitize(&self.profiles);
        self.active_tabs.remove(&id);
        crate::model::prune_shared_catalogs(&mut self.profiles, &mut self.shared_catalogs);
        self.sync_catalogs(None, cx);
        // A scope without the deleted connection can include more connections.
        self.ensure_search_catalogs(cx);
        if self.tabs.is_empty() {
            let tab = self.make_tab(
                SavedTab::new(1, self.profiles.first().map(|profile| profile.id)),
                window,
                cx,
            );
            self.tabs.push(tab);
        }
        let target_profile = if old_active_profile == Some(id) {
            replacement_profile.filter(|profile| {
                self.profiles
                    .iter()
                    .any(|candidate| candidate.id == *profile)
            })
        } else {
            old_active_profile.filter(|profile| {
                self.profiles
                    .iter()
                    .any(|candidate| candidate.id == *profile)
            })
        };
        let active = target_profile
            .and_then(|profile| self.active_tab_for_profile(profile))
            .unwrap_or_else(|| self.active.min(self.tabs.len() - 1));
        self.activate(active, window, cx);
        // Keychain work must stay off the GPUI thread. A failure here can only
        // leave the secret behind, which is what the old behaviour did anyway.
        if !self.demo {
            let credentials = self.credentials.clone();
            std::thread::spawn(move || {
                let _ = credentials.delete_password(id);
            });
        }
        self.form = None;
        self.changed(cx);
    }
    fn profile_busy(&self, id: Uuid) -> bool {
        self.tabs
            .iter()
            .any(|tab| tab.worker_profile == Some(id) && tab.busy)
    }
    /// A connection cannot be deleted while a query runs or an assistant
    /// conversation works in one of its tabs.
    fn profile_in_use(&self, id: Uuid) -> bool {
        self.profile_busy(id)
            || self
                .tabs
                .iter()
                .any(|tab| tab.saved.profile == Some(id) && self.assistant_tab_busy(tab.saved.id))
    }
    fn seed_demo(&mut self, index: usize, sql: String, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[index];
        let execution_id = Self::allocate_execution_id(tab);
        tab.current_execution = Some(execution_id);
        let events = [
            LogEvent::new(
                Some(execution_id),
                Severity::Info,
                LogKind::Connected,
                "Connected to rivendell-s (demo)",
            )
            .with_connection("rivendell-s"),
            LogEvent::new(
                Some(execution_id),
                Severity::Info,
                LogKind::Submitted,
                format!("Submitted query:\n{sql}"),
            )
            .with_connection("rivendell-s")
            .with_sql(sql.clone()),
            LogEvent::new(
                Some(execution_id),
                Severity::Info,
                LogKind::ExecutionCompleted,
                "Query finished on the server",
            ),
            LogEvent::new(
                Some(execution_id),
                Severity::Info,
                LogKind::FetchCompleted,
                "Fetched rows 1–2,250 (all rows)",
            ),
        ];
        let mut activity = Vec::new();
        for event in events {
            activity.extend(crate::activity::from_tab(
                &event,
                tab.saved.id,
                &tab.saved.title,
            ));
            Self::record_log(tab, event);
        }
        if let Some(connection) = tab.saved.profile {
            for entry in activity {
                self.record_activity(connection, entry, cx);
            }
        }
        let tab = &mut self.tabs[index];
        let target = Self::start_result(tab, sql, None, None, cx);
        let result = tab.result_mut(target).expect("the run target exists");
        result.elapsed = Some(Duration::from_millis(842));
        result.table.update(cx, |t, cx| {
            let data = t.delegate_mut();
            let mut columns: Vec<_> = [
                ("route", "STRING"),
                ("carrier", "STRING"),
                ("departures", "BIGINT"),
                ("avg_fare", "DOUBLE"),
                ("currency", "STRING"),
                ("updated_at", "TIMESTAMP"),
                ("load_factor", "DOUBLE"),
                ("cancelled", "BOOLEAN"),
            ]
            .into_iter()
            .map(|(name, data_type)| crate::model::Column {
                name: name.into(),
                data_type: data_type.into(),
            })
            .collect();
            columns.extend((9..=141).map(|n| crate::model::Column {
                name: format!("metric_{n}"),
                data_type: "DOUBLE".into(),
            }));
            data.schema(columns, cx);
            data.rows = (0..2250)
                .map(|i| {
                    let mut row = vec![
                        Some(
                            [
                                "BKK → SIN",
                                "LHR → JFK",
                                "HEL → ARN",
                                "CDG → FCO",
                                "DXB → BKK",
                                "NRT → ICN",
                            ][i % 6]
                                .into(),
                        ),
                        if i % 7 == 0 {
                            None
                        } else {
                            Some(["Finnair", "British Airways", "Singapore Airlines"][i % 3].into())
                        },
                        Some((3821 - i).to_string()),
                        Some(format!("{:.2}", 142.5 + (i % 93) as f64 * 3.2)),
                        Some("USD".into()),
                        Some("2026-09-11 09:41:03".into()),
                        Some(format!("0.{:02}", 70 + i % 29)),
                        Some("false".into()),
                    ];
                    row.extend((9..=141).map(|c| Some(format!("{:.2}", (i * c) as f64 / 10.))));
                    row
                })
                .collect();
            results::refresh(t, cx);
        });
        tab.set_status_detail("Complete", "Demo data");
        tab.preview_complete = true;
        tab.cursor = crate::worker::Cursor::Complete;
        tab.panel.success(true);
    }
}
/// The title of a section of a context menu. GPUI Kit draws its menu labels
/// like disabled items, so the title uses the style of a native menu section
/// header instead: smaller, semibold, and muted.
fn menu_section(title: &'static str) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| {
        div()
            .id(SharedString::from(format!("menu-section-{title}")))
            .test_support()
            .aria_label(title)
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(cx.theme().muted_foreground)
            .child(title)
    })
    .disabled(true)
}

fn demo_workspace(manifest: Option<&tempfile::NamedTempFile>) -> Workspace {
    let catalog = CatalogSettings {
        refresh: CatalogRefresh::Manual,
        ..CatalogSettings::default()
    };
    // The two Rivendell clusters read the same metastore.
    let shared_catalogs = vec![SharedCatalog {
        id: Uuid::new_v4(),
        name: "Rivendell".into(),
        settings: catalog.clone(),
        preferred: None,
    }];
    let profiles: Vec<_> = ["rivendell-s", "rivendell-xl", "analytics-s"]
        .into_iter()
        .map(|name| Profile {
            name: name.into(),
            host: "demo.local".into(),
            username: format!("kyuubi-{name}"),
            catalog: catalog.clone(),
            shared_catalog: name
                .starts_with("rivendell")
                .then_some(shared_catalogs[0].id),
            dbt: manifest
                .filter(|_| name.starts_with("rivendell"))
                .map(|manifest| crate::model::DbtProject {
                    manifest: manifest.path().to_string_lossy().into_owned(),
                    refresh: crate::model::DbtRefresh::Manual,
                    schema_mapping: vec![],
                }),
            ..Default::default()
        })
        .collect();
    let mut tab = SavedTab::new(1, Some(profiles[0].id));
    tab.title = "Route overview".into();
    tab.sql = "-- A quick look at route performance\nSELECT\n    route,\n    COUNT(*) AS departures,\n    ROUND(AVG(fare), 2) AS avg_fare,\n    currency,\n    MAX(updated_at) AS updated_at\nFROM avia.flight_events\nWHERE departure_date >= '2026-09-01'\nGROUP BY route, currency\nORDER BY departures DESC;".into();
    Workspace {
        version: WORKSPACE_VERSION,
        settings: Settings::default(),
        assistant: AssistantWorkspace::default(),
        profiles: profiles.clone(),
        tabs: vec![tab, SavedTab::new(2, Some(profiles[1].id))],
        active_tab: 0,
        active_tabs: BTreeMap::new(),
        shared_catalogs,
        sign_ins: vec![],
        search_scope: Default::default(),
        layout: None,
    }
}

#[cfg(test)]
mod font_tests {
    use super::{SYSTEM_FONT_FAMILY, font_available};

    #[test]
    fn system_font_is_valid_even_when_not_enumerated() {
        let installed = vec!["Menlo".into()];
        assert!(font_available(SYSTEM_FONT_FAMILY, &installed));
        assert!(font_available("Menlo", &installed));
        assert!(!font_available("Missing font", &installed));
    }
}
