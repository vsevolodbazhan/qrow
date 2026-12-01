//! Showing, creating, renaming, and deleting conversations, and their titles.
use super::*;

/// The open rename dialog for one conversation.
pub(in crate::ui) struct ConversationEditor {
    pub(super) thread_id: String,
    pub(super) title: Entity<InputState>,
    pub(super) error: Option<String>,
}

pub(super) const CONVERSATION_RENAME: tab_view::RenameDialog = tab_view::RenameDialog {
    key: "conversation",
    title: "Rename Conversation",
    label: "Name",
    tooltip: "Rename conversation",
    form: |this| {
        this.assistant_state
            .rename_form
            .as_ref()
            .map(|form| (&form.title, form.error.clone()))
    },
    submit: Qrow::save_assistant_rename,
    clear: |this| this.assistant_state.rename_form = None,
};

pub(super) type MenuAction = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// The actions for one conversation. The pane header menu and the thread list
/// context menu use the same items and layout.
pub(super) struct ConversationMenu {
    pub(super) busy: bool,
    pub(super) pinned: bool,
    pub(super) can_regenerate: bool,
    pub(super) toggle_pin: MenuAction,
    pub(super) rename: MenuAction,
    pub(super) regenerate: MenuAction,
    pub(super) delete: MenuAction,
}

impl Qrow {
    /// The menu of a thread list row. Qrow owns it like the tab menu; GPUI
    /// Kit's `context_menu` keeps each dismissed menu alive.
    pub(super) fn open_thread_menu(
        &mut self,
        thread: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let menu = self.conversation_menu(thread, &cx.weak_entity());
        self.open_context_menu(position, move |popup, _, _| menu.build(popup), window, cx);
    }
}

impl ConversationMenu {
    pub(super) fn build(&self, menu: PopupMenu) -> PopupMenu {
        let item = |label: &'static str, action: &MenuAction, disabled: bool| {
            let action = action.clone();
            PopupMenuItem::new(label)
                .on_click(move |event, window, cx| action(event, window, cx))
                .disabled(disabled)
        };
        let pin_label = if self.pinned { "Unpin" } else { "Pin" };
        menu.item(item(pin_label, &self.toggle_pin, false))
            .item(item("Rename…", &self.rename, self.busy))
            .item(item(
                "Regenerate title",
                &self.regenerate,
                !self.can_regenerate,
            ))
            .separator()
            .item(item("Delete…", &self.delete, self.busy))
    }
}

impl Qrow {
    /// Shows the conversation of the active tab after a tab change.
    pub(in crate::ui) fn show_tab_conversation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.assistant_state.browsed_thread = None;
        let target = self.active_tab_id().map(ComposerTarget::Tab);
        self.show_assistant_composer(target, window, cx);
        if let Some(thread) = self.displayed_thread() {
            if self.assistant_transcript_visible(window, cx) {
                self.thread_run_mut(&thread).unread = None;
            }
            self.load_assistant_thread(&thread, cx);
        }
    }

    /// Keeps an unsent message with the tab or closed conversation that owns it.
    pub(super) fn show_assistant_composer(
        &mut self,
        target: Option<ComposerTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.assistant_state.composer_target == target {
            return;
        }
        if let Some(previous) = self.assistant_state.composer_target.take()
            && match &previous {
                ComposerTarget::Tab(tab) => self.tabs.iter().any(|item| item.saved.id == *tab),
                ComposerTarget::Detached(thread) => self.assistant.conversation(thread).is_some(),
            }
        {
            let text = self.assistant_composer(cx).read(cx).value().to_string();
            if text.is_empty() {
                self.assistant_state.drafts.remove(&previous);
            } else {
                self.assistant_state.drafts.insert(previous, text);
            }
        }
        let draft = target
            .as_ref()
            .and_then(|target| self.assistant_state.drafts.remove(target))
            .unwrap_or_default();
        self.assistant_composer(cx)
            .update(cx, |composer, cx| composer.set_value(draft, window, cx));
        self.assistant_state.composer_target = target;
        self.scroll_assistant_to_bottom(cx);
    }

    /// Shows the transcript of a conversation. A saved transcript loads from
    /// its file. Otherwise Qrow asks the harness to load a conversation that
    /// the current process has not loaded. Codex sends a waiting tool call
    /// again when a loaded conversation resumes, so Qrow resumes each
    /// conversation once.
    pub(super) fn load_assistant_thread(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if self.load_local_transcript(thread_id, cx) || self.local_transcript_shows(thread_id) {
            return;
        }
        // A conversation of another harness has only its saved copy.
        if matches!(self.assistant_state.status, Status::Ready)
            && self.conversation_runs(thread_id)
            && !self.assistant_state.loaded_threads.contains(thread_id)
            && self.assistant_command(AssistantCommand::Resume(thread_id.to_owned()), cx)
        {
            self.assistant_state
                .loaded_threads
                .insert(thread_id.to_owned());
        }
    }

    /// Resumes a conversation in the harness before its next message, when
    /// the current process has not loaded it. A saved transcript shows
    /// without this step. Returns false when the command could not go out.
    pub(super) fn resume_assistant_thread(
        &mut self,
        thread_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.assistant_state.loaded_threads.contains(thread_id) {
            return true;
        }
        if !self.assistant_command(AssistantCommand::Resume(thread_id.to_owned()), cx) {
            return false;
        }
        self.assistant_state
            .loaded_threads
            .insert(thread_id.to_owned());
        true
    }

    /// Detaches the conversation of a removed tab and drops the tab's draft.
    pub(in crate::ui) fn assistant_tab_removed(&mut self, tab_id: Uuid, profile: Option<Uuid>) {
        let profile =
            profile.filter(|id| self.profiles.iter().any(|candidate| candidate.id == *id));
        // You closed the tab, so its unseen reply does not wait for you.
        if let Some(thread) = self
            .assistant
            .conversation_for_tab(tab_id)
            .map(|conversation| conversation.thread_id.clone())
        {
            self.thread_run_mut(&thread).unread = None;
        }
        self.assistant.detach_tab(tab_id, profile);
        self.assistant_state
            .drafts
            .remove(&ComposerTarget::Tab(tab_id));
        self.assistant_state
            .draft_mentions
            .remove(&ComposerTarget::Tab(tab_id));
        self.assistant_state.draft_modes.remove(&tab_id);
        self.assistant_state.new_conversation_tabs.remove(&tab_id);
        self.assistant_state.pending_forks.remove(&tab_id);
    }

    /// Rolls back a provisional fork whose first `Start` failed or disconnected
    /// before `TurnStarted`, restoring its fork state, SQL execution mode,
    /// mentions, and any remaining unsent prompts without leaving an orphaned
    /// transcript file on disk.
    pub(super) fn rollback_provisional_fork(
        &mut self,
        thread_id: &str,
        restore: PendingForkRestore,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let latest_mode = self
            .assistant
            .conversation(thread_id)
            .map(|conversation| conversation.execution_mode)
            .unwrap_or(restore.mode);
        let extra_sent: Vec<String> = self
            .assistant_state
            .runs
            .get_mut(thread_id)
            .map(|run| {
                run.sent_messages
                    .drain(..)
                    .filter(|msg| !msg.is_retry)
                    .map(|msg| msg.text)
                    .collect()
            })
            .unwrap_or_default();
        self.delete_local_transcript(thread_id);
        self.assistant_state.loaded_threads.remove(thread_id);
        self.assistant_state.local.remove(thread_id);
        self.assistant_state.transcripts.remove(thread_id);
        self.assistant_state.unstarted_threads.remove(thread_id);
        self.assistant_state.runs.remove(thread_id);
        self.assistant
            .conversations
            .retain(|conversation| conversation.thread_id != thread_id);
        if self.tabs.iter().any(|tab| tab.saved.id == restore.tab_id) {
            self.assistant_state
                .pending_forks
                .insert(restore.tab_id, restore.fork);
            self.assistant_state
                .draft_modes
                .insert(restore.tab_id, latest_mode);
            if !restore.mentions.is_empty() {
                self.assistant_state
                    .draft_mentions
                    .entry(ComposerTarget::Tab(restore.tab_id))
                    .or_default()
                    .extend(restore.mentions);
            }
            if !extra_sent.is_empty() {
                self.restore_draft(
                    ComposerTarget::Tab(restore.tab_id),
                    extra_sent.join("\n"),
                    window,
                    cx,
                );
            }
        }
    }

    /// Ends the live state of all conversations after Codex stops. A first
    /// message returns to the draft of its tab.
    pub(in crate::ui) fn reset_assistant_runs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut searches = Vec::new();
        let mut restore_forks: Vec<(
            String,
            PendingForkRestore,
            Vec<String>,
            Vec<ComposerMention>,
        )> = Vec::new();
        for (thread_id, run) in &mut self.assistant_state.runs {
            // Codex may not have the tool results of an active turn, with
            // their notes.
            if run.active_turn.is_some()
                && let Some(conversation) = self.assistant.conversation_mut(thread_id)
            {
                conversation.sent_notes = Some(crate::assistant::notes::unknown());
            }
            if let Some(restore) = run.pending_fork_restore.take() {
                let mut texts: Vec<String> = run
                    .sent_messages
                    .drain(..)
                    .filter(|msg| !msg.is_retry)
                    .map(|msg| msg.text)
                    .collect();
                let mut mentions = Vec::new();
                for queued in run.queued_messages.drain(..) {
                    texts.push(queued.text);
                    mentions.extend(queued.mentions);
                }
                restore_forks.push((thread_id.clone(), restore, texts, mentions));
            }
            run.active_turn = None;
            run.active_turn_prompt = None;
            run.active_turn_mentions.clear();
            run.starting_entry = None;
            run.pending_reply = false;
            run.target = None;
            run.pending_query = None;
            run.loading_older = false;
            run.sent_messages.clear();
            // The conversations keep unknown records, so their next
            // messages send the notes.
            run.pending_notes.clear();
            run.notes_read_while_pending = false;
            run.web_search_turn = None;
            searches.push((thread_id.clone(), std::mem::take(&mut run.web_searches)));
        }
        for (thread_id, mut restore, pending_texts, queued_mentions) in restore_forks {
            restore.mentions.extend(queued_mentions);
            let tab_id = restore.tab_id;
            self.rollback_provisional_fork(&thread_id, restore, window, cx);
            if !pending_texts.is_empty() && self.tabs.iter().any(|tab| tab.saved.id == tab_id) {
                self.restore_draft(
                    ComposerTarget::Tab(tab_id),
                    pending_texts.join("\n"),
                    window,
                    cx,
                );
            }
        }
        for (thread_id, cards) in searches {
            self.cancel_web_search_cards(&thread_id, &cards);
        }
        self.assistant_state.loaded_threads.clear();
        self.assistant_state.pending_titles.clear();
        let queued: Vec<_> = self
            .assistant_state
            .runs
            .iter()
            .filter(|(_, run)| !run.queued_messages.is_empty())
            .map(|(thread, _)| thread.clone())
            .collect();
        for thread in queued {
            self.restore_queued_messages(&thread, window, cx);
        }
        while let Some(first) = self.assistant_state.first_messages.pop_front() {
            self.restore_first_message(first, window, cx);
        }
        self.finish_assistant_replies(None, None, cx);
    }

    pub(super) fn restore_first_message(
        &mut self,
        first: FirstMessage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.restore_draft(ComposerTarget::Tab(first.tab_id), first.text, window, cx);
        if !first.mentions.is_empty() {
            self.assistant_state
                .draft_mentions
                .entry(ComposerTarget::Tab(first.tab_id))
                .or_default()
                .extend(first.mentions);
        }
        self.assistant_state
            .draft_modes
            .insert(first.tab_id, first.mode);
    }

    /// Puts the text of a message that Codex did not take before the draft
    /// of `target`.
    pub(super) fn restore_draft(
        &mut self,
        target: ComposerTarget,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.assistant_state.composer_target.as_ref() == Some(&target) {
            let current = self.assistant_composer(cx).read(cx).value().to_string();
            let text = if current.is_empty() {
                text
            } else {
                format!("{text}\n{current}")
            };
            self.assistant_composer(cx)
                .update(cx, |composer, cx| composer.set_value(text, window, cx));
        } else {
            let text = match self.assistant_state.drafts.remove(&target) {
                Some(draft) if !draft.is_empty() => format!("{text}\n{draft}"),
                _ => text,
            };
            self.assistant_state.drafts.insert(target, text);
        }
    }

    /// Puts the oldest sent message of a conversation back in its message
    /// field after Codex rejects it.
    pub(super) fn restore_sent_message(
        &mut self,
        thread_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let run = self.thread_run_mut(thread_id);
        // A queued message names its entry.
        let starting = run.starting_entry.take();
        let Some(sent) = run.sent_messages.pop_front() else {
            return;
        };
        let target_entry_id = starting.or(sent.entry_id);
        if let Some(entries) = self.assistant_state.transcripts.get_mut(thread_id)
            && let Some(position) = entries.iter().rposition(|entry| match target_entry_id {
                Some(id) => entry.id == id,
                None => entry.speaker == Speaker::User && *entry.text() == sent.text,
            })
        {
            entries.remove(position);
        }
        if !sent.is_retry {
            self.restore_draft(self.conversation_target(thread_id), sent.text, window, cx);
        }
    }

    pub(super) fn load_older_assistant_messages(&mut self, cx: &mut Context<Self>) {
        let Some(thread_id) = self.displayed_thread() else {
            return;
        };
        let Some(cursor) = self.assistant_state.older_cursors.get(&thread_id).cloned() else {
            return;
        };
        if self
            .assistant_state
            .loaded_cursors
            .entry(thread_id.clone())
            .or_default()
            .contains(&cursor)
        {
            self.assistant_state.older_cursors.remove(&thread_id);
            self.assistant_state.notice = Some(AssistantNotice::warning(
                "The harness repeated a conversation page. Older messages cannot be loaded.",
            ));
            cx.notify();
            return;
        }
        if self.thread_run(&thread_id).is_some_and(|run| {
            run.loading_older || run.active_turn.is_some() || run.pending_query.is_some()
        }) {
            return;
        }
        // A conversation that shows from its saved transcript loads in the
        // harness first.
        if !self.resume_assistant_thread(&thread_id, cx) {
            return;
        }
        if self.assistant_command(
            AssistantCommand::ReadOlder {
                thread_id: thread_id.clone(),
                cursor: cursor.clone(),
            },
            cx,
        ) {
            self.assistant_state
                .loaded_cursors
                .entry(thread_id.clone())
                .or_default()
                .insert(cursor);
            self.thread_run_mut(&thread_id).loading_older = true;
            cx.notify();
        }
    }

    /// Opens a new query tab for a new conversation. Codex creates the
    /// conversation when you send the first message.
    pub(in crate::ui) fn create_assistant_conversation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog_open() {
            return;
        }
        let index = self.add_tab(self.active_profile(), window, cx);
        self.assistant_state
            .new_conversation_tabs
            .insert(self.tabs[index].saved.id);
        self.activate(index, window, cx);
        self.focus_assistant_composer(window, cx);
    }

    /// Forks the displayed conversation up to `up_to_entry_id` into a new query
    /// tab, copying the current tab's SQL and seeding the new conversation with
    /// a bounded transcript prefix on its first turn.
    pub(in crate::ui) fn fork_assistant_conversation(
        &mut self,
        source_thread: Option<&str>,
        up_to_entry_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog_open() {
            return;
        }
        let (source_title, source_mode, source_profile, source_sql, source_entries) =
            if let Some(thread_id) = source_thread {
                let Some(conversation) = self.assistant.conversation(thread_id) else {
                    return;
                };
                let tab_index = self.thread_tab_index(thread_id);
                let profile = tab_index
                    .and_then(|idx| self.tabs[idx].saved.profile)
                    .or(conversation.detached_profile)
                    .filter(|id| self.profiles.iter().any(|p| p.id == *id))
                    .or_else(|| self.active_profile());
                let sql = tab_index
                    .map(|idx| self.tabs[idx].input.read(cx).value().to_string())
                    .unwrap_or_default();
                let Some(entries) = self.assistant_state.transcripts.get(thread_id) else {
                    return;
                };
                (
                    conversation.title.clone(),
                    conversation.execution_mode,
                    profile,
                    sql,
                    entries.as_slice(),
                )
            } else {
                let Some(tab_id) = self.active_tab_id() else {
                    return;
                };
                let Some(fork) = self.assistant_state.pending_forks.get(&tab_id) else {
                    return;
                };
                let profile = self.tabs[self.active].saved.profile;
                let sql = self.tabs[self.active].input.read(cx).value().to_string();
                let mode = self
                    .assistant_state
                    .draft_modes
                    .get(&tab_id)
                    .copied()
                    .unwrap_or(self.settings.assistant.default_execution_mode);
                (
                    fork.title.clone(),
                    mode,
                    profile,
                    sql,
                    fork.entries.as_slice(),
                )
            };
        let Some(pos) = source_entries
            .iter()
            .position(|entry| entry.id == up_to_entry_id)
        else {
            return;
        };
        let prefix_slice = &source_entries[..=pos];
        let cloned_entries: Vec<TranscriptEntry> = prefix_slice
            .iter()
            .map(TranscriptEntry::cloned_for_fork)
            .collect();
        let context_messages: Vec<(&str, &str)> = prefix_slice
            .iter()
            .filter(|entry| entry.tool.is_none())
            .filter_map(|entry| match entry.speaker {
                Speaker::User => Some(("User", entry.text())),
                Speaker::Assistant => Some(("Assistant", entry.text())),
                Speaker::Activity | Speaker::Error => None,
            })
            .collect();
        let prior_context = crate::assistant::broker::build_fork_context(&context_messages);
        let fork_title = fork_conversation_title(&source_title);

        let index = self.add_tab(source_profile, window, cx);
        let new_tab_id = self.tabs[index].saved.id;
        if !source_sql.is_empty() {
            let editor = self.tabs[index].input.clone();
            editor.update(cx, |editor, cx| {
                editor.replace_all(source_sql, window, cx);
            });
            self.tabs[index].revision = self.tabs[index].revision.saturating_add(1);
        }
        self.name_assistant_tab(new_tab_id, &fork_title);
        self.assistant_state
            .draft_modes
            .insert(new_tab_id, source_mode);
        self.assistant_state.pending_forks.insert(
            new_tab_id,
            PendingFork {
                title: fork_title,
                entries: cloned_entries,
                prior_context,
            },
        );
        self.assistant_state.browsed_thread = None;
        self.activate(index, window, cx);
        self.focus_assistant_composer(window, cx);
        self.changed(cx);
    }

    pub(super) fn name_assistant_tab(&mut self, tab_id: Uuid, title: &str) {
        let Some(index) = self.tabs.iter().position(|tab| tab.saved.id == tab_id) else {
            return;
        };
        let profile = self.tabs[index].saved.profile;
        if let Some(title) = conversation_tab_title(title, |candidate| {
            self.tabs.iter().enumerate().any(|(other, tab)| {
                other != index && tab.saved.profile == profile && tab.saved.title == candidate
            })
        }) {
            self.tabs[index].saved.title = title;
        }
    }

    /// Selects a tab without a conversation and opens the pane for it. The
    /// first message starts the conversation in this tab.
    pub(in crate::ui) fn start_tab_conversation(
        &mut self,
        tab_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog_open() || self.tab_assistant_status(tab_id).is_some() {
            return;
        }
        let Some(index) = self.tabs.iter().position(|tab| tab.saved.id == tab_id) else {
            return;
        };
        self.activate(index, window, cx);
        if self.assistant_state.open {
            self.focus_assistant_composer(window, cx);
        } else {
            self.toggle_assistant(window, cx);
        }
    }

    pub(super) fn focus_assistant_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.assistant_state.open {
            self.assistant_composer(cx)
                .update(cx, |composer, cx| composer.focus(window, cx));
        }
    }

    /// The message field of the pane.
    pub(in crate::ui) fn assistant_composer(&self, cx: &App) -> Entity<TextareaState> {
        self.assistant_pane.read(cx).composer().clone()
    }

    /// Shows the end of the transcript, which then follows new text.
    pub(super) fn scroll_assistant_to_bottom(&self, cx: &mut App) {
        self.assistant_pane
            .update(cx, |pane, cx| pane.scroll_to_end(cx));
    }

    /// Gives the pane the rows of the shown transcript after a change that
    /// Qrow does not render.
    pub(super) fn sync_assistant_pane(&self, cx: &mut App) {
        let rows = self.assistant_rows();
        self.assistant_pane
            .update(cx, |pane, cx| pane.sync_rows(rows, cx));
    }

    pub(super) fn begin_assistant_rename(
        &mut self,
        thread_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog_open() {
            return;
        }
        let Some(conversation) = self
            .assistant
            .conversations
            .iter()
            .find(|conversation| conversation.thread_id == thread_id)
        else {
            return;
        };
        let title = conversation.title.clone();
        self.assistant_state.rename_form = Some(ConversationEditor {
            thread_id: thread_id.to_owned(),
            title: cx.new(|cx| InputState::new(window, cx).default_value(title)),
            error: None,
        });
        self.open_rename_dialog(CONVERSATION_RENAME, window, cx);
        cx.notify();
    }

    pub(super) fn save_assistant_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.assistant_state.rename_form.as_mut() else {
            return;
        };
        let id = form.thread_id.clone();
        let title = form.title.read(cx).value().trim().to_owned();
        if title.is_empty() || title.chars().count() > MAX_ASSISTANT_CONVERSATION_TITLE {
            form.error = Some(format!(
                "Conversation name must have 1 to {MAX_ASSISTANT_CONVERSATION_TITLE} characters."
            ));
            cx.notify();
            return;
        }
        // A conversation of another harness keeps its title in Qrow only.
        if !self.conversation_runs(&id) {
            self.apply_assistant_rename(&id, &title, cx);
            self.assistant_state.rename_form = None;
            window.close_dialog(cx);
            return;
        }
        if !self.assistant_command(
            AssistantCommand::Rename {
                thread_id: id.clone(),
                title: title.clone(),
            },
            cx,
        ) {
            if let Some(form) = self.assistant_state.rename_form.as_mut() {
                form.error = Some(format!(
                    "{} is not connected. Reconnect and try again.",
                    self.settings.assistant.harness.name()
                ));
            }
            cx.notify();
            return;
        }
        // Codex cancels a title that is still generating.
        self.assistant_state.regenerating_titles.remove(&id);
        self.assistant_state.pending_titles.remove(&id);
        self.assistant_state.title_history_reads.remove(&id);
        self.assistant_state.pending_rename = Some((id, title));
        self.assistant_state.rename_form = None;
        // Programmatic close_dialog does not invoke Dialog::on_close.
        window.close_dialog(cx);
        cx.notify();
    }

    /// Asks Codex for a new title, also when the user set the current title.
    pub(super) fn regenerate_assistant_title(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if !self
            .assistant_state
            .regenerating_titles
            .insert(thread_id.to_owned())
        {
            return;
        }
        let has_messages = self
            .assistant_state
            .transcripts
            .get(thread_id)
            .is_some_and(|entries| entries.iter().any(|entry| entry.speaker == Speaker::User));
        let requested = if has_messages {
            self.send_assistant_title_request(thread_id, cx)
        } else if self.load_local_transcript(thread_id, cx) {
            // The title request waits for the saved messages.
            self.assistant_state
                .title_history_reads
                .insert(thread_id.to_owned());
            true
        } else {
            // Qrow loads a conversation's messages when you open it.
            self.assistant_state
                .title_history_reads
                .insert(thread_id.to_owned());
            self.assistant_command(AssistantCommand::Read(thread_id.to_owned()), cx)
        };
        if !requested {
            self.assistant_state.regenerating_titles.remove(thread_id);
            self.assistant_state.title_history_reads.remove(thread_id);
        }
        cx.notify();
    }

    pub(super) fn confirm_assistant_delete(
        &mut self,
        thread_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Save a retained focus target before the popup menu is dismissed.
        let restore = self.tabs[self.active].input.read(cx).focus_handle(cx);
        restore.focus(window, cx);
        let weak = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let confirm = weak.clone();
            let id = thread_id.clone();
            alert
                .title("Delete assistant conversation?")
                .description("Queries, logs, and results will not be lost.")
                .footer(
                    DialogFooter::new()
                        .justify_end()
                        .child(
                            Button::new("cancel-delete-assistant-conversation")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("confirm-delete-assistant-conversation")
                                .with_variant(ButtonVariant::Danger)
                                .label("Delete")
                                .on_click(move |_, window, cx| {
                                    let _ = confirm.update(cx, |this, cx| {
                                        this.delete_assistant_conversation(&id, window, cx);
                                    });
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }

    /// Deletes a conversation in its harness. The harness that does not run
    /// keeps a Codex conversation; Qrow deletes the files of a Claude Code
    /// conversation itself.
    fn delete_assistant_conversation(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.conversation_runs(id) {
            self.assistant_command(AssistantCommand::Delete(id.to_owned()), cx);
            return;
        }
        if self.conversation_harness(id) == AssistantHarness::Claude && !self.demo {
            let session = id.to_owned();
            cx.background_spawn(async move {
                if let Err(error) = crate::assistant::delete_saved_session(&session) {
                    eprintln!("Could not delete a Claude Code session: {error:#}");
                }
            })
            .detach();
        }
        self.remove_assistant_conversation(id, window, cx);
    }

    /// Toggles the pinned state of a conversation and keeps it scrolled into
    /// view in the thread list.
    pub(in crate::ui) fn toggle_assistant_pinned(
        &mut self,
        thread_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(conversation) = self.assistant.conversation_mut(thread_id) else {
            return;
        };
        conversation.pinned = !conversation.pinned;
        self.changed(cx);
        if let Some(index) = self
            .assistant_pane
            .read(cx)
            .listed_conversations(self, cx)
            .iter()
            .position(|(conversation, _)| conversation.thread_id == thread_id)
        {
            self.assistant_pane
                .read(cx)
                .reveal_listed_conversation(index);
        }
    }

    /// Builds the actions of the pane header menu and the thread list context
    /// menu.
    pub(super) fn conversation_menu(
        &self,
        thread_id: &str,
        handle: &WeakEntity<Qrow>,
    ) -> ConversationMenu {
        let busy = self.thread_status(thread_id).busy();
        let pinned = self
            .assistant
            .conversation(thread_id)
            .is_some_and(|conversation| conversation.pinned);
        let id = thread_id.to_owned();
        ConversationMenu {
            busy,
            pinned,
            can_regenerate: !busy
                && !self.assistant_state.unstarted_threads.contains(thread_id)
                && !self.assistant_state.regenerating_titles.contains(thread_id),
            toggle_pin: Rc::new(on_qrow(handle, {
                let id = id.clone();
                move |this, _: &ClickEvent, _, cx| {
                    this.toggle_assistant_pinned(&id, cx);
                }
            })),
            rename: Rc::new(on_qrow(handle, {
                let id = id.clone();
                move |this, _: &ClickEvent, window, cx| {
                    this.begin_assistant_rename(&id, window, cx);
                }
            })),
            regenerate: Rc::new(on_qrow(handle, {
                let id = id.clone();
                move |this, _: &ClickEvent, _, cx| this.regenerate_assistant_title(&id, cx)
            })),
            delete: Rc::new(on_qrow(handle, move |this, _: &ClickEvent, window, cx| {
                this.confirm_assistant_delete(id.clone(), window, cx);
            })),
        }
    }

    /// Shows a conversation. A closed conversation stays detached until its
    /// next message needs a query tab.
    pub(in crate::ui) fn select_assistant_thread(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog_open() {
            return;
        }
        if self.assistant.conversation(id).is_none() {
            return;
        }
        if let Some(index) = self.thread_tab_index(id) {
            self.activate(index, window, cx);
        } else {
            self.assistant_state.browsed_thread = Some(id.to_owned());
            self.show_assistant_composer(Some(ComposerTarget::Detached(id.to_owned())), window, cx);
            self.load_assistant_thread(id, cx);
        }
        self.assistant_pane
            .update(cx, |pane, cx| pane.thread_selected(cx));
        if self.assistant_transcript_visible(window, cx) {
            self.thread_run_mut(id).unread = None;
        }
        self.scroll_assistant_to_bottom(cx);
        self.focus_assistant_composer(window, cx);
        self.changed(cx);
    }

    /// Asks Codex for a title while the conversation still has the temporary title.
    pub(super) fn request_assistant_title(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if self.assistant.conversations.iter().any(|conversation| {
            conversation.thread_id == thread_id
                && conversation.title_source == AssistantTitleSource::Temporary
        }) && !self.assistant_state.pending_titles.contains(thread_id)
        {
            self.send_assistant_title_request(thread_id, cx);
        }
    }

    pub(in crate::ui) fn assistant_title_generating(&self, thread_id: &str) -> bool {
        self.assistant_state.pending_titles.contains(thread_id)
            || self.assistant_state.regenerating_titles.contains(thread_id)
    }

    /// Sends the loaded messages of a conversation to Codex for a title.
    /// Returns false when the conversation has no user message or Codex is
    /// not connected.
    pub(super) fn send_assistant_title_request(
        &mut self,
        thread_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let messages: Vec<_> = self
            .assistant_state
            .transcripts
            .get(thread_id)
            .into_iter()
            .flatten()
            .filter_map(|entry| match entry.speaker {
                Speaker::User => Some(("user", entry.text().to_string())),
                Speaker::Assistant => Some(("assistant", entry.text().to_string())),
                Speaker::Activity | Speaker::Error => None,
            })
            .collect();
        if !messages.iter().any(|(role, _)| *role == "user") {
            return false;
        }
        let model = self.assistant_state.snapshot.as_ref().and_then(|snapshot| {
            self.settings
                .assistant
                .choice()
                .model
                .as_deref()
                .and_then(|id| snapshot.models().iter().find(|model| model.id() == id))
                .or_else(|| snapshot.models().iter().find(|model| model.is_default()))
        });
        // A title needs little reasoning. Models without this level use their default.
        let reasoning_effort = model
            .and_then(|model| {
                model
                    .reasoning_efforts()
                    .iter()
                    .find(|effort| effort.id() == "low")
            })
            .map(|effort| effort.id().to_owned());
        let requested = self.assistant_command(
            AssistantCommand::GenerateTitle(TitleRequest {
                thread_id: thread_id.to_owned(),
                messages,
                model: self.settings.assistant.choice().model.clone(),
                reasoning_effort,
            }),
            cx,
        );
        if requested {
            self.assistant_state
                .pending_titles
                .insert(thread_id.to_owned());
            cx.notify();
        }
        requested
    }
}

/// Builds a bounded title for a forked conversation.
fn fork_conversation_title(source_title: &str) -> String {
    const SUFFIX: &str = " (fork)";
    let base = source_title.trim();
    let base = base.strip_suffix(SUFFIX).unwrap_or(base);
    let base = if base.is_empty() {
        "Conversation"
    } else {
        base
    };
    let max_base = MAX_ASSISTANT_CONVERSATION_TITLE.saturating_sub(SUFFIX.chars().count());
    let truncated: String = base.chars().take(max_base).collect();
    format!("{}{SUFFIX}", truncated.trim_end())
}
