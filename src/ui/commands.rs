//! Commands without a default shortcut. The user can give each one a
//! shortcut in Settings. Each one does what its button or menu item does, on
//! the active query tab and its shown result. A command whose target is out
//! of view, under a dialog, Activity, or the maximized assistant, does
//! nothing, because a shortcut acts on what the window shows. A command that
//! cannot act on the state that shows, like Export results without results,
//! tells why in a [`command_notice`].

use super::*;
use crate::catalog::Scope;
use catalog_tree::Node;

/// The key of the notices of commands, so that a notice replaces the one
/// before it instead of a stack of them.
struct CommandNotice;

/// Tell why a command did nothing: `title` names what is missing, and
/// `detail` tells what to do.
pub(super) fn command_notice(
    title: &'static str,
    detail: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    use gpui_kit::component::notification::NotificationType;
    window.push_notification(
        toast::notice(
            NotificationType::Warning,
            "command-notice",
            title,
            Some(detail.into()),
        )
        .id::<CommandNotice>(),
        cx,
    );
}

/// Why a command cannot act on the current state: the title and the next
/// step of its notice. The Command Palette hides such a command from its
/// full list, and shows it dimmed with the title when a search finds it.
#[derive(Clone, Debug)]
pub(super) struct Unavailable {
    pub(super) title: &'static str,
    pub(super) detail: SharedString,
}

impl Unavailable {
    fn new(title: &'static str, detail: impl Into<SharedString>) -> Self {
        Self {
            title,
            detail: detail.into(),
        }
    }

    /// A command that needs rows of a result.
    fn no_rows(title: &'static str) -> Self {
        Self::new(title, "Run a query that returns rows first.")
    }

    pub(super) fn notify(&self, window: &mut Window, cx: &mut App) {
        command_notice(self.title, self.detail.clone(), window, cx);
    }
}

impl Qrow {
    /// Why the command `id` cannot act on the state that the window shows,
    /// or `None` when it can. A command whose target is out of view is not
    /// unavailable: it does nothing, as a shortcut acts on what shows.
    pub(super) fn command_unavailable(&self, id: &str, cx: &App) -> Option<Unavailable> {
        let tab = self.tabs.get(self.active)?;
        let result = tab.shown_result();
        let no_rows = || result.table.read(cx).delegate().columns.is_empty();
        let unavailable = match id {
            "run_query" | "run_and_export" if tab.busy => Unavailable::new(
                "A query is running",
                "Wait until it finishes, or cancel it first.",
            ),
            "cancel_query" if !tab.busy && tab.sign_in_wait.is_none() => Unavailable::new(
                "No query is running",
                "Cancel stops the query that runs in the active tab.",
            ),
            "export_results" if no_rows() => Unavailable::no_rows("No results to export"),
            // Like the Export button: a cursor drain reads only the live result.
            "export_results"
                if tab.live == Some(result.id)
                    && (tab.download.is_some()
                        || tab.cursor == crate::worker::Cursor::Draining) =>
            {
                Unavailable::new(
                    "An export is running",
                    "Wait until the export of these results finishes.",
                )
            }
            "transpose_result" if no_rows() => Unavailable::no_rows("No results to transpose"),
            "toggle_chart" if no_rows() => Unavailable::no_rows("No results to chart"),
            "inspect_cell" if no_rows() => Unavailable::no_rows("No cell to inspect"),
            "inspect_cell" if result.chart_open => Unavailable::new(
                "Chart view is open",
                "Switch back to the result table to inspect a cell.",
            ),
            "inspect_cell" if result.table.read(cx).delegate().selection.is_none() => {
                Unavailable::new(
                    "No cell selected",
                    "Select a cell in the result table first.",
                )
            }
            "copy_query" if result.sql.is_none() => Unavailable::new(
                "No query to copy",
                "Run a query first. Its result keeps the SQL that ran.",
            ),
            "pin_result" if !result.pinned && tab.pinned_results() >= MAX_PINNED_RESULTS => {
                Unavailable::new(
                    "Cannot pin more results",
                    format!(
                        "Unpin a result first. Up to {MAX_PINNED_RESULTS} results can be pinned."
                    ),
                )
            }
            "close_result" if !tab.can_close_result(result.id) => Unavailable::new(
                "Cannot close a running result",
                "Wait until the query finishes, or cancel it first.",
            ),
            "next_tab" | "previous_tab" if self.visible_tab_indices().len() < 2 => {
                Unavailable::new(
                    "No other query tabs",
                    "Open another query tab to switch between tabs.",
                )
            }
            "next_result_tab" | "previous_result_tab" if tab.results.len() < 2 => Unavailable::new(
                "No other result tabs",
                "Pin a result to keep it as a tab when the next query runs.",
            ),
            "refresh_metadata" if self.refresh_target(cx).is_none() => Unavailable::new(
                "No connection to refresh",
                "Choose a connection for the tab, or select a schema in Connections.",
            ),
            "new_conversation" if !self.settings.assistant.enabled => Unavailable::new(
                "The assistant is off",
                "Turn it on in Settings → Assistant.",
            ),
            _ => match shortcuts::command(id).map(|command| command.scope) {
                Some(shortcuts::Scope::Grid) if no_rows() => Unavailable::no_rows("No result rows"),
                Some(shortcuts::Scope::Tree)
                    if self.catalog.state.read(cx).selected_item().is_none() =>
                {
                    Unavailable::new(
                        "Nothing is selected in Connections",
                        "Select a connection, schema, table, or column first.",
                    )
                }
                _ => return None,
            },
        };
        Some(unavailable)
    }

    /// Show why the command `id` cannot act now. Return whether it cannot.
    pub(super) fn notify_unavailable(&self, id: &str, window: &mut Window, cx: &mut App) -> bool {
        match self.command_unavailable(id, cx) {
            Some(unavailable) => {
                unavailable.notify(window, cx);
                true
            }
            None => false,
        }
    }

    /// True when the query tab, its editor, and its results are in view.
    fn workspace_in_view(&self, cx: &App) -> bool {
        !self.dialog_open()
            && !self.assistant_covers_workspace(cx)
            && !self.activity.read(cx).is_open()
    }

    pub(super) fn cancel_query(
        &mut self,
        _: &CancelQuery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_in_view(cx) {
            return;
        }
        if self.notify_unavailable("cancel_query", window, cx) {
            return;
        }
        self.cancel(cx);
    }

    /// True when the keyboard focus is in the shown result (table or chart).
    pub(super) fn results_focused(&self, window: &Window, cx: &App) -> bool {
        let result = self.tabs[self.active].shown_result();
        let has_columns = !result.table.read(cx).delegate().columns.is_empty();
        if has_columns && result.chart_open {
            result
                .chart
                .as_ref()
                .is_some_and(|chart| chart.read(cx).focus_handle(cx).contains_focused(window, cx))
        } else {
            result
                .table
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
        }
    }

    /// Moves the focus to the shown result (chart or table) after it changed.
    /// A result without rows has no table, so the editor gets the focus.
    pub(super) fn focus_shown_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &self.tabs[self.active];
        let result = tab.shown_result();
        let table = result.table.clone();
        if table.read(cx).delegate().columns.is_empty() {
            tab.input.update(cx, |editor, cx| editor.focus(window, cx));
            return;
        }
        if result.chart_open
            && let Some(chart) = result.chart.clone()
        {
            chart.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            table.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    pub(super) fn export_results(
        &mut self,
        _: &ExportResults,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_in_view(cx) {
            return;
        }
        if self.notify_unavailable("export_results", window, cx) {
            return;
        }
        self.open_export(window, cx);
    }

    pub(super) fn rename_active_tab(
        &mut self,
        _: &RenameTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_in_view(cx) {
            return;
        }
        let tab = self.tabs[self.active].saved.id;
        self.open_tab_rename(tab, window, cx);
    }

    pub(super) fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        self.step_tab(1, window, cx);
    }

    pub(super) fn previous_tab(
        &mut self,
        _: &PreviousTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_tab(-1, window, cx);
    }

    /// Selects the query tab `step` places away in the tab strip, and wraps
    /// at its ends.
    fn step_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.workspace_in_view(cx) {
            return;
        }
        let visible = self.visible_tab_indices();
        let Some(position) = visible.iter().position(|index| *index == self.active) else {
            return;
        };
        if self.notify_unavailable("next_tab", window, cx) {
            return;
        }
        let next = (position as isize + step).rem_euclid(visible.len() as isize) as usize;
        if visible[next] != self.active {
            self.activate(visible[next], window, cx);
        }
    }

    pub(super) fn pin_result(
        &mut self,
        _: &PinResult,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_in_view(cx) {
            return;
        }
        let tab = &self.tabs[self.active];
        let (tab_id, result_id) = (tab.saved.id, tab.shown_result().id);
        if self.notify_unavailable("pin_result", window, cx) {
            return;
        }
        self.toggle_result_pin(tab_id, result_id, window, cx);
    }

    pub(super) fn close_shown_result(
        &mut self,
        _: &CloseResult,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_in_view(cx) {
            return;
        }
        let tab = &self.tabs[self.active];
        let (tab_id, result_id) = (tab.saved.id, tab.shown_result().id);
        if self.notify_unavailable("close_result", window, cx) {
            return;
        }
        let focused = self.results_focused(window, cx);
        self.close_result(tab_id, result_id, window, cx);
        if focused {
            self.focus_shown_result(window, cx);
        }
    }

    pub(super) fn next_result_tab(
        &mut self,
        _: &NextResultTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_result_tab(1, window, cx);
    }

    pub(super) fn previous_result_tab(
        &mut self,
        _: &PreviousResultTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.step_result_tab(-1, window, cx);
    }

    /// Shows the result tab `step` places away, like a click on it, and
    /// wraps at the ends of the result tabs.
    /// A focused table gives the focus to the table that replaces it.
    fn step_result_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.workspace_in_view(cx) {
            return;
        }
        if self.notify_unavailable("next_result_tab", window, cx) {
            return;
        }
        let focused = self.results_focused(window, cx);
        self.restore_results(cx);
        let tab = &mut self.tabs[self.active];
        let current = tab.shown_result().id;
        let Some(position) = tab.results.iter().position(|result| result.id == current) else {
            return;
        };
        let count = tab.results.len() as isize;
        let next = (position as isize + step).rem_euclid(count) as usize;
        tab.active_result = tab.results[next].id;
        tab.panel.user_select(Panel::Results);
        if focused {
            self.focus_shown_result(window, cx);
        }
        self.sync_cell_inspector(cx);
        cx.notify();
    }

    pub(super) fn copy_shown_query(
        &mut self,
        _: &CopyQuery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_in_view(cx) {
            return;
        }
        if self.notify_unavailable("copy_query", window, cx) {
            return;
        }
        let tab = &self.tabs[self.active];
        let (tab_id, result_id) = (tab.saved.id, tab.shown_result().id);
        self.copy_result_query(tab_id, result_id, cx);
    }

    /// Refreshes the selected schema or table of the connection tree, like
    /// Refresh metadata in its menu. Without such a selection, it refreshes
    /// the connection of the active tab.
    pub(super) fn refresh_metadata(
        &mut self,
        _: &RefreshMetadata,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog_open() || self.notify_unavailable("refresh_metadata", window, cx) {
            return;
        }
        if let Some((profile, scope)) = self.refresh_target(cx) {
            self.refresh_catalog(profile, scope, cx);
        }
    }

    /// What Refresh metadata refreshes: the selected schema or table of the
    /// connection tree, or else the connection of the active tab.
    fn refresh_target(&self, cx: &App) -> Option<(Uuid, Scope)> {
        let selected = self
            .catalog
            .state
            .read(cx)
            .selected_item()
            .and_then(|item| self.catalog.node(&item.id))
            .and_then(|node| match node {
                Node::Schema { profile, name, .. } => Some((*profile, Scope::Schema(name.clone()))),
                Node::Relation {
                    profile,
                    schema,
                    name,
                    ..
                } => Some((*profile, Scope::Relation(schema.clone(), name.clone()))),
                _ => None,
            });
        selected.or_else(|| {
            self.active_profile()
                .map(|profile| (profile, Scope::Connection))
        })
    }

    pub(super) fn new_conversation(
        &mut self,
        _: &NewConversation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog_open() {
            return;
        }
        if self.notify_unavailable("new_conversation", window, cx) {
            return;
        }
        if !self.assistant_state.open {
            self.toggle_assistant(window, cx);
        }
        self.create_assistant_conversation(window, cx);
    }

    pub(super) fn focus_editor(
        &mut self,
        _: &FocusEditor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_in_view(cx) {
            return;
        }
        self.tabs[self.active]
            .input
            .update(cx, |editor, cx| editor.focus(window, cx));
    }

    pub(super) fn focus_results(
        &mut self,
        _: &FocusResults,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace_in_view(cx) {
            return;
        }
        self.restore_results(cx);
        let tab = &mut self.tabs[self.active];
        tab.panel.user_select(Panel::Results);
        // Without rows, Results shows a message and no table to focus.
        let table = tab.shown_result().table.clone();
        if !table.read(cx).delegate().columns.is_empty() {
            table.read(cx).focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    /// Shows the connection tree if it is out of view, then focuses it.
    pub(super) fn focus_catalog(
        &mut self,
        _: &FocusCatalog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog_open() || self.activity.read(cx).is_open() {
            return;
        }
        if !self.sidebar
            || self.sidebar_panel != SidebarPanel::Connections
            || self.assistant_covers_workspace(cx)
        {
            self.show_sidebar_panel(SidebarPanel::Connections, window, cx);
        }
        let focus = self.catalog.state.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn check_for_updates_now(
        &mut self,
        _: &CheckForUpdates,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.check_for_updates(true, window, cx);
    }
}
