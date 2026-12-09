//! The autocomplete popup of the SQL editor. Tab after a name opens it with the schemas, tables, views, and columns that fit the
//! cursor, from the cached metadata of the tab's connection. [`crate::completion`] finds the
//! suggestions; this module owns the popup, its keys, and the reads that it
//! asks the catalog worker for.

use super::dbt::{DbtLookup, summary};
use super::status_dot::DotStatus;
use super::toast::{self, NotificationType, SHOW_ACTIVITY};
use super::{Qrow, text_width};
use crate::catalog::Scope;
use crate::completion::{self, Completion, Item, ItemKind, Need, Request};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{
    Enter, Escape, IndentInline, MoveDown, MovePageDown, MovePageUp, MoveUp,
};
use gpui_kit::component::text::{TextView, TextViewState, TextViewStyle};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;
use uuid::Uuid;

/// How long typing pauses before automatic completion opens after a dot.
const AUTO_COMPLETE_DOT_DELAY: Duration = Duration::from_millis(400);
/// How long typing pauses before automatic completion opens after a partial name or keyword.
const AUTO_COMPLETE_WORD_DELAY: Duration = Duration::from_millis(800);
/// Minimum character count of an unqualified prefix for automatic completion on pause.
const AUTO_COMPLETE_MIN_PREFIX_CHARS: usize = 2;

/// The most rows that the list shows without scrolling.
const MAX_ROWS: usize = 8;
const ROW_HEIGHT: f32 = 26.;
const MIN_WIDTH: f32 = 320.;
const MAX_WIDTH: f32 = 440.;
const DETAILS_WIDTH: f32 = 260.;
/// The longest description in the details box, in characters: about four
/// lines. The box shows the start of the first paragraph.
pub(super) const DESCRIPTION_CHARS: usize = 140;
/// The tallest description in the details box, in pixels, for Markdown with
/// content of any height, like an image.
const DESCRIPTION_HEIGHT: f32 = 120.;
/// The padding of the popup and of a row, the icon, and the gaps of a row.
const ROW_CHROME: f32 = 4. * 2. + 8. * 2. + 14. + 8. + 2.;
const GAP: f32 = 8.;
/// The least room for a cut kind or type, about five characters and an
/// ellipsis. With less room, the row hides it.
const MIN_LABEL: f32 = 48.;
/// The space around a footer button: above, below, and to the right.
const FOOTER_INSET: f32 = 6.;
const FOOTER_BUTTON_HEIGHT: f32 = 20.;
const FOOTER_BUTTON_PADDING: f32 = 6.;
const FOOTER_BUTTON_GAP: f32 = 4.;

/// Why the popup changes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Trigger {
    /// The user asked for suggestions.
    Open,
    /// The user paused after an edit and automatic suggestions opened.
    Auto,
    /// The text or the cursor of the editor changed.
    Edit,
    /// The cached metadata changed.
    Metadata,
}

/// A pending pause-triggered autocomplete timer bound to one editor revision and cursor.
pub(super) struct AutoCompletionPending {
    tab: Uuid,
    text_revision: u64,
    cursor: usize,
    _task: Task<()>,
}

/// Cache key for the measured popup layout.
#[derive(Clone, PartialEq)]
struct LayoutKey {
    editor_font: SharedString,
    ui_font: SharedString,
    ui_scale: u32,
    min_width: Pixels,
}

/// The open popup.
pub(super) struct CompletionPopup {
    tab: Uuid,
    profile: Uuid,
    text_revision: u64,
    cursor: usize,
    request: Request,
    completion: Rc<Completion>,
    /// Whether the connection reads metadata at all.
    browses: bool,
    /// Whether the window holds the cache of the connection.
    loaded: bool,
    /// Whether Qrow ever read the schema list of the connection.
    read: bool,
    /// Whether the popup opened automatically after a typing pause rather than
    /// from an explicit Tab request.
    auto_opened: bool,
    selected: usize,
    scroll: UniformListScrollHandle,
    /// The reads that this popup started, so that it starts each once.
    requested: HashSet<Need>,
    /// The parsed Markdown of the description in the details box.
    description: RefCell<Option<Description>>,
    /// The widest list since the popup opened at this name. Typing that
    /// filters out the longest names does not make the list narrower, so
    /// the details box beside it stays in place.
    width: Cell<Pixels>,
    /// Cached row widths and truncation layout for the current completion list.
    layout: RefCell<Option<(LayoutKey, Rc<Layout>)>>,
}

/// The Markdown state of a description, kept while its text stays the same.
pub(super) struct Description {
    text: String,
    state: Entity<TextViewState>,
    _parsed: Subscription,
}

impl CompletionPopup {
    /// The query tab of the popup.
    pub(super) fn tab(&self) -> Uuid {
        self.tab
    }
}

/// The ID of the toast that replaces a list without names. A new toast
/// replaces the last one, so repeated Tab presses do not stack toasts.
struct CompletionToast;

/// What the popup shows when it has no suggestions.
enum Body {
    Items,
    Loading(Vec<Text>),
    /// A read failed. `name` is the schema or the table, or none for the
    /// schemas of the connection. Activity has the error.
    Failed {
        name: Option<String>,
    },
    /// The connection has no cached metadata.
    NotRead,
    /// The connection does not read metadata.
    Off,
    NoSuggestions,
    /// The list after `schema.` for a schema without tables or views.
    EmptySchema(String),
}

/// A part of a message: plain text or a name in code font.
#[derive(Clone)]
enum Text {
    Plain(String),
    Code(String),
}

/// The measured layout of the list.
struct Layout {
    width: Pixels,
    /// How each row shows its kind or type at the right.
    labels: Vec<RowLabel>,
    /// Whether the list cuts each name.
    cut: Vec<bool>,
}

/// How a row shows its kind or type, and its alias tag, at the right.
#[derive(Clone, Copy, Debug, PartialEq)]
enum RowLabel {
    Full,
    /// Cut with an ellipsis to this width.
    Cut(Pixels),
    /// Not enough room beside the name, even for the start of the label.
    Hidden,
}

impl RowLabel {
    /// Whether the details box shows the label of the selected row.
    fn short(self) -> bool {
        self != Self::Full
    }
}

impl Qrow {
    /// Refresh or Retry of the open popup, or the popup when it is closed.
    fn refresh_completion(&mut self, cx: &mut Context<Self>) {
        let tab = self.tabs[self.active].saved.id;
        if let Some(popup) = self.completion.as_mut().filter(|popup| popup.tab == tab) {
            popup.auto_opened = false;
        }
        if let Some(popup) = self.completion.as_ref().filter(|popup| popup.tab == tab) {
            let profile = popup.profile;
            let scopes = self.completion_retry_scopes(popup);
            if !scopes.is_empty() {
                for scope in scopes {
                    self.read_for_completion(profile, scope, cx);
                }
                self.update_completion(Trigger::Metadata, cx);
                return;
            }
        }
        self.update_completion(Trigger::Open, cx);
    }

    /// The reads that Refresh or Retry starts: the stale schemas of the
    /// list, the failed reads, or the whole connection when it was never
    /// read. Reads in progress are left out.
    fn completion_retry_scopes(&self, popup: &CompletionPopup) -> Vec<Scope> {
        let scopes: Vec<Scope> = if !popup.read {
            vec![Scope::Connection]
        } else if !popup.completion.errors.is_empty() {
            popup
                .completion
                .errors
                .iter()
                .map(|(need, _)| need_scope(need))
                .collect()
        } else {
            popup
                .completion
                .stale
                .iter()
                .map(|schema| Scope::Schema(schema.clone()))
                .collect()
        };
        scopes
            .into_iter()
            .filter(|scope| !self.catalog.reads(popup.profile, scope))
            .collect()
    }

    /// Reads `scope` for the list. The worker reports the read on a later
    /// tick, so until its next report the read counts as running.
    fn read_for_completion(&mut self, profile: Uuid, scope: Scope, cx: &mut Context<Self>) {
        self.completion_reads
            .insert(profile, self.catalog.idle_reports(profile));
        self.refresh_catalog(profile, scope, cx);
    }

    /// Whether a read that the list started has not reported yet.
    fn completion_waits(&self, profile: Uuid) -> bool {
        self.completion_reads
            .get(&profile)
            .is_some_and(|reports| *reports == self.catalog.idle_reports(profile))
    }

    /// Finds the suggestions for the cursor of the active tab again.
    pub(super) fn update_completion(&mut self, trigger: Trigger, cx: &mut Context<Self>) {
        self.update_completion_inner(trigger, None, cx);
    }

    fn update_completion_inner(
        &mut self,
        trigger: Trigger,
        precomputed: Option<Request>,
        cx: &mut Context<Self>,
    ) {
        let tab = &self.tabs[self.active];
        let tab_id = tab.saved.id;
        if !matches!(trigger, Trigger::Open | Trigger::Auto)
            && self
                .completion
                .as_ref()
                .is_none_or(|popup| popup.tab != tab_id)
        {
            self.close_completion(cx);
            return;
        }
        let (text_revision, cursor, selection_empty) = {
            let editor = tab.input.read(cx);
            (
                editor.text_revision(),
                editor.cursor(),
                editor.selected_range().is_empty(),
            )
        };
        // The editor notifies also when nothing that the popup follows
        // changed, for example when the caret blinks. Skip flattening and
        // lexing the SQL completely in that case.
        if trigger == Trigger::Edit
            && selection_empty
            && self.completion.as_ref().is_some_and(|popup| {
                popup.tab == tab_id
                    && popup.text_revision == text_revision
                    && popup.cursor == cursor
            })
        {
            return;
        }
        let Some(profile) = tab
            .saved
            .profile
            .and_then(|id| self.profiles.iter().find(|profile| profile.id == id))
            .cloned()
        else {
            self.close_completion(cx);
            return;
        };
        let Some(request) =
            precomputed.or_else(|| self.completion_request(profile.database_type, cx))
        else {
            self.close_completion(cx);
            return;
        };
        let previous = self.completion.take().filter(|popup| popup.tab == tab_id);
        // The editor notifies also when nothing that the popup follows
        // changed, for example when the caret blinks.
        if trigger == Trigger::Edit
            && previous
                .as_ref()
                .is_some_and(|popup| popup.request == request)
        {
            if let Some(mut popup) = previous {
                popup.text_revision = text_revision;
                popup.cursor = cursor;
                self.completion = Some(popup);
            }
            return;
        }
        // The popup follows one name. Typing past it, or moving the cursor
        // to another name, closes it.
        if trigger == Trigger::Edit
            && previous
                .as_ref()
                .is_none_or(|popup| popup.request.start != request.start)
        {
            cx.notify();
            return;
        }
        let browses = profile.catalog.browses();
        if browses {
            self.ensure_catalog(profile.id);
        }
        let catalog = self.catalog.catalog(profile.id).filter(|_| browses);
        let loaded = catalog.is_some();
        let read = catalog.is_some_and(|catalog| catalog.fetched_at.is_some());
        let settings = crate::model::effective_catalog(&profile, &self.shared_catalogs);
        let completion = completion::complete(
            catalog,
            &request,
            profile.default_schema(),
            &settings,
            crate::catalog::now(),
            profile.database_type,
            self.settings.sql_style().keyword_case,
        );
        let auto_opened = match trigger {
            Trigger::Auto => true,
            Trigger::Open => false,
            Trigger::Edit | Trigger::Metadata => {
                previous.as_ref().is_some_and(|popup| popup.auto_opened)
            }
        };
        if auto_opened && !should_auto_open(&request, &completion) {
            if trigger != Trigger::Auto {
                cx.notify();
            }
            return;
        }
        if trigger == Trigger::Edit
            && !auto_opened
            && completion.items.is_empty()
            && completion.missing.is_empty()
            && completion.empty_schema.is_none()
        {
            cx.notify();
            return;
        }
        let mut requested = previous
            .as_ref()
            .map(|popup| popup.requested.clone())
            .unwrap_or_default();
        // A request by the user can read what the list needs, like Run can
        // open a session. Pause-triggered suggestions stay strictly cache-only.
        // A read that failed waits for Retry or for the next Tab.
        // The first read of a connection waits for Refresh. Tab reads it
        // again only after a failed read.
        // A connection with Refresh off reads nothing. Its list only says so.
        if !auto_opened {
            for need in completion.missing.iter().filter(|_| browses) {
                let failed = completion.errors.iter().any(|(failed, _)| failed == need);
                if requested.contains(need)
                    || (*need == Need::Schemas && !(trigger == Trigger::Open && failed))
                    || (trigger != Trigger::Open && failed)
                {
                    continue;
                }
                requested.insert(need.clone());
                self.read_for_completion(profile.id, need_scope(need), cx);
            }
        }
        let description = previous.as_ref().and_then(|popup| popup.description.take());
        let width = previous
            .as_ref()
            .filter(|popup| popup.request.start == request.start)
            .map_or(px(0.), |popup| popup.width.get());
        let same_list = previous.as_ref().is_some_and(|popup| {
            popup.request.prefix == request.prefix && popup.request.place == request.place
        });
        let (selected, scroll) = match previous {
            Some(popup) if same_list => (
                popup.selected.min(completion.items.len().saturating_sub(1)),
                popup.scroll,
            ),
            Some(popup) => (0, popup.scroll),
            None => (0, UniformListScrollHandle::new()),
        };
        if !same_list {
            scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.completion = Some(CompletionPopup {
            tab: tab_id,
            profile: profile.id,
            text_revision,
            cursor,
            request,
            completion: Rc::new(completion),
            browses,
            loaded,
            read,
            auto_opened,
            selected,
            scroll,
            requested,
            description: RefCell::new(description),
            width: Cell::new(width),
            layout: RefCell::new(None),
        });
        cx.notify();
    }

    /// The request at the cursor of the active tab. The statements of the
    /// editor text stay between calls, so that a call reads only the SQL
    /// that changed since the last call, up to the statement at the cursor.
    fn completion_request(
        &mut self,
        database_type: crate::model::DatabaseType,
        cx: &App,
    ) -> Option<Request> {
        let tab = &self.tabs[self.active];
        let input = tab.input.read(cx);
        let statements = match &mut self.completion_statements {
            Some((id, statements))
                if *id == tab.saved.id && statements.database_type() == database_type =>
            {
                statements
            }
            slot => {
                &mut slot
                    .insert((tab.saved.id, completion::Statements::new(database_type)))
                    .1
            }
        };
        statements.request(&input.value(), input.cursor())
    }

    /// Loads the metadata cache of the tab's connection, so that the first
    /// Tab finds names at once. Reads only the file on this computer, and
    /// only while Autocomplete is on: with it off, the first Tab after it
    /// turns on loads the cache.
    pub(super) fn preload_completion(&mut self, tab: Uuid) {
        if !self.settings.editor_autocomplete {
            return;
        }
        let profile = self
            .tabs
            .iter()
            .find(|candidate| candidate.saved.id == tab)
            .and_then(|tab| tab.saved.profile)
            .and_then(|id| self.profiles.iter().find(|profile| profile.id == id))
            .filter(|profile| profile.catalog.browses())
            .map(|profile| profile.id);
        if let Some(profile) = profile
            && self.catalog.catalog(profile).is_none()
        {
            self.ensure_catalog(profile);
        }
    }

    pub(super) fn cancel_auto_completion(&mut self) {
        self.completion_auto_pending = None;
        self.completion_pending_edit_rearm = None;
    }

    /// Marks the programmatic edit at `(tab, text_revision)` so its change
    /// event does not arm pause-triggered autocomplete.
    pub(super) fn suppress_auto_completion(&mut self, tab: Uuid, text_revision: u64) {
        self.completion_auto_suppressed = Some((tab, text_revision));
        self.cancel_auto_completion();
    }

    /// Records a SQL editor text change and arms pause-triggered autocomplete
    /// when the edit came from the user.
    pub(super) fn note_completion_edit(
        &mut self,
        tab_id: Uuid,
        assistant_edit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.saved.id == tab_id) else {
            return;
        };
        let text_revision = tab.input.read(cx).text_revision();
        if assistant_edit || self.completion_auto_suppressed == Some((tab_id, text_revision)) {
            if self.completion_auto_suppressed == Some((tab_id, text_revision)) {
                self.completion_auto_suppressed = None;
            }
            self.cancel_auto_completion();
            return;
        }
        if self.active_completion().is_none() {
            self.completion_pending_edit_rearm = None;
            self.schedule_auto_completion(tab_id, window, cx);
        } else {
            self.completion_auto_pending = None;
            self.completion_pending_edit_rearm = Some((tab_id, text_revision));
        }
    }

    /// Follows editor text and cursor updates for open and pending completion.
    pub(super) fn handle_completion_observe(
        &mut self,
        tab_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .completion
            .as_ref()
            .is_some_and(|popup| popup.tab() == tab_id)
        {
            self.update_completion(Trigger::Edit, cx);
            let pending_rearm = self.completion_pending_edit_rearm.take();
            if self.active_completion().is_none()
                && let Some(tab) = self
                    .tabs
                    .get(self.active)
                    .filter(|tab| tab.saved.id == tab_id)
            {
                let text_revision = tab.input.read(cx).text_revision();
                if pending_rearm == Some((tab_id, text_revision)) {
                    self.schedule_auto_completion(tab_id, window, cx);
                }
            }
            return;
        }
        if let Some(pending) = &self.completion_auto_pending
            && pending.tab == tab_id
        {
            let still_same = self
                .tabs
                .get(self.active)
                .filter(|tab| tab.saved.id == tab_id)
                .is_some_and(|tab| {
                    let editor = tab.input.read(cx);
                    editor.text_revision() == pending.text_revision
                        && editor.cursor() == pending.cursor
                        && editor.selected_range().is_empty()
                });
            if !still_same {
                self.cancel_auto_completion();
            }
        }
        if self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.saved.id == tab_id)
        {
            self.preload_completion(tab_id);
        }
    }

    fn schedule_auto_completion(
        &mut self,
        tab_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_auto_completion();
        if !self.settings.editor_autocomplete || !self.settings.editor_autocomplete_on_pause {
            return;
        }
        let Some(tab) = self
            .tabs
            .get(self.active)
            .filter(|tab| tab.saved.id == tab_id)
        else {
            return;
        };
        if !tab.input.focus_handle(cx).is_focused(window) {
            return;
        }
        let (text_revision, cursor, selection_empty) = {
            let editor = tab.input.read(cx);
            (
                editor.text_revision(),
                editor.cursor(),
                editor.selected_range().is_empty(),
            )
        };
        if !selection_empty {
            return;
        }
        let Some(request) = self.auto_completion_fits(cx) else {
            return;
        };
        let delay = auto_completion_delay(&request);
        let task = cx.spawn_in(window, async move |weak, cx| {
            cx.background_executor().timer(delay).await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.fire_auto_completion(tab_id, text_revision, cursor, window, cx);
            });
        });
        self.completion_auto_pending = Some(AutoCompletionPending {
            tab: tab_id,
            text_revision,
            cursor,
            _task: task,
        });
    }

    fn fire_auto_completion(
        &mut self,
        tab_id: Uuid,
        text_revision: u64,
        cursor: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let matches_pending = self
            .completion_auto_pending
            .as_ref()
            .is_some_and(|pending| {
                pending.tab == tab_id
                    && pending.text_revision == text_revision
                    && pending.cursor == cursor
            });
        if !matches_pending {
            return;
        }
        self.completion_auto_pending = None;
        if !self.settings.editor_autocomplete
            || !self.settings.editor_autocomplete_on_pause
            || self.active_completion().is_some()
            || self.form.is_some()
            || self.tab_form.is_some()
            || self.result_form.is_some()
            || self.palette.is_some()
        {
            return;
        }
        let Some(tab) = self
            .tabs
            .get(self.active)
            .filter(|tab| tab.saved.id == tab_id)
        else {
            return;
        };
        if !tab.input.focus_handle(cx).is_focused(window) {
            return;
        }
        {
            let editor = tab.input.read(cx);
            if editor.text_revision() != text_revision
                || editor.cursor() != cursor
                || !editor.selected_range().is_empty()
            {
                return;
            }
        }
        let Some(request) = self.auto_completion_fits(cx) else {
            return;
        };
        self.update_completion_inner(Trigger::Auto, Some(request), cx);
    }

    /// Whether the cursor position is eligible for pause-triggered completion:
    /// after a dot, or after a partial identifier/keyword with no selection.
    fn auto_completion_fits(&mut self, cx: &App) -> Option<Request> {
        let tab = &self.tabs[self.active];
        if !tab.input.read(cx).selected_range().is_empty() {
            return None;
        }
        let profile = tab
            .saved
            .profile
            .and_then(|id| self.profiles.iter().find(|profile| profile.id == id))?;
        let database_type = profile.database_type;
        self.completion_request(database_type, cx)
            .filter(auto_completion_eligible)
    }

    pub(super) fn close_completion(&mut self, cx: &mut Context<Self>) {
        self.cancel_auto_completion();
        if self.completion.take().is_some() {
            cx.notify();
        }
    }

    /// The popup of the active tab.
    /// Whether the popup of the active tab is open.
    pub(super) fn active_completion_open(&self) -> bool {
        self.active_completion().is_some()
    }

    fn active_completion(&self) -> Option<&CompletionPopup> {
        let tab = self.tabs.get(self.active)?.saved.id;
        self.completion.as_ref().filter(|popup| popup.tab == tab)
    }

    fn move_completion(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(popup) = self.completion.as_mut() else {
            return false;
        };
        let count = popup.completion.items.len();
        if count == 0 {
            return false;
        }
        let selected = popup.selected as isize + delta;
        popup.selected = if delta.abs() == 1 {
            selected.rem_euclid(count as isize) as usize
        } else {
            selected.clamp(0, count as isize - 1) as usize
        };
        popup
            .scroll
            .scroll_to_item(popup.selected, ScrollStrategy::Nearest);
        cx.notify();
        true
    }

    /// Inserts the suggestion at `index` in place of the name at the cursor.
    fn accept_completion(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = self.completion.take() else {
            return;
        };
        let Some(item) = popup.completion.items.get(index) else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.saved.id == popup.tab) else {
            return;
        };
        let replace = popup.request.replace.clone();
        let insert = item.insert.clone();
        let tab_id = popup.tab;
        let input = tab.input.clone();
        input.update(cx, |state, cx| {
            state.set_selected_range(replace, cx);
            state.replace(insert, window, cx);
            state.focus(window, cx);
        });
        let text_revision = input.read(cx).text_revision();
        self.suppress_auto_completion(tab_id, text_revision);
        cx.notify();
    }

    /// Attaches the keys of the popup to the editor container. They run
    /// before the editor, and only while the popup is open.
    pub(super) fn completion_keys(
        &self,
        element: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        element
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if this.active_completion().is_some() && this.move_completion(-1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if this.active_completion().is_some() && this.move_completion(1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MovePageUp, _, cx| {
                if this.active_completion().is_some()
                    && this.move_completion(-(MAX_ROWS as isize), cx)
                {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MovePageDown, _, cx| {
                if this.active_completion().is_some() && this.move_completion(MAX_ROWS as isize, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, action: &Enter, window, cx| {
                if Enter::is_primary(action) {
                    this.accept_selected(window, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                this.tab_completion(window, cx);
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.active_completion().is_some() {
                    this.close_completion(cx);
                    cx.stop_propagation();
                } else {
                    this.cancel_auto_completion();
                }
            }))
    }

    /// Tab: inserts the selected name, runs Refresh or Retry of an open
    /// list without names, or opens the list after a name. Elsewhere, and
    /// when no name fits, Tab indents as before.
    fn tab_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_auto_completion();
        if !self.settings.editor_autocomplete {
            return;
        }
        if let Some(popup) = self.active_completion() {
            if !popup.completion.items.is_empty() {
                self.accept_selected(window, cx);
            } else if !self.completion_retry_scopes(popup).is_empty() {
                self.refresh_completion(cx);
                cx.stop_propagation();
            }
            return;
        }
        let Some(request) = self.completion_fits(cx) else {
            return;
        };
        self.update_completion_inner(Trigger::Open, Some(request), cx);
        // Tab opens only a list with names, or with a read for them,
        // including the first load of the cache and the Refresh of a
        // connection that Qrow never read. A connection with Refresh off
        // shows how to turn it on.
        let useful = self.active_completion().is_some_and(|popup| {
            !popup.completion.items.is_empty()
                || popup.completion.empty_schema.is_some()
                || (!popup.browses && !popup.completion.missing.is_empty())
                || (popup.browses
                    && (!popup.loaded
                        || (!popup.read && !popup.completion.missing.is_empty())
                        || (popup.read && !popup.completion.missing.is_empty())))
        });
        if useful {
            cx.stop_propagation();
        } else {
            self.close_completion(cx);
        }
    }

    /// Whether the cursor of the active tab follows a name, a dot, `FROM `,
    /// or a word or sign that a column follows (`WHERE `, `, `), with
    /// nothing selected, not in the indent of its line, and not right
    /// before a name, in a tab with a connection. A connection with
    /// Refresh off fits too, so that Tab tells how to get suggestions.
    fn completion_fits(&mut self, cx: &App) -> Option<Request> {
        let tab = &self.tabs[self.active];
        if !tab.input.read(cx).selected_range().is_empty() {
            return None;
        }
        let profile = tab
            .saved
            .profile
            .and_then(|id| self.profiles.iter().find(|profile| profile.id == id))?;
        let database_type = profile.database_type;
        self.completion_request(database_type, cx)
            .filter(|request| {
                !request.indents
                    && (!request.prefix.is_empty()
                        || request.column_start
                        || matches!(
                            request.place,
                            completion::Place::Qualified { .. } | completion::Place::Relation
                        ))
            })
    }

    /// Closes a list that has no names and only reports a problem, and shows
    /// the problem in a toast: a failed read with Retry and Show activity,
    /// or a connection without cached metadata with Refresh.
    fn completion_toast(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = self.active_completion() else {
            return;
        };
        let profile = popup.profile;
        let scopes = self.completion_retry_scopes(popup);
        let owner = cx.entity().downgrade();
        let retry = |id: &'static str, label: &'static str| {
            let owner = owner.clone();
            let scopes = scopes.clone();
            toast::ToastAction {
                id,
                label,
                primary: false,
                on_click: Rc::new(move |window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        this.retry_completion(profile, &scopes, window, cx);
                    });
                }),
            }
        };
        let show_activity = toast::show_activity("sql-completion-activity", owner.clone(), profile);
        let can_retry = !scopes.is_empty();
        // The toast says what failed in our words. The error of the
        // database or the system is in Activity.
        let (kind, title, name, detail, actions) = match self.completion_body(popup) {
            Body::Failed { name } => (
                NotificationType::Error,
                match name {
                    Some(_) => "Could not load metadata for",
                    None => "Could not load metadata",
                },
                name,
                None,
                can_retry
                    .then(|| retry("sql-completion-retry", "Retry"))
                    .into_iter()
                    .chain([show_activity])
                    .collect(),
            ),
            Body::NotRead => (
                NotificationType::Info,
                "No cached metadata",
                None,
                Some("Refresh the schemas of this connection to get suggestions."),
                can_retry
                    .then(|| retry("sql-completion-refresh", "Refresh"))
                    .into_iter()
                    .collect(),
            ),
            Body::Off => (
                NotificationType::Info,
                "No cached metadata",
                None,
                Some("Turn on metadata refresh in the connection settings."),
                Vec::new(),
            ),
            _ => return,
        };
        self.close_completion(cx);
        let name = name.map(|text| toast::CodeName {
            text: text.into(),
            font: self.settings.editor_font_family.clone().into(),
        });
        let toast = toast::notice_with_actions(
            kind,
            "sql-completion-toast",
            title,
            name,
            detail.map(SharedString::from),
            actions,
        );
        window.push_notification(toast.id::<CompletionToast>().autohide(true), cx);
    }

    /// Retry or Refresh of a toast: reads `scopes` again and, when the
    /// cursor still follows a name, shows the list at the cursor again.
    fn retry_completion(
        &mut self,
        profile: Uuid,
        scopes: &[Scope],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The list at the cursor reads again what failed. Read here only
        // what it does not read, so one click starts each read once.
        let mut started: Vec<Scope> = Vec::new();
        let tab = &self.tabs[self.active];
        if tab.saved.profile == Some(profile) && self.settings.editor_autocomplete {
            let input = tab.input.clone();
            input.update(cx, |input, cx| input.focus(window, cx));
            if let Some(request) = self.completion_fits(cx) {
                self.update_completion_inner(Trigger::Open, Some(request), cx);
                started = self
                    .active_completion()
                    .filter(|popup| popup.profile == profile)
                    .map(|popup| popup.requested.iter().map(need_scope).collect())
                    .unwrap_or_default();
            }
        }
        for scope in scopes {
            if !started.contains(scope) && !self.catalog.reads(profile, scope) {
                self.read_for_completion(profile, scope.clone(), cx);
            }
        }
    }

    fn accept_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self
            .active_completion()
            .filter(|popup| !popup.completion.items.is_empty())
            .map(|popup| popup.selected)
        else {
            return;
        };
        self.accept_completion(selected, window, cx);
        cx.stop_propagation();
    }

    /// The popup at the cursor of the active editor, when it is open.
    pub(super) fn completion_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let popup = self.active_completion()?;
        if matches!(
            self.completion_body(popup),
            Body::Failed { .. } | Body::NotRead | Body::Off
        ) {
            cx.defer_in(window, |this, window, cx| this.completion_toast(window, cx));
            return None;
        }
        let editor = &self.tabs[self.active].input;
        if !editor.focus_handle(cx).is_focused(window) {
            return None;
        }
        let input = editor.read(cx);
        let input_bounds = input.input_bounds();
        let (cursor, _) = input.cursor_layout()?;
        // The cursor of the last layout, in window coordinates.
        if !input_bounds.contains(&(cursor.origin + input.scroll_offset())) {
            return None;
        }
        // The start of the name, in window coordinates. The popup follows
        // one name, so typing changes only the text after this point. The
        // last layout of the editor places it correctly also in the frame
        // of a keystroke, before the editor lays out the new text. The
        // cursor of that layout is one keystroke behind the text. When a
        // long name scrolls its start out of view, the list stays at the
        // left edge of the editor.
        let start = popup.request.replace.start;
        let name = input.range_to_bounds(&(start..start))?;
        let layout = self.completion_layout(popup, window, cx);
        // Names in the list start under the name in the editor.
        // The border, the padding of the popup and of a row, the icon, and
        // the gap before the name.
        let name_inset = self.ui_px(1. + 4. + 8. + 14. + GAP);
        let mut position = point(name.origin.x - name_inset, name.bottom() + self.ui_px(4.));
        let margin = px(8.);
        let window_right = window.viewport_size().width - margin;
        let right = input_bounds.right().min(window_right) - layout.width;
        position.x = position.x.min(right).max(input_bounds.left());
        let details = self.completion_details(popup, &layout, window, cx);
        // The box goes below the list when it does not fit at its right,
        // so the list does not move away from the typed name.
        let beside = position.x + layout.width + self.ui_px(4. + DETAILS_WIDTH) <= window_right;
        Some(
            deferred(
                anchored()
                    .position(position)
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        div()
                            .flex()
                            .when(beside, |group| group.flex_row())
                            .when(!beside, |group| group.flex_col())
                            .items_start()
                            .gap(self.ui_px(4.))
                            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                this.close_completion(cx);
                            }))
                            .child(self.completion_list(popup, &layout, window, cx))
                            .children(details),
                    ),
            )
            .with_priority(gpui_kit::base::POPUP_PRIORITY)
            .into_any_element(),
        )
    }

    fn completion_font(&self, _: &App) -> Font {
        Font {
            weight: FontWeight::BOLD,
            ..font(self.settings.editor_font_family.clone())
        }
    }

    /// The width of the list, and how each row shows its label. The list
    /// grows to fit the longest name and its label. In a row that does not
    /// fit, the name keeps its room: the label is cut, or hidden when less
    /// than `MIN_LABEL` is left, and then the name is cut.
    fn completion_layout(
        &self,
        popup: &CompletionPopup,
        window: &mut Window,
        cx: &App,
    ) -> Rc<Layout> {
        let key = LayoutKey {
            editor_font: self.settings.editor_font_family.clone().into(),
            ui_font: cx.theme().font_family.clone(),
            ui_scale: self.settings.ui_scale.to_bits(),
            min_width: popup.width.get(),
        };
        if let Some((cached_key, cached_layout)) = popup.layout.borrow().as_ref()
            && *cached_key == key
        {
            return cached_layout.clone();
        }
        let names = self.completion_font(cx);
        let labels = font(cx.theme().font_family.clone());
        let name_size = self.ui_px(13.);
        let label_size = self.ui_px(12.);
        let chrome = self.ui_px(ROW_CHROME);
        let gap = self.ui_px(GAP);
        let rows: Vec<(Pixels, Pixels)> = popup
            .completion
            .items
            .iter()
            .map(|item| {
                let name = text_width(window, &shown_name(item), &names, name_size);
                let label = text_width(window, &item.detail, &labels, label_size)
                    + item.source.as_deref().map_or(px(0.), |source| {
                        text_width(window, source, &names, self.ui_px(11.)) + self.ui_px(10.) + gap
                    });
                (name, label)
            })
            .collect();
        let widest = rows
            .iter()
            .map(|(name, label)| *name + gap + *label)
            .fold(px(0.), Pixels::max);
        let width = (widest + chrome)
            .max(self.ui_px(MIN_WIDTH))
            .min(self.ui_px(MAX_WIDTH))
            .max(popup.width.get());
        popup.width.set(width);
        let room = width - chrome;
        let (labels, cut) = rows
            .iter()
            .map(|(name, label)| {
                let left = room - *name - gap;
                if *label <= left + px(0.5) {
                    (RowLabel::Full, false)
                } else if left >= self.ui_px(MIN_LABEL) {
                    (RowLabel::Cut(left), false)
                } else {
                    (RowLabel::Hidden, *name > room + px(0.5))
                }
            })
            .unzip();
        let layout = Rc::new(Layout { width, labels, cut });
        let stored_key = LayoutKey {
            min_width: width,
            ..key
        };
        *popup.layout.borrow_mut() = Some((stored_key, layout.clone()));
        layout
    }

    fn completion_body(&self, popup: &CompletionPopup) -> Body {
        if !popup.completion.items.is_empty() {
            return Body::Items;
        }
        if !popup.browses {
            return Body::Off;
        }
        if let Some(schema) = &popup.completion.empty_schema {
            return Body::EmptySchema(schema.clone());
        }
        let waits = self.completion_waits(popup.profile);
        if !popup.loaded
            || (!popup.read && waits)
            || self.catalog.reads(popup.profile, &Scope::Connection)
        {
            return Body::Loading(loading_text(None));
        }
        if !popup.read {
            if !popup.completion.errors.is_empty() {
                return Body::Failed { name: None };
            }
            return Body::NotRead;
        }
        let Some(need) = popup.completion.missing.first() else {
            return Body::NoSuggestions;
        };
        let reading = waits || self.catalog.reads(popup.profile, &need_scope(need));
        let failed = !reading && failed_need(&popup.completion, need);
        match need {
            Need::Columns(..) | Need::Relations(_) if failed => Body::Failed {
                name: need_name(need),
            },
            // The loading row has room for the schema of a table.
            Need::Columns(schema, relation) => {
                Body::Loading(loading_text(Some(format!("{schema}.{relation}"))))
            }
            _ => Body::Loading(loading_text(need_name(need))),
        }
    }

    fn completion_list(
        &self,
        popup: &CompletionPopup,
        layout: &Rc<Layout>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let body = self.completion_body(popup);
        let shell = v_flex()
            .id("sql-completion")
            .test_support()
            .role(Role::List)
            .aria_label("Suggestions")
            .w(layout.width)
            .p(self.ui_px(4.))
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .shadow_lg()
            .text_size(self.ui_px(13.))
            .font_family(theme.font_family.clone())
            // Clicks in the popup stay out of the editor.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let shell = match body {
            Body::Items => shell
                .child(self.completion_rows(popup, layout, window, cx))
                .children(self.completion_footer(popup, layout, window, cx)),
            Body::Loading(message) => shell.child(
                h_flex()
                    .id("sql-completion-loading")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(plain(&message))
                    .h(self.ui_px(ROW_HEIGHT))
                    .px(self.ui_px(8.))
                    .gap(self.ui_px(GAP))
                    .text_color(theme.muted_foreground)
                    .child(
                        div()
                            .id("slot")
                            .test_support()
                            .size(self.ui_px(14.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(DotStatus::Working.dot(cx)),
                    )
                    .child({
                        // The border and the padding of the popup and of
                        // the row, the spinner, and its gap.
                        let room = layout.width - px(2.) - self.ui_px(8. + 16. + 14. + GAP);
                        self.text_line("sql-completion-loading-text", message, room, window, cx)
                    }),
            ),
            // Shown as a toast instead; see `completion_toast`.
            Body::Failed { .. } | Body::NotRead | Body::Off => shell,
            Body::EmptySchema(schema) => shell
                .child(self.empty_schema_line(schema, layout, window, cx))
                .children(self.completion_footer(popup, layout, window, cx)),
            Body::NoSuggestions => shell.child(
                div()
                    .id("sql-completion-empty")
                    .test_support()
                    .role(Role::Status)
                    .aria_label("No suggestions")
                    .h(self.ui_px(ROW_HEIGHT))
                    .px(self.ui_px(8.))
                    .flex()
                    .items_center()
                    .text_color(theme.muted_foreground)
                    .child("No suggestions"),
            ),
        };
        shell.into_any_element()
    }

    /// Text with names in the code font, at 12 px, on one line of `room`.
    /// Text wider than `room` is cut and shows its full text in a tooltip.
    fn text_line(
        &self,
        id: &'static str,
        parts: Vec<Text>,
        room: Pixels,
        window: &mut Window,
        cx: &App,
    ) -> AnyElement {
        let ui_font = font(cx.theme().font_family.clone());
        let code_font = font(self.settings.editor_font_family.clone());
        let width = parts.iter().fold(px(0.), |width, part| {
            width
                + match part {
                    Text::Plain(text) => text_width(window, text, &ui_font, self.ui_px(12.)),
                    Text::Code(text) => self.code_width(window, text, &code_font),
                }
        });
        let full = plain(&parts);
        let cut = width > room + px(0.5);
        div()
            .id(id)
            .test_support()
            // The size that `width` measures, whatever the parent sets.
            .text_size(self.ui_px(12.))
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .flex()
            .items_center()
            .children(parts.into_iter().map(|part| match part {
                Text::Plain(text) => div().flex_none().child(text),
                Text::Code(text) => self.code_name(text, cx).min_w_0().truncate(),
            }))
            .when(cut, |line| {
                line.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                })
            })
            .into_any_element()
    }

    /// A name in the code font, on a muted background.
    /// The list after `schema.` for a schema without tables or views: one
    /// line with the schema icon, aligned like a row, and the schema name.
    fn empty_schema_line(
        &self,
        schema: String,
        layout: &Layout,
        window: &mut Window,
        cx: &App,
    ) -> AnyElement {
        let message = vec![
            Text::Plain("No tables or views in ".into()),
            Text::Code(schema),
        ];
        // The border and the padding of the popup and of the row, the
        // icon, and its gap.
        let room = layout.width - px(2.) - self.ui_px(8. + 16. + 14. + GAP);
        h_flex()
            .id("sql-completion-empty-schema")
            .test_support()
            .role(Role::Status)
            .aria_label(plain(&message))
            .h(self.ui_px(ROW_HEIGHT))
            .px(self.ui_px(8.))
            .gap(self.ui_px(GAP))
            .text_color(cx.theme().muted_foreground)
            .child(
                div().id("icon").test_support().flex_none().child(
                    Icon::new(IconName::Database)
                        .size(self.ui_px(14.))
                        .text_color(cx.theme().muted_foreground),
                ),
            )
            .child(self.text_line(
                "sql-completion-empty-schema-text",
                message,
                room,
                window,
                cx,
            ))
            .into_any_element()
    }

    /// A name in the code font. It has no padding, so a line that starts
    /// with a name aligns with the names of the rows.
    fn code_name(&self, text: String, cx: &App) -> Div {
        div()
            .font_family(self.settings.editor_font_family.clone())
            .text_color(cx.theme().foreground)
            .child(text)
    }

    fn code_width(&self, window: &mut Window, text: &str, code_font: &Font) -> Pixels {
        text_width(window, text, code_font, self.ui_px(12.))
    }

    fn completion_rows(
        &self,
        popup: &CompletionPopup,
        layout: &Rc<Layout>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let count = popup.completion.items.len();
        let row_height = self.ui_px(ROW_HEIGHT);
        let completion = popup.completion.clone();
        let layout = layout.clone();
        let selected = popup.selected;
        let qrow = cx.entity().downgrade();
        let names_font = SharedString::from(self.settings.editor_font_family.clone());
        let scale = self.settings.ui_scale;
        uniform_list("sql-completion-rows", count, move |range, _, cx| {
            range
                .map(|index| {
                    completion_row(
                        &completion.items[index],
                        index,
                        index == selected,
                        layout.cut[index],
                        layout.labels[index],
                        &names_font,
                        scale,
                        qrow.clone(),
                        cx,
                    )
                })
                .collect()
        })
        .track_scroll(&popup.scroll)
        .w_full()
        .h(row_height * count.min(MAX_ROWS) as f32)
    }

    /// The stale footer: the schemas of the list that are older than the
    /// refresh period, and Refresh.
    fn completion_footer(
        &self,
        popup: &CompletionPopup,
        layout: &Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let completion = &popup.completion;
        let reads = |need: &Need| self.catalog.reads(popup.profile, &need_scope(need));
        // A read that failed comes first, then a read in progress, then
        // stale schemas.
        let failed = completion
            .errors
            .iter()
            .find(|(need, _)| !reads(need))
            .cloned();
        let loading = completion
            .missing
            .iter()
            .find(|need| {
                reads(need) || (popup.requested.contains(*need) && !failed_need(completion, need))
            })
            .cloned();
        let stale = &completion.stale;
        let refreshing = stale.iter().any(|schema| {
            self.catalog
                .reads(popup.profile, &Scope::Schema(schema.clone()))
        });
        let (slot, message, actions): (DotStatus, Vec<Text>, Vec<FooterAction>) =
            if let Some((need, _)) = failed {
                (
                    DotStatus::Error,
                    failed_text(need_name(&need)),
                    vec![FooterAction::Retry, FooterAction::ShowActivity],
                )
            } else if let Some(need) = loading {
                (
                    DotStatus::Working,
                    loading_text(need_name(&need)),
                    Vec::new(),
                )
            } else if refreshing {
                // The words of the other reads.
                let message = match stale.as_slice() {
                    [schema] => loading_text(Some(schema.clone())),
                    schemas => vec![Text::Plain(format!(
                        "Loading metadata for {} schemas…",
                        schemas.len()
                    ))],
                };
                (DotStatus::Working, message, Vec::new())
            } else if !stale.is_empty() {
                let message = match stale.as_slice() {
                    [schema] => vec![Text::Code(schema.clone()), Text::Plain(" is stale".into())],
                    schemas => vec![Text::Plain(format!("{} schemas are stale", schemas.len()))],
                };
                (
                    DotStatus::Attention,
                    message,
                    vec![FooterAction::Refresh(stale_tooltip(stale))],
                )
            } else {
                return None;
            };
        let label = plain(&message);
        // The footer spans the popup inside its border. Its padding, the
        // slot and its gap, and the action with its gap leave the room of
        // the message.
        let ui_font = font(cx.theme().font_family.clone());
        // A button is its label, its padding, and its border.
        // The text and the buttons have a gap between them, and the
        // buttons a smaller gap between each other.
        let action_width = actions.iter().fold(px(0.), |width, action| {
            let gap = if width == px(0.) {
                GAP
            } else {
                FOOTER_BUTTON_GAP
            };
            width
                + text_width(window, action.label(), &ui_font, window.rem_size() * 0.75)
                + self.ui_px(2. * FOOTER_BUTTON_PADDING + gap)
                + px(2.)
        });
        let room =
            layout.width - px(2.) - self.ui_px(12. + FOOTER_INSET + 14. + GAP) - action_width;
        let line = self.text_line("sql-completion-footer-text", message, room, window, cx);
        let theme = cx.theme();
        Some(
            h_flex()
                .id("sql-completion-footer")
                .test_support()
                .role(Role::Status)
                .aria_label(label)
                .mt(self.ui_px(4.))
                .mx(self.ui_px(-4.))
                .mb(self.ui_px(-4.))
                // The slot and the text start where the icons and the
                // names of the rows start.
                .pl(self.ui_px(12.))
                .pr(self.ui_px(FOOTER_INSET))
                // The border and the button with the inset above and below.
                .h(px(1.) + self.ui_px(FOOTER_BUTTON_HEIGHT + 2. * FOOTER_INSET))
                .gap(self.ui_px(GAP))
                .border_t_1()
                .border_color(theme.border)
                .text_size(self.ui_px(12.))
                .text_color(theme.muted_foreground)
                .child(
                    div()
                        .id("slot")
                        .test_support()
                        .size(self.ui_px(14.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(slot.dot(cx)),
                )
                .child(line)
                .when(!actions.is_empty(), |footer| {
                    footer.child(
                        h_flex()
                            .id("sql-completion-footer-actions")
                            .test_support()
                            .flex_none()
                            .gap(self.ui_px(FOOTER_BUTTON_GAP))
                            .children(actions.into_iter().map(|action| {
                                let profile = popup.profile;
                                let button = Button::new(action.id())
                                    .xsmall()
                                    .h(self.ui_px(FOOTER_BUTTON_HEIGHT))
                                    .px(self.ui_px(FOOTER_BUTTON_PADDING))
                                    .label(action.label());
                                match action {
                                    FooterAction::Retry => {
                                        button.on_click(cx.listener(|this, _, _, cx| {
                                            this.refresh_completion(cx);
                                        }))
                                    }
                                    FooterAction::Refresh(tooltip) => button
                                        .when_some(tooltip, |button, tooltip| {
                                            button.tooltip(tooltip)
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.refresh_completion(cx);
                                        })),
                                    FooterAction::ShowActivity => {
                                        button.on_click(cx.listener(move |this, _, window, cx| {
                                            this.close_completion(cx);
                                            this.open_activity(Some(profile), window, cx);
                                        }))
                                    }
                                }
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    /// The box beside the list with what the selected row does not show:
    /// the description, and the name or the type when the row cuts or
    /// hides them. Without such text there is no box.
    fn completion_details(
        &self,
        popup: &CompletionPopup,
        layout: &Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let item = popup.completion.items.get(popup.selected)?;
        let dbt = self.dbt_lookup(popup.profile);
        let details = DetailsBox::of(item, layout, popup.selected, dbt.as_deref())?;
        let description = details
            .description
            .as_deref()
            .map(|text| markdown_state(&popup.description, text, cx));
        Some(self.details_box(
            "sql-completion-details",
            "sql-completion-description",
            details.label(),
            details.name.as_deref(),
            details.detail.as_deref(),
            description,
            window,
            cx,
        ))
    }

    /// The box beside the suggestions, and below a hovered name: a name in
    /// bold code, a kind or type, and the start of a description as
    /// Markdown.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn details_box(
        &self,
        id: &'static str,
        description_id: &'static str,
        label: String,
        name: Option<&str>,
        detail: Option<&str>,
        description: Option<Entity<TextViewState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let code = self.settings.editor_font_family.clone();
        // The text width inside the box: its width less padding and border.
        let inner = self.ui_px(DETAILS_WIDTH - 2. * 12. - 2.);
        let name_lines = name.map(|name| {
            let font = Font {
                weight: FontWeight::BOLD,
                ..font(code.clone())
            };
            part_lines(name, inner, |text| {
                text_width(window, text, &font, self.ui_px(13.))
            })
        });
        let detail_lines = detail.map(|detail| {
            let font = font(theme.font_family.clone());
            part_lines(detail, inner, |text| {
                text_width(window, text, &font, self.ui_px(12.))
            })
        });
        v_flex()
            .id(id)
            .test_support()
            .role(Role::Note)
            .aria_label(label)
            .w(self.ui_px(DETAILS_WIDTH))
            .px(self.ui_px(12.))
            .py(self.ui_px(10.))
            .gap(self.ui_px(6.))
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius_lg)
            .shadow_lg()
            .text_size(self.ui_px(12.))
            .text_color(theme.muted_foreground)
            .font_family(theme.font_family.clone())
            .children(name_lines.map(|lines| {
                v_flex()
                    .w_full()
                    .font_family(code.clone())
                    .text_size(self.ui_px(13.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.popover_foreground)
                    .children(lines.into_iter().map(|line| div().child(line)))
            }))
            .children(detail_lines.map(|lines| {
                v_flex()
                    .w_full()
                    .children(lines.into_iter().map(|line| div().child(line)))
            }))
            .children(description.map(|state| {
                div()
                    .id(description_id)
                    .test_support()
                    .w_full()
                    .max_h(self.ui_px(DESCRIPTION_HEIGHT))
                    .overflow_hidden()
                    .text_size(self.ui_px(13.))
                    .text_color(theme.popover_foreground)
                    .child(
                        TextView::new(&state)
                            .style(TextViewStyle::default().paragraph_gap(rems(0.)))
                            .selectable(false),
                    )
            }))
            .into_any_element()
    }
}

/// `text` in lines that fit `width`. A line ends only after `_`, `.`, `,`,
/// `<`, or `:`, so long names and types break between their parts. A part
/// wider than `width` breaks between its characters.
fn part_lines(text: &str, width: Pixels, mut measure: impl FnMut(&str) -> Pixels) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation as _;
    let mut parts = Vec::new();
    let mut start = 0;
    for (index, grapheme) in text.grapheme_indices(true) {
        if matches!(grapheme, "_" | "." | "," | "<" | ":") {
            let end = index + grapheme.len();
            parts.push(&text[start..end]);
            start = end;
        }
    }
    if start < text.len() {
        parts.push(&text[start..]);
    }
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for part in parts {
        let joined = format!("{line}{part}");
        if line.is_empty() || measure(&joined) <= width {
            line = joined;
        } else {
            lines.push(std::mem::take(&mut line));
            line = part.to_owned();
        }
        // A part that alone is wider than the box breaks between grapheme clusters.
        while measure(&line) > width {
            let mut offsets: Vec<usize> = line.grapheme_indices(true).map(|(i, _)| i).collect();
            if offsets.len() <= 1 {
                break;
            }
            offsets.push(line.len());
            let mut lo = 1usize;
            let mut hi = offsets.len() - 1;
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                if measure(&line[..offsets[mid]]) <= width {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            let cut = offsets[lo];
            lines.push(line[..cut].to_owned());
            line = line[cut..].to_owned();
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// The Markdown state of `text`, the description of the selected row. The
/// popup keeps it while the text stays the same, so the text parses once.
/// The parsed Markdown of `text`, kept in `slot` while the text stays the
/// same.
pub(super) fn markdown_state(
    slot: &RefCell<Option<Description>>,
    text: &str,
    cx: &mut Context<Qrow>,
) -> Entity<TextViewState> {
    let mut description = slot.borrow_mut();
    if let Some(current) = description.as_ref()
        && current.text == text
    {
        return current.state.clone();
    }
    let state = cx.new(|cx| TextViewState::markdown(text, cx));
    // The parse ends after the first frame.
    let parsed = cx.observe(&state, |_, _, cx| cx.notify());
    *description = Some(Description {
        text: text.to_owned(),
        state: state.clone(),
        _parsed: parsed,
    });
    state
}

/// What the details box adds to the selected row.
struct DetailsBox {
    /// The full name, when the row cuts it.
    name: Option<String>,
    /// The kind or the type, when the rows hide them.
    detail: Option<String>,
    /// The start of the dbt description, or of the comment when there is no
    /// dbt description, as Markdown. A dbt description is usually the more
    /// complete text.
    description: Option<String>,
}

impl DetailsBox {
    fn of(item: &Item, layout: &Layout, index: usize, dbt: Option<&DbtLookup>) -> Option<Self> {
        let dbt_description = item.relation.as_ref().and_then(|(schema, relation)| {
            let column = (item.kind == ItemKind::Column).then_some(item.name.as_str());
            dbt?.description(schema, relation, column)
        });
        let description = dbt_description.or_else(|| {
            item.comment
                .as_deref()
                .map(str::trim)
                .filter(|comment| !comment.is_empty())
        });
        let details = Self {
            name: layout
                .cut
                .get(index)
                .copied()
                .unwrap_or(false)
                .then(|| shown_name(item)),
            detail: layout
                .labels
                .get(index)
                .is_some_and(|label| label.short())
                .then(|| item.detail.clone()),
            description: description.map(|text| summary(text, DESCRIPTION_CHARS).0),
        };
        (details.name.is_some() || details.detail.is_some() || details.description.is_some())
            .then_some(details)
    }

    /// The text of the box in one line, for assistive technologies.
    fn label(&self) -> String {
        [&self.name, &self.detail, &self.description]
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// One row of the list.
#[allow(clippy::too_many_arguments)]
fn completion_row(
    item: &Item,
    index: usize,
    selected: bool,
    cut: bool,
    label: RowLabel,
    names_font: &SharedString,
    scale: f32,
    qrow: WeakEntity<Qrow>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let ui = |value: f32| px(scale * value);
    let icon = match item.kind {
        ItemKind::Schema => IconName::Database,
        ItemKind::Table => IconName::Table,
        ItemKind::View => IconName::Eye,
        ItemKind::Cte => IconName::Layers,
        ItemKind::Column => IconName::Minus,
        ItemKind::Function => IconName::SquareFunction,
        ItemKind::Keyword => IconName::Code,
    };
    let shown = shown_name(item);
    let qualifier_len = item
        .qualifier
        .as_ref()
        .map_or(0, |qualifier| qualifier.len() + 1);
    let mut highlights = Vec::new();
    if let Some(qualifier) = &item.qualifier {
        highlights.push((
            0..qualifier.len() + 1,
            HighlightStyle {
                color: Some(theme.muted_foreground),
                ..Default::default()
            },
        ));
    }
    for offset in &item.matches {
        let start = qualifier_len + offset;
        let end = start
            + item.name[*offset..]
                .chars()
                .next()
                .map_or(1, char::len_utf8);
        highlights.push((
            start..end,
            HighlightStyle {
                color: Some(theme.blue),
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
        ));
    }
    let id = SharedString::from(format!("sql-completion-item-{shown}"));
    let cut_label = match label {
        RowLabel::Cut(width) => Some(width),
        RowLabel::Full | RowLabel::Hidden => None,
    };
    // A cut name, or else a cut type, shows in full on hover.
    let tooltip = if cut {
        Some(SharedString::from(shown.clone()))
    } else {
        cut_label.map(|_| SharedString::from(item.detail.clone()))
    };
    h_flex()
        .id(ElementId::Name(id))
        .test_support()
        .role(Role::ListItem)
        .aria_label(shown.clone())
        .aria_selected(selected)
        .w_full()
        .h(ui(ROW_HEIGHT))
        .px(ui(8.))
        .gap(ui(GAP))
        .rounded(theme.radius)
        .cursor_pointer()
        .when(selected, |row| row.bg(theme.tokens.list_active))
        .when(!selected, |row| {
            row.hover(|row| row.bg(theme.tokens.list_hover))
        })
        .child(
            div().id("icon").test_support().flex_none().child(
                Icon::new(icon)
                    .size(ui(14.))
                    .text_color(empty_icon_color(item.empty, cx)),
            ),
        )
        .child(
            div()
                .id("name")
                .test_support()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_family(names_font.clone())
                // An empty schema is dimmed, so it stands out from the
                // schemas with tables.
                .when(item.empty, |name| name.text_color(theme.muted_foreground))
                .child(StyledText::new(shown).with_highlights(highlights)),
        )
        .when(label != RowLabel::Hidden, |row| {
            row.child(
                h_flex()
                    .id("label")
                    .test_support()
                    .flex_none()
                    .when_some(cut_label, |labels, width| labels.w(width).overflow_hidden())
                    .gap(ui(6.))
                    .text_size(ui(12.))
                    .text_color(theme.muted_foreground)
                    .when_some(item.source.clone(), |labels, source| {
                        labels.child(
                            div()
                                .flex_none()
                                .px(ui(5.))
                                .rounded(ui(4.))
                                .bg(theme.muted)
                                .font_family(names_font.clone())
                                .text_size(ui(11.))
                                .text_color(theme.foreground)
                                .child(source),
                        )
                    })
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(item.detail.clone()),
                    ),
            )
        })
        // The details box shows the full name and type of the selected row.
        .when_some(tooltip.filter(|_| !selected), |row, tooltip| {
            row.tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
            })
        })
        .on_click(move |_, window, cx| {
            let _ = qrow.update(cx, |this, cx| this.accept_completion(index, window, cx));
        })
        .into_any_element()
}

/// The name as the list shows it: with its qualifier, when it has one.
fn shown_name(item: &Item) -> String {
    match &item.qualifier {
        Some(qualifier) => format!("{qualifier}.{}", item.name),
        None => item.name.clone(),
    }
}

/// The icon of a row: dimmed more for an empty schema.
fn empty_icon_color(empty: bool, cx: &App) -> Hsla {
    let muted = cx.theme().muted_foreground;
    if empty { muted.opacity(0.6) } else { muted }
}

fn failed_need(completion: &Completion, need: &Need) -> bool {
    completion.errors.iter().any(|(failed, _)| failed == need)
}

/// An action at the end of the footer.
enum FooterAction {
    /// Reads the failed metadata again.
    Retry,
    /// Reads the stale schemas again. With more than one schema, the
    /// footer shows only their count, so the tooltip names them.
    Refresh(Option<String>),
    /// Opens the Activity of the connection, which has the error.
    ShowActivity,
}

impl FooterAction {
    fn id(&self) -> &'static str {
        match self {
            Self::Retry | Self::Refresh(_) => "sql-completion-footer-action",
            Self::ShowActivity => "sql-completion-footer-activity",
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Retry => "Retry",
            Self::Refresh(_) => "Refresh",
            Self::ShowActivity => SHOW_ACTIVITY,
        }
    }
}

/// "Loading metadata for `name`", or "Loading metadata…" for the schemas of
/// the connection. The spinner shows the progress, so a message that ends
/// with a name has no ellipsis.
fn loading_text(name: Option<String>) -> Vec<Text> {
    match name {
        Some(name) => vec![
            Text::Plain("Loading metadata for ".into()),
            Text::Code(name),
        ],
        None => vec![Text::Plain("Loading metadata…".into())],
    }
}

/// "Could not load metadata for `name`", or "Could not load metadata" for
/// the schemas of the connection.
fn failed_text(name: Option<String>) -> Vec<Text> {
    match name {
        Some(name) => vec![
            Text::Plain("Could not load metadata for ".into()),
            Text::Code(name),
        ],
        None => vec![Text::Plain("Could not load metadata".into())],
    }
}

/// The name in a message about `need`. A table shows without its schema:
/// the statement names the schema, and a long schema name would push the
/// table out of the footer or the toast.
fn need_name(need: &Need) -> Option<String> {
    match need {
        Need::Schemas => None,
        Need::Relations(schema) => Some(schema.clone()),
        Need::Columns(_, relation) => Some(relation.clone()),
    }
}

/// The read that gives `need`.
fn need_scope(need: &Need) -> Scope {
    match need {
        Need::Schemas => Scope::Connection,
        Need::Relations(schema) => Scope::Schema(schema.clone()),
        Need::Columns(schema, relation) => Scope::Relation(schema.clone(), relation.clone()),
    }
}

fn plain(parts: &[Text]) -> String {
    parts
        .iter()
        .map(|part| match part {
            Text::Plain(text) | Text::Code(text) => text.as_str(),
        })
        .collect()
}

fn stale_tooltip(schemas: &[String]) -> Option<String> {
    match schemas {
        // The footer shows the name.
        [_] => None,
        schemas => Some(format!("Refresh {}", schemas.join(", "))),
    }
}

fn auto_completion_delay(request: &Request) -> Duration {
    match &request.place {
        completion::Place::Qualified { .. } if request.prefix.is_empty() => AUTO_COMPLETE_DOT_DELAY,
        _ => AUTO_COMPLETE_WORD_DELAY,
    }
}

fn auto_completion_eligible(request: &Request) -> bool {
    if request.indents {
        return false;
    }
    match &request.place {
        completion::Place::Qualified { .. } => true,
        completion::Place::Relation | completion::Place::Column => {
            request.prefix.chars().count() >= AUTO_COMPLETE_MIN_PREFIX_CHARS
        }
    }
}

fn should_auto_open(request: &Request, completion: &Completion) -> bool {
    if completion.items.is_empty() {
        return false;
    }
    if !request.prefix.is_empty() && completion.items.len() == 1 {
        let item = &completion.items[0];
        if item.qualifier.is_none() && same_case_insensitive(&item.name, &request.prefix) {
            return false;
        }
    }
    true
}

fn same_case_insensitive(left: &str, right: &str) -> bool {
    if left.is_ascii() && right.is_ascii() {
        left.eq_ignore_ascii_case(right)
    } else {
        left.to_lowercase() == right.to_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn auto_completion_eligibility_and_delay_follow_cursor_context() {
        let req = |sql: &str| {
            completion::request(sql, sql.len(), crate::model::DatabaseType::Kyuubi).unwrap()
        };
        let dot = req("SELECT * FROM avia.");
        assert!(auto_completion_eligible(&dot));
        assert_eq!(auto_completion_delay(&dot), AUTO_COMPLETE_DOT_DELAY);

        let qualified_prefix = req("SELECT * FROM avia.b");
        assert!(auto_completion_eligible(&qualified_prefix));
        assert_eq!(
            auto_completion_delay(&qualified_prefix),
            AUTO_COMPLETE_WORD_DELAY
        );

        let word = req("SELECT * FROM av");
        assert!(auto_completion_eligible(&word));
        assert_eq!(auto_completion_delay(&word), AUTO_COMPLETE_WORD_DELAY);

        let keyword = req("SELECT * FROM avia.bookings or");
        assert!(auto_completion_eligible(&keyword));
        assert_eq!(auto_completion_delay(&keyword), AUTO_COMPLETE_WORD_DELAY);

        // Whitespace and single-character unqualified tokens do not trigger on pause.
        assert!(!auto_completion_eligible(&req("SELECT * FROM ")));
        assert!(!auto_completion_eligible(&req(
            "SELECT * FROM avia.bookings WHERE "
        )));
        assert!(!auto_completion_eligible(&req(
            "SELECT * FROM avia.bookings b"
        )));
        assert!(!auto_completion_eligible(&req("  ")));
    }

    #[::core::prelude::v1::test]
    fn auto_completion_suppresses_empty_and_single_exact_matches() {
        let req = |sql: &str| {
            completion::request(sql, sql.len(), crate::model::DatabaseType::Kyuubi).unwrap()
        };
        let item = |name: &str, qualifier: Option<&str>| Item {
            kind: ItemKind::Keyword,
            name: name.into(),
            qualifier: qualifier.map(Into::into),
            insert: name.into(),
            matches: Vec::new(),
            source: None,
            detail: "keyword".into(),
            relation: None,
            comment: None,
            empty: false,
        };
        let empty = Completion {
            items: Vec::new(),
            missing: Vec::new(),
            errors: Vec::new(),
            stale: Vec::new(),
            empty_schema: None,
        };
        assert!(!should_auto_open(&req("SELECT * FROM av"), &empty));

        let exact = Completion {
            items: vec![item("avia", None)],
            ..empty.clone()
        };
        assert!(!should_auto_open(&req("SELECT * FROM avia"), &exact));
        assert!(!should_auto_open(&req("SELECT * FROM AVIA"), &exact));
        assert!(should_auto_open(&req("SELECT * FROM av"), &exact));

        // Ambiguous qualified match or multiple matches still open.
        let qualified = Completion {
            items: vec![item("amount", Some("b"))],
            ..empty.clone()
        };
        assert!(should_auto_open(
            &req("SELECT amount FROM a JOIN b"),
            &qualified
        ));

        let multiple = Completion {
            items: vec![item("OR", None), item("ORDER BY", None)],
            ..empty
        };
        assert!(should_auto_open(
            &req("SELECT * FROM avia.bookings WHERE x = 1 or"),
            &multiple
        ));
    }

    #[::core::prelude::v1::test]
    fn refresh_names_the_schemas_only_when_the_footer_counts_them() {
        assert_eq!(stale_tooltip(&["avia".into()]), None);
        assert_eq!(
            stale_tooltip(&["avia".into(), "sales".into()]).as_deref(),
            Some("Refresh avia, sales")
        );
    }

    #[::core::prelude::v1::test]
    fn long_names_and_types_wrap_between_their_parts() {
        // One pixel for each character.
        let measure = |text: &str| px(text.chars().count() as f32);
        assert_eq!(
            part_lines("map<string,struct<a:timestamp>>", px(12.), measure),
            ["map<string,", "struct<a:", "timestamp>>"]
        );
        assert_eq!(part_lines("short", px(12.), measure), ["short"]);
        // A part wider than the box breaks between its characters.
        assert_eq!(
            part_lines("abcdefghij_k", px(4.), measure),
            ["abcd", "efgh", "ij_k"]
        );
        // Joined emoji (single grapheme cluster) are never split across lines.
        let emoji = "👩‍❤️‍👨";
        let emoji_measure = |text: &str| {
            use unicode_segmentation::UnicodeSegmentation as _;
            px(text.graphemes(true).count() as f32 * 2.)
        };
        assert_eq!(
            part_lines(&format!("a{emoji}b"), px(4.), emoji_measure),
            [format!("a{emoji}"), "b".to_owned()]
        );
        assert_eq!(part_lines(emoji, px(1.), emoji_measure), [emoji]);
        // Combining marks attached to a separator are not split onto the next line.
        let grapheme_measure = |text: &str| {
            use unicode_segmentation::UnicodeSegmentation as _;
            px(text.graphemes(true).count() as f32)
        };
        assert_eq!(
            part_lines("abc_\u{0301}d", px(4.), grapheme_measure),
            ["abc_\u{0301}", "d"]
        );
    }

    #[::core::prelude::v1::test]
    fn the_details_box_shows_the_start_of_a_long_description() {
        let layout = Layout {
            width: px(320.),
            labels: vec![RowLabel::Full],
            cut: vec![false],
        };
        let item = |comment: &str| Item {
            kind: ItemKind::Column,
            name: "account_id".into(),
            qualifier: None,
            insert: "account_id".into(),
            matches: Vec::new(),
            source: None,
            detail: "string".into(),
            relation: Some(("billing".into(), "accounts".into())),
            comment: Some(comment.into()),
            empty: false,
        };
        let long = format!(
            "The account that pays, from `billing.accounts`. {}\n\nOne row for each account.",
            "It has the plan and the invoices of the account. ".repeat(5)
        );
        let details = DetailsBox::of(&item(&long), &layout, 0, None).unwrap();
        let description = details.description.unwrap();
        assert!(
            description.chars().count() <= DESCRIPTION_CHARS + 1,
            "{description}"
        );
        assert!(description.starts_with("The account that pays, from `billing.accounts`. It has"));
        assert!(description.ends_with('…'), "{description}");
        // A short description shows in full, and a blank one shows nothing.
        let short = "The account ID that the billing system uses. Join to billing.accounts on account_id to get the plan and the invoices of the account.";
        let details = DetailsBox::of(&item(short), &layout, 0, None).unwrap();
        assert_eq!(details.description.as_deref(), Some(short));
        assert!(DetailsBox::of(&item("  "), &layout, 0, None).is_none());
    }
}
