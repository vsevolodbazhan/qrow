//! Codex events: replies, history, titles, tool calls, and failures.
use super::*;

impl Qrow {
    /// Shows a web search of the harness as a card in its turn. The first
    /// event adds the card, and the end of the search updates it. A search
    /// also makes the queries of its turn wait for approval.
    fn record_web_search(&mut self, search: WebSearch, cx: &mut Context<Self>) {
        let WebSearch {
            thread_id,
            turn_id,
            id,
            query,
            status,
        } = search;
        if self.assistant.conversation(&thread_id).is_none()
            || self
                .thread_run(&thread_id)
                .and_then(|run| run.active_turn.as_deref())
                != Some(turn_id.as_str())
        {
            return;
        }
        let state = match &status {
            WebSearchStatus::Running => ToolState::Running("Searching".into()),
            WebSearchStatus::Completed(links) => ToolState::Done(match links.len() {
                0 => None,
                1 => Some("1 link".into()),
                count => Some(format!("{count} links")),
            }),
            WebSearchStatus::Failed(_) => ToolState::Failed,
        };
        let detail = web_search_detail(&query, &status);
        let subject = single_line_preview(&query, 60);
        let structured = crate::assistant::transcripts::StoredToolDetail::WebSearch {
            query,
            links: match &status {
                WebSearchStatus::Completed(links) => links
                    .iter()
                    .map(|link| crate::assistant::transcripts::StoredWebLink {
                        title: link.title.clone(),
                        url: link.url.clone(),
                    })
                    .collect(),
                _ => Vec::new(),
            },
            error: match &status {
                WebSearchStatus::Failed(error) => Some(error.clone()),
                _ => None,
            },
        };
        let run = self.thread_run_mut(&thread_id);
        run.web_search_turn = Some(turn_id.clone());
        if let Some(pending) = &mut run.pending_query
            && pending.call.turn_id == turn_id
        {
            pending.held_after_web_search = true;
        }
        let card = if matches!(status, WebSearchStatus::Running) {
            run.web_searches.get(&id).copied()
        } else {
            run.web_searches.remove(&id)
        };
        let entries = self
            .assistant_state
            .transcripts
            .entry(thread_id.clone())
            .or_default();
        match card.and_then(|card| entries.iter_mut().find(|entry| entry.id == card)) {
            Some(entry) => {
                entry.detail = Some(detail);
                entry.structured = Some(structured);
                if let Some(tool) = &mut entry.tool {
                    tool.subject = subject;
                }
                entry.set_tool_state(state);
            }
            None => {
                let running = matches!(state, ToolState::Running(_));
                let tool = ToolActivity {
                    kind: ToolKind::WebSearch,
                    subject,
                    target: None,
                    state,
                };
                let entry = TranscriptEntry::tool(tool, turn_id)
                    .with_detail(detail)
                    .with_structured(structured)
                    .appearing(cx.background_executor().now());
                if running {
                    self.thread_run_mut(&thread_id)
                        .web_searches
                        .insert(id, entry.id);
                }
                self.assistant_state
                    .transcripts
                    .entry(thread_id.clone())
                    .or_default()
                    .push(entry);
                if self.displayed_thread().as_deref() == Some(thread_id.as_str()) {
                    self.scroll_assistant_to_bottom(cx);
                }
            }
        }
        self.schedule_transcript_save(cx);
        cx.notify();
    }

    /// Shows the web searches in `cards` as cancelled. Their turn ended or
    /// their harness stopped before they gave a result.
    pub(super) fn cancel_web_search_cards(
        &mut self,
        thread_id: &str,
        cards: &BTreeMap<String, Uuid>,
    ) {
        if cards.is_empty() {
            return;
        }
        if let Some(entries) = self.assistant_state.transcripts.get_mut(thread_id) {
            for entry in entries
                .iter_mut()
                .filter(|entry| cards.values().any(|id| *id == entry.id))
            {
                entry.set_tool_state(ToolState::Cancelled);
            }
        }
        self.save_transcripts(Some(thread_id));
    }

    /// Gives a conversation the title that the user chose.
    pub(super) fn apply_assistant_rename(&mut self, id: &str, title: &str, cx: &mut Context<Self>) {
        let Some(conversation) = self
            .assistant
            .conversations
            .iter_mut()
            .find(|conversation| conversation.thread_id == id)
        else {
            return;
        };
        let tab_to_name = conversation
            .title_follows_conversation
            .then_some(conversation.tab_id)
            .flatten();
        conversation.title = title.to_owned();
        conversation.title_source = AssistantTitleSource::User;
        if let Some(tab_id) = tab_to_name {
            self.name_assistant_tab(tab_id, title);
        }
        self.changed(cx);
    }

    /// Removes a deleted conversation and its saved transcript. The tab
    /// stays open without a conversation.
    pub(super) fn remove_assistant_conversation(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = id.to_owned();
        if self.assistant_state.browsed_thread.as_deref() == Some(id.as_str()) {
            self.assistant_state.browsed_thread = None;
            self.show_assistant_composer(self.active_tab_id().map(ComposerTarget::Tab), window, cx);
        }
        self.assistant_state
            .drafts
            .remove(&ComposerTarget::Detached(id.clone()));
        self.assistant_state.runs.remove(&id);
        self.assistant_state.loaded_threads.remove(&id);
        self.assistant_state.older_cursors.remove(&id);
        self.assistant_state.loaded_cursors.remove(&id);
        self.assistant
            .conversations
            .retain(|conversation| conversation.thread_id != id);
        self.assistant_state.transcripts.remove(&id);
        self.assistant_state.unstarted_threads.remove(&id);
        self.assistant_state.regenerating_titles.remove(&id);
        self.assistant_state.pending_titles.remove(&id);
        self.assistant_state.title_history_reads.remove(&id);
        self.delete_local_transcript(&id);
        self.assistant_pane
            .update(cx, |pane, cx| pane.refresh_transcript_search(cx));
        self.changed(cx);
    }

    pub(in crate::ui) fn tick_assistant(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let events: Vec<_> = self
            .assistant_state
            .service
            .as_ref()
            .map(|service| service.events.try_iter().collect())
            .unwrap_or_default();
        let changed = !events.is_empty();
        if changed {
            self.note_codex_activity(cx);
        }
        let mut workspace_changed = false;
        for event in events {
            // A streamed part changes only the transcript, unless it changes
            // the state of its conversation. The pane renders it alone.
            let streamed = match &event {
                AssistantServiceEvent::Harness(AssistantEvent::MessageDelta {
                    thread_id, ..
                }) => Some((thread_id.clone(), self.thread_status(thread_id))),
                _ => None,
            };
            self.handle_assistant_event(event, window, cx);
            workspace_changed |=
                streamed.is_none_or(|(thread, status)| self.thread_status(&thread) != status);
        }
        self.tick_assistant_queries(cx);
        if changed {
            self.sync_assistant_pane(cx);
            self.schedule_transcript_save(cx);
        }
        if workspace_changed {
            cx.notify();
        }
        workspace_changed
    }

    pub(super) fn update_assistant_snapshot(
        &mut self,
        snapshot: HarnessSnapshot,
        initial: bool,
        cx: &mut Context<Self>,
    ) {
        self.assistant_state.status = if snapshot.account().kind().signed_in() {
            Status::Ready
        } else {
            Status::SignInRequired
        };
        if matches!(self.assistant_state.status, Status::Ready) {
            self.assistant_state.sign_in = SignIn::Idle;
        }
        self.assistant_state.snapshot = Some(snapshot);
        self.reconcile_assistant_settings(cx);
        if initial {
            // A new Codex process cannot resume conversations without a turn.
            let unstarted = std::mem::take(&mut self.assistant_state.unstarted_threads);
            if !unstarted.is_empty() {
                self.assistant.remove_unstarted(&unstarted);
                self.assistant_state
                    .transcripts
                    .retain(|thread, _| !unstarted.contains(thread));
                self.changed(cx);
            }
        }
        if initial {
            self.assistant_state.loaded_threads.clear();
        }
        if let Some(thread) = self.displayed_thread() {
            self.load_assistant_thread(&thread, cx);
        }
    }

    pub(super) fn handle_assistant_event(
        &mut self,
        event: AssistantServiceEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            AssistantServiceEvent::Ready(snapshot) => {
                self.update_assistant_snapshot(snapshot, true, cx)
            }
            AssistantServiceEvent::Snapshot(snapshot) => {
                self.update_assistant_snapshot(snapshot, false, cx)
            }
            AssistantServiceEvent::Created(conversation) => {
                // Codex creates conversations in the order of the requests.
                let Some(first) = self.assistant_state.first_messages.pop_front() else {
                    return;
                };
                let id = conversation.id;
                self.assistant_state.loaded_threads.insert(id.clone());
                self.track_local_transcript(&id);
                self.assistant_state.unstarted_threads.insert(id.clone());
                if !self.tabs.iter().any(|tab| tab.saved.id == first.tab_id)
                    || self.assistant.conversation_for_tab(first.tab_id).is_some()
                {
                    // Codex does not keep a conversation without a turn.
                    return;
                }
                let mut entry = AssistantConversation::new(id.clone(), first.mode);
                entry.harness = self
                    .assistant_state
                    .harness
                    .unwrap_or(self.settings.assistant.harness);
                entry.last_activity = unix_now_seconds();
                entry.tab_id = Some(first.tab_id);
                entry.title_follows_conversation = self
                    .assistant_state
                    .new_conversation_tabs
                    .remove(&first.tab_id);
                let pending_fork = self.assistant_state.pending_forks.remove(&first.tab_id);
                if let Some(fork) = &pending_fork {
                    entry.title = fork.title.clone();
                    entry.title_source = AssistantTitleSource::User;
                    entry.fork_context = fork.prior_context.clone();
                    self.assistant_state
                        .transcripts
                        .insert(id.clone(), fork.entries.clone());
                }
                self.assistant.conversations.push(entry);
                if !self.send_assistant_message_with_mentions(
                    &id,
                    first.text.clone(),
                    first.mentions.clone(),
                    false,
                    None,
                    cx,
                ) {
                    if let Some(fork) = pending_fork {
                        self.assistant_state.loaded_threads.remove(&id);
                        self.assistant_state.local.remove(&id);
                        self.assistant_state.transcripts.remove(&id);
                        self.assistant_state.unstarted_threads.remove(&id);
                        self.assistant_state.runs.remove(&id);
                        self.assistant
                            .conversations
                            .retain(|conversation| conversation.thread_id != id);
                        self.assistant_state
                            .pending_forks
                            .insert(first.tab_id, fork);
                    }
                    self.restore_first_message(first, window, cx);
                } else if let Some(fork) = pending_fork {
                    // Keep the fork provisional until TurnStarted confirms the
                    // harness accepted the first turn.
                    self.thread_run_mut(&id).pending_fork_restore = Some(PendingForkRestore {
                        tab_id: first.tab_id,
                        fork,
                        mode: first.mode,
                        mentions: first.mentions,
                    });
                }
                if self.displayed_thread().as_deref() == Some(id.as_str()) {
                    self.scroll_assistant_to_bottom(cx);
                }
                self.changed(cx);
            }
            AssistantServiceEvent::Resumed(conversation) => {
                // A saved transcript already shows the conversation.
                if !self.local_transcript_shows(&conversation.id) && self.harness_features().history
                {
                    self.assistant_command(AssistantCommand::Read(conversation.id), cx);
                }
            }
            AssistantServiceEvent::History(history) => {
                let thread = history.conversation.id;
                // A conversation that shows from its saved transcript keeps
                // the boundary of the history that it has. A later read of
                // the latest page does not move it.
                if !self.local_transcript_shows(&thread) {
                    match history.older_cursor {
                        Some(cursor) => {
                            if !self.assistant_state.loaded_cursors.contains_key(&thread) {
                                self.assistant_state
                                    .older_cursors
                                    .insert(thread.clone(), cursor);
                            }
                        }
                        None => {
                            self.assistant_state.older_cursors.remove(&thread);
                        }
                    }
                }
                let selected = self.displayed_thread().as_deref() == Some(thread.as_str());
                let thread_id = thread.clone();
                let entries = self.assistant_state.transcripts.entry(thread).or_default();
                let previous_count = entries.len();
                merge_history(entries, history.turns);
                if selected && entries.len() > previous_count {
                    self.scroll_assistant_to_bottom(cx);
                }
                // From now on Qrow keeps the transcript, also the history
                // that the harness gave for a conversation without a file.
                self.track_local_transcript(&thread_id);
                self.save_transcripts(Some(&thread_id));
                // The final text of a reply can be longer than the streamed text.
                self.reveal_assistant_replies(cx);
                if self.assistant_state.title_history_reads.remove(&thread_id)
                    && !self.send_assistant_title_request(&thread_id, cx)
                {
                    self.assistant_state.regenerating_titles.remove(&thread_id);
                    self.assistant_state.notice = Some(AssistantNotice::info(
                        "This conversation has no messages for a title.",
                    ));
                }
            }
            AssistantServiceEvent::HistoryPage(page) => {
                self.thread_run_mut(&page.thread_id).loading_older = false;
                if let Some(cursor) = page.older_cursor {
                    self.assistant_state
                        .older_cursors
                        .insert(page.thread_id.clone(), cursor);
                } else {
                    self.assistant_state.older_cursors.remove(&page.thread_id);
                }
                let older: Vec<_> = page
                    .turns
                    .into_iter()
                    .flat_map(|turn| {
                        turn.items.into_iter().filter_map(move |item| {
                            let (speaker, text) = history_item_text(&item)?;
                            Some(TranscriptEntry::new(
                                if speaker == "user" {
                                    Speaker::User
                                } else {
                                    Speaker::Assistant
                                },
                                text,
                                Some(turn.id.clone()),
                            ))
                        })
                    })
                    .collect();
                self.assistant_state
                    .transcripts
                    .entry(page.thread_id)
                    .or_default()
                    .splice(0..0, older);
            }
            AssistantServiceEvent::Steered(thread_id) => {
                self.thread_run_mut(&thread_id).sent_messages.pop_front();
                self.acknowledge_notes(&thread_id, true, cx);
            }
            AssistantServiceEvent::TurnStarted { thread_id, turn } => {
                let started = self.thread_run_mut(&thread_id).sent_messages.pop_front();
                self.acknowledge_notes(&thread_id, true, cx);
                let was_unstarted = self.assistant_state.unstarted_threads.remove(&thread_id);
                let starting = self.thread_run_mut(&thread_id).starting_entry.take();
                let target_entry_id =
                    starting.or_else(|| started.as_ref().and_then(|m| m.entry_id));
                if let Some(entry) = self
                    .assistant_state
                    .transcripts
                    .get_mut(&thread_id)
                    .and_then(|entries| {
                        entries
                            .iter_mut()
                            .rev()
                            .find(|entry| match target_entry_id {
                                Some(id) => entry.id == id,
                                None => entry.speaker == Speaker::User && entry.turn_id.is_none(),
                            })
                    })
                {
                    entry.turn_id = Some(turn.id.clone());
                }
                let run = self.thread_run_mut(&thread_id);
                run.active_turn = Some(turn.id.clone());
                let (started_prompt, started_mentions) = match started {
                    Some(msg) => (Some(msg.text), msg.mentions),
                    None => (None, Vec::new()),
                };
                run.active_turn_prompt = started_prompt;
                run.active_turn_mentions = started_mentions;
                let confirmed_fork = run.pending_fork_restore.take().is_some();
                if let Some(target) = &mut run.target {
                    target.turn_id = turn.id;
                }
                if was_unstarted || confirmed_fork {
                    self.schedule_transcript_save(cx);
                }
                if self.displayed_thread().as_deref() == Some(thread_id.as_str()) {
                    self.scroll_assistant_to_bottom(cx);
                }
            }
            AssistantServiceEvent::Harness(AssistantEvent::MessageDelta {
                thread_id,
                turn_id,
                text,
            }) => {
                let selected = self.displayed_thread().as_deref() == Some(thread_id.as_str());
                if !text.is_empty() {
                    self.thread_run_mut(&thread_id).pending_reply = false;
                }
                let reply = self
                    .thread_run(&thread_id)
                    .and_then(|run| run.reply_message);
                let entries = self
                    .assistant_state
                    .transcripts
                    .entry(thread_id.clone())
                    .or_default();
                let (new_message, reply) = if let Some(last) = entries.last_mut().filter(|entry| {
                    entry.speaker == Speaker::Assistant
                        && entry.turn_id.as_deref() == Some(&turn_id)
                }) {
                    // The next reply message of the turn is a new paragraph.
                    let reply = match reply {
                        Some(reply) if reply.entry == last.id && reply.completed => {
                            last.push_text("\n\n");
                            Some(ReplyMessage {
                                entry: last.id,
                                start: last.text().len(),
                                completed: false,
                            })
                        }
                        reply => reply,
                    };
                    last.push_text(&text);
                    (false, reply)
                } else {
                    let entry = TranscriptEntry::streamed(Speaker::Assistant, &text, Some(turn_id));
                    let reply = ReplyMessage {
                        entry: entry.id,
                        start: 0,
                        completed: false,
                    };
                    entries.push(entry);
                    (true, Some(reply))
                };
                self.thread_run_mut(&thread_id).reply_message = reply;
                self.reveal_assistant_replies(cx);
                // The transcript follows a growing reply while you stay at its end.
                if selected && new_message {
                    self.scroll_assistant_to_bottom(cx);
                }
            }
            AssistantServiceEvent::Harness(AssistantEvent::TurnCompleted {
                thread_id,
                turn,
                error,
            }) => {
                let viewed = self.assistant_transcript_visible(window, cx)
                    && self.displayed_thread().as_deref() == Some(thread_id.as_str());
                let run = self.thread_run_mut(&thread_id);
                run.pending_reply = false;
                let mut not_run = None;
                if run
                    .pending_query
                    .as_ref()
                    .is_some_and(|pending| pending.call.turn_id == turn.id)
                {
                    if run
                        .pending_query
                        .as_ref()
                        .is_some_and(|pending| pending.started)
                    {
                        if let Some(pending) = &mut run.pending_query {
                            pending.detached = true;
                        }
                    } else {
                        not_run = run.pending_query.take();
                    }
                }
                run.active_turn = None;
                let failed_turn_prompt = run.active_turn_prompt.take();
                let failed_turn_mentions = std::mem::take(&mut run.active_turn_mentions);
                run.target = None;
                run.web_search_turn = None;
                let searches = std::mem::take(&mut run.web_searches);
                if !viewed {
                    run.unread = Some(if error.is_some() {
                        Unread::Error
                    } else {
                        Unread::Reply
                    });
                }
                if let Some(pending) = not_run {
                    self.record_assistant_query_cancelled(
                        &pending,
                        "The turn ended before the query ran.",
                        cx,
                    );
                }
                self.cancel_web_search_cards(&thread_id, &searches);
                self.finish_assistant_replies(Some(&thread_id), Some(&turn.id), cx);
                // The final text of a reply can be longer than the streamed text.
                if self.harness_features().history {
                    self.assistant_command(AssistantCommand::Read(thread_id.clone()), cx);
                }
                if let Some(position) = self
                    .assistant
                    .conversations
                    .iter()
                    .position(|conversation| conversation.thread_id == thread_id)
                {
                    let mut conversation = self.assistant.conversations.remove(position);
                    conversation.last_activity = unix_now_seconds();
                    self.assistant.conversations.insert(0, conversation);
                    self.changed(cx);
                }
                if let Some(error) = error {
                    self.assistant_state
                        .transcripts
                        .entry(thread_id.clone())
                        .or_default()
                        .push(
                            TranscriptEntry::new(Speaker::Error, error, Some(turn.id))
                                .with_retry_prompt(failed_turn_prompt)
                                .with_mentions(failed_turn_mentions),
                        );
                }
                self.save_transcripts(Some(&thread_id));
                self.send_queued_message(&thread_id, window, cx);
            }
            AssistantServiceEvent::Harness(AssistantEvent::MessageCompleted {
                thread_id,
                turn_id,
                text,
            }) => {
                let reply = self
                    .thread_run(&thread_id)
                    .and_then(|run| run.reply_message);
                let entries = self
                    .assistant_state
                    .transcripts
                    .entry(thread_id.clone())
                    .or_default();
                // Streamed parts can be lost under load. The full text
                // replaces the part of the entry that its parts built. The
                // earlier messages of the turn in the entry stay.
                let reply = match entries.last_mut().filter(|entry| {
                    entry.speaker == Speaker::Assistant
                        && entry.turn_id.as_deref() == Some(turn_id.as_str())
                }) {
                    Some(entry) => {
                        let start = match reply {
                            Some(reply) if reply.entry == entry.id && !reply.completed => {
                                reply.start.min(entry.text().len())
                            }
                            // No part of this message arrived.
                            Some(reply) if reply.entry == entry.id => entry.text().len() + 2,
                            _ => 0,
                        };
                        let earlier = entry
                            .text()
                            .get(..start)
                            .map_or_else(|| format!("{}\n\n", entry.text()), str::to_owned);
                        let full = format!("{earlier}{text}");
                        entry.set_text(full);
                        ReplyMessage {
                            entry: entry.id,
                            start: earlier.len(),
                            completed: true,
                        }
                    }
                    None => {
                        let mut entry =
                            TranscriptEntry::streamed(Speaker::Assistant, &text, Some(turn_id));
                        entry.finish_reply();
                        let reply = ReplyMessage {
                            entry: entry.id,
                            start: 0,
                            completed: true,
                        };
                        entries.push(entry);
                        reply
                    }
                };
                let run = self.thread_run_mut(&thread_id);
                run.reply_message = Some(reply);
                run.pending_reply = false;
                self.reveal_assistant_replies(cx);
            }
            AssistantServiceEvent::Harness(AssistantEvent::TitleChanged { thread_id, title }) => {
                self.assistant_state.pending_titles.remove(&thread_id);
                let regenerated = self.assistant_state.regenerating_titles.remove(&thread_id);
                let mut tab_to_name = None;
                if let Some(conversation) = self
                    .assistant
                    .conversations
                    .iter_mut()
                    .find(|conversation| conversation.thread_id == thread_id)
                    && (regenerated || conversation.title_source != AssistantTitleSource::User)
                {
                    if conversation.title_follows_conversation {
                        tab_to_name = conversation.tab_id;
                    }
                    conversation.title = title.clone();
                    conversation.title_source = AssistantTitleSource::Generated;
                    if let Some(tab_id) = tab_to_name {
                        self.name_assistant_tab(tab_id, &title);
                    }
                    self.changed(cx);
                }
            }
            AssistantServiceEvent::Harness(AssistantEvent::TitleFailed { thread_id }) => {
                self.assistant_state.pending_titles.remove(&thread_id);
                if self.assistant_state.regenerating_titles.remove(&thread_id) {
                    self.assistant_state.notice = Some(AssistantNotice::warning(format!(
                        "{} did not return a title. Try again.",
                        self.settings.assistant.harness.name()
                    )));
                }
            }
            AssistantServiceEvent::Harness(AssistantEvent::ToolCall(call)) => {
                self.handle_assistant_tool(call, window, cx)
            }
            AssistantServiceEvent::Harness(AssistantEvent::WebSearch(search)) => {
                self.record_web_search(search, cx)
            }
            AssistantServiceEvent::Harness(AssistantEvent::Other { method, params }) => {
                if method == "account/login/completed" {
                    let success = params.get("success").and_then(Value::as_bool) == Some(true);
                    self.assistant_state.sign_in.complete(
                        params.get("loginId").and_then(Value::as_str),
                        success,
                        params.get("error").and_then(Value::as_str),
                    );
                    if success {
                        self.assistant_command(AssistantCommand::Refresh, cx);
                    }
                } else if method == "account/updated" {
                    self.assistant_command(AssistantCommand::Refresh, cx);
                }
            }
            AssistantServiceEvent::LoginStarted(login) => {
                if self.assistant_state.sign_in == SignIn::Starting {
                    cx.open_url(&login.url);
                    self.assistant_state.sign_in = SignIn::Waiting {
                        login_id: login.login_id,
                        url: login.url,
                    };
                } else {
                    // The sign-in stopped before Codex answered.
                    self.assistant_command(AssistantCommand::CancelLogin(login.login_id), cx);
                }
            }
            AssistantServiceEvent::Renamed(id) => {
                if let Some((pending_id, title)) = self.assistant_state.pending_rename.take()
                    && pending_id == id
                {
                    self.apply_assistant_rename(&id, &title, cx);
                }
            }
            AssistantServiceEvent::Deleted(id) => {
                self.remove_assistant_conversation(&id, window, cx)
            }
            AssistantServiceEvent::Disconnected(error) => {
                self.assistant_state.sign_in = SignIn::Idle;
                self.assistant_state.status = Status::Disconnected(error);
                self.assistant_state.service = None;
                self.assistant_state.harness = None;
                self.assistant_state.pending_titles.clear();
                self.reset_assistant_runs(window, cx);
            }
            AssistantServiceEvent::Failed {
                operation,
                id,
                error,
            } => {
                if operation == Operation::GenerateTitle {
                    if let Some(thread) = id.as_ref() {
                        self.assistant_state.pending_titles.remove(thread);
                        if self.assistant_state.regenerating_titles.remove(thread) {
                            self.assistant_state.notice = Some(AssistantNotice::error(format!(
                                "Could not regenerate the title: {error}"
                            )));
                        }
                    }
                    // The temporary title stays until another message requests a title.
                    return;
                }
                if operation == Operation::Read
                    && let Some(thread) = id.as_ref()
                    && self.assistant_state.title_history_reads.remove(thread)
                {
                    self.assistant_state.regenerating_titles.remove(thread);
                    self.assistant_state.notice = Some(AssistantNotice::error(format!(
                        "Could not regenerate the title: {error}"
                    )));
                    // The conversation shows its own error when you open it.
                    if self.displayed_thread().as_ref() != Some(thread) {
                        return;
                    }
                }
                if operation == Operation::Login {
                    self.assistant_state.sign_in = SignIn::Failed(error);
                    return;
                }
                if operation == Operation::CancelLogin {
                    // Qrow no longer shows the sign-in. It ends when Codex stops.
                    return;
                }
                if operation == Operation::Rename {
                    self.assistant_state.pending_rename = None;
                }
                if operation == Operation::Create {
                    if let Some(first) = self.assistant_state.first_messages.pop_front() {
                        self.restore_first_message(first, window, cx);
                    }
                    self.assistant_state.notice = Some(AssistantNotice::error(format!(
                        "Could not start the conversation: {error}"
                    )));
                    return;
                }
                if operation == Operation::Resume
                    && let Some(thread) = id.as_ref()
                {
                    // Qrow does not try again in this Codex process, so a tab
                    // change does not add the error again.
                    self.assistant_state.loaded_threads.insert(thread.clone());
                }
                if operation == Operation::ReadOlder {
                    if let Some(thread) = id.as_ref() {
                        self.thread_run_mut(thread).loading_older = false;
                    }
                    if let Some(thread) = id.as_ref()
                        && let Some(cursor) = self.assistant_state.older_cursors.get(thread)
                        && let Some(loaded) = self.assistant_state.loaded_cursors.get_mut(thread)
                    {
                        loaded.remove(cursor);
                        if loaded.is_empty() {
                            self.assistant_state.loaded_cursors.remove(thread);
                        }
                    }
                }
                let mut restored_pending_fork = false;
                if let Some(thread) = id.as_ref()
                    && matches!(operation, Operation::Start | Operation::Steer)
                {
                    // No turn starts, so the messages that wait for one go
                    // back to the message field after the rejected message.
                    if operation == Operation::Start {
                        self.restore_queued_messages(thread, window, cx);
                    }
                    self.restore_sent_message(thread, window, cx);
                    // The record stays unknown, so the next message sends
                    // the notes again.
                    self.acknowledge_notes(thread, false, cx);
                    if operation == Operation::Start
                        && let Some(restore) =
                            self.thread_run_mut(thread).pending_fork_restore.take()
                    {
                        self.rollback_provisional_fork(thread, restore, window, cx);
                        self.assistant_state.notice = Some(AssistantNotice::error(error.clone()));
                        self.changed(cx);
                        restored_pending_fork = true;
                    }
                }
                if restored_pending_fork {
                    return;
                }
                if let Some(thread) = id.as_ref() {
                    let run = self.thread_run_mut(thread);
                    match operation {
                        Operation::Start => {
                            run.active_turn = None;
                            run.active_turn_prompt = None;
                            run.pending_reply = false;
                            run.target = None;
                            run.pending_query = None;
                        }
                        // The active turn continues without the message, and
                        // it can still wait for a tool answer.
                        Operation::Steer => run.pending_reply = false,
                        _ => {}
                    }
                }
                if operation == Operation::Answer {
                    self.assistant_state.status = Status::Disconnected(error);
                    self.assistant_state.service = None;
                    self.assistant_state.harness = None;
                    self.reset_assistant_runs(window, cx);
                    return;
                }
                if let Some(thread) = id.filter(|_| {
                    matches!(
                        operation,
                        Operation::Start
                            | Operation::Steer
                            | Operation::Interrupt
                            | Operation::Resume
                            | Operation::Read
                            | Operation::ReadOlder
                            | Operation::Delete
                            | Operation::Rename
                    )
                }) {
                    self.assistant_state
                        .transcripts
                        .entry(thread)
                        .or_default()
                        .push(TranscriptEntry::new(Speaker::Error, error, None));
                } else {
                    // Codex still runs. The error does not belong to one
                    // conversation.
                    self.assistant_state.notice = Some(AssistantNotice::error(error));
                }
            }
            _ => {}
        }
    }
}

/// Collapses whitespace into a single-line bounded preview for inline tool subjects.
pub(in crate::ui) fn single_line_preview(text: &str, max_chars: usize) -> Option<String> {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() <= max_chars {
        return Some(collapsed);
    }
    let prefix: String = collapsed
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect();
    Some(format!("{prefix}…"))
}

/// The search text and the links of a web search card.
fn web_search_detail(query: &str, status: &WebSearchStatus) -> String {
    let mut detail = format!("Search:\n{}", if query.is_empty() { "…" } else { query });
    match status {
        WebSearchStatus::Running => {}
        WebSearchStatus::Completed(links) if links.is_empty() => {
            detail.push_str("\n\nNo links.");
        }
        WebSearchStatus::Completed(links) => {
            detail.push_str("\n\nLinks:");
            for link in links {
                detail.push_str(&format!("\n{}\n{}", link.title, link.url));
            }
        }
        WebSearchStatus::Failed(error) => detail.push_str(&format!("\n\nError: {error}")),
    }
    detail
}
