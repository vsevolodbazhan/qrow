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

/// The notice of a command that cannot start while a query of the active
/// tab runs.
pub(super) fn running_notice(window: &mut Window, cx: &mut App) {
    command_notice(
        "A query is running",
        "Wait until it finishes, or cancel it first.",
        window,
        cx,
    );
}

/// The notice of a command that needs rows of a result.
pub(super) fn no_rows_notice(title: &'static str, window: &mut Window, cx: &mut App) {
    command_notice(title, "Run a query that returns rows first.", window, cx);
}

impl Qrow {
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
        let tab = &self.tabs[self.active];
        if !tab.busy && tab.sign_in_wait.is_none() {
            command_notice(
                "No query is running",
                "Cancel stops the query that runs in the active tab.",
                window,
                cx,
            );
            return;
        }
        self.cancel(cx);
    }

    /// True when the keyboard focus is in the table of the shown result.
    fn results_focused(&self, window: &Window, cx: &App) -> bool {
        self.tabs[self.active]
            .shown_result()
            .table
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
    }

    /// Moves the focus to the table of the shown result after it changed.
    /// A result without rows has no table, so the editor gets the focus.
    fn focus_shown_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &self.tabs[self.active];
        let table = tab.shown_result().table.clone();
        if table.read(cx).delegate().columns.is_empty() {
            tab.input.update(cx, |editor, cx| editor.focus(window, cx));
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
        let tab = &self.tabs[self.active];
        let result = tab.shown_result();
        if result.table.read(cx).delegate().columns.is_empty() {
            no_rows_notice("No results to export", window, cx);
            return;
        }
        // Like the Export button: a cursor drain reads only the live result.
        let draining = tab.live == Some(result.id)
            && (tab.download.is_some() || tab.cursor == crate::worker::Cursor::Draining);
        if draining {
            command_notice(
                "An export is running",
                "Wait until the export of these results finishes.",
                window,
                cx,
            );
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
        if visible.len() < 2 {
            command_notice(
                "No other query tabs",
                "Open another query tab to switch between tabs.",
                window,
                cx,
            );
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
        if !tab.shown_result().pinned && tab.pinned_results() >= MAX_PINNED_RESULTS {
            command_notice(
                "Cannot pin more results",
                format!("Unpin a result first. Up to {MAX_PINNED_RESULTS} results can be pinned."),
                window,
                cx,
            );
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
        if !tab.can_close_result(result_id) {
            command_notice(
                "Cannot close a running result",
                "Wait until the query finishes, or cancel it first.",
                window,
                cx,
            );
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
        if self.tabs[self.active].results.len() < 2 {
            command_notice(
                "No other result tabs",
                "Pin a result to keep it as a tab when the next query runs.",
                window,
                cx,
            );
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
        let tab = &self.tabs[self.active];
        if tab.shown_result().sql.is_none() {
            command_notice(
                "No query to copy",
                "Run a query first. Its result keeps the SQL that ran.",
                window,
                cx,
            );
            return;
        }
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
        if self.dialog_open() {
            return;
        }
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
        let target = selected.or_else(|| {
            self.active_profile()
                .map(|profile| (profile, Scope::Connection))
        });
        match target {
            Some((profile, scope)) => self.refresh_catalog(profile, scope, cx),
            None => command_notice(
                "No connection to refresh",
                "Choose a connection for the tab, or select a schema in Connections.",
                window,
                cx,
            ),
        }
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
        if !self.settings.assistant.enabled {
            command_notice(
                "The assistant is off",
                "Turn it on in Settings → Assistant.",
                window,
                cx,
            );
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
