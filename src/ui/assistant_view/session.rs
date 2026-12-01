//! The assistant state of a window: the harness service, the live state of
//! each conversation, and the drafts of the message field.
use super::*;

#[derive(Clone, Debug)]
pub(in crate::ui) enum Status {
    Idle,
    Starting,
    SignInRequired,
    Ready,
    Disconnected(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::ui) enum AssistantNotice {
    Info(String),
    Warning(String),
    Error(String),
}

impl AssistantNotice {
    pub(super) fn info(message: impl Into<String>) -> Self {
        Self::Info(message.into())
    }

    pub(super) fn warning(message: impl Into<String>) -> Self {
        Self::Warning(message.into())
    }

    pub(super) fn error(message: impl Into<String>) -> Self {
        Self::Error(message.into())
    }
}

/// Progress of a browser sign-in. Codex owns the account and the sign-in page.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::ui) enum SignIn {
    #[default]
    Idle,
    /// Qrow asked Codex for the sign-in page.
    Starting,
    /// The sign-in page is open in the browser.
    Waiting {
        login_id: String,
        url: String,
    },
    Failed(String),
}

impl SignIn {
    /// Applies `account/login/completed`. A failure applies only to the sign-in
    /// on screen, because Codex also reports a sign-in that you cancelled or
    /// replaced.
    pub(super) fn complete(&mut self, login_id: Option<&str>, success: bool, error: Option<&str>) {
        if success {
            *self = Self::Idle;
        } else if let Self::Waiting {
            login_id: current, ..
        } = self
            && login_id.is_none_or(|id| id == current)
        {
            *self = Self::Failed(error.unwrap_or("Codex did not give a reason.").to_owned());
        }
    }
}

pub(in crate::ui) struct PendingQuery {
    pub call: ToolCall,
    pub tab_id: Uuid,
    pub revision: u64,
    pub sql: String,
    pub statement_range: Option<Range<usize>>,
    pub approved: bool,
    pub started: bool,
    pub kind: PendingQueryKind,
    pub activity_index: Option<usize>,
    pub detached: bool,
    /// The first result row that this request adds, for the rows in its result.
    pub first_row: usize,
    /// The assistant searched the web in this turn, so this query always waits
    /// for approval and hides conversation-wide escalation actions.
    pub held_after_web_search: bool,
    /// Qrow's strict auto-run read-only check accepted this statement.
    pub sql_read_only: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) enum PendingQueryKind {
    Run,
    Fetch,
}

/// A turn end that the user has not seen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) enum Unread {
    Reply,
    Error,
}

/// The live state of one conversation. Several conversations can have a turn
/// at the same time.
pub(in crate::ui) struct AppendedQuery {
    pub turn_id: String,
    pub tab_id: Uuid,
    pub connection_id: Option<Uuid>,
    pub revision: u64,
    pub selected_range: Range<usize>,
}

#[derive(Default)]
pub(in crate::ui) struct ThreadRun {
    pub active_turn: Option<String>,
    /// Codex owes a reply from the send until the turn ends.
    pub pending_reply: bool,
    pub target: Option<ActionTarget>,
    pub appended_query: Option<AppendedQuery>,
    pub pending_query: Option<PendingQuery>,
    pub unread: Option<Unread>,
    pub loading_older: bool,
    /// The sent messages that Codex has not started or steered yet, oldest
    /// first. A failed non-retry send puts its text back in the message field.
    pub sent_messages: VecDeque<SentMessage>,
    /// The notes record of each message in `sent_messages`. The
    /// conversation keeps the record only when Codex takes the message.
    pub pending_notes: VecDeque<crate::model::SentNotes>,
    /// Whether a workspace read gave the notes while messages were pending.
    /// Then the conversation does not know which notes Codex has last.
    pub notes_read_while_pending: bool,
    /// Catalog tool calls that wait for the cache or for a refresh.
    pub catalog_calls: Vec<super::super::assistant_tools::PendingCatalogCall>,
    /// Messages that wait for the running turn to end, oldest first. A
    /// harness that cannot add a message to a running turn gets each one as
    /// a new turn. The transcript already shows them.
    pub queued_messages: VecDeque<QueuedMessage>,
    /// The transcript entry of the queued message whose turn starts next.
    pub starting_entry: Option<Uuid>,
    /// The reply message that streams into the last reply entry. A turn of
    /// Claude Code can have several reply messages in one entry.
    pub reply_message: Option<ReplyMessage>,
    /// The card of each web search of the active turn, by search ID.
    pub web_searches: BTreeMap<String, Uuid>,
    /// The turn in which the assistant searched the web. Its queries wait
    /// for approval in every query mode.
    pub web_search_turn: Option<String>,
    /// The exact user prompt of the currently active turn, bound to any
    /// turn-completion error so Retry always resends that turn's prompt.
    pub active_turn_prompt: Option<String>,
    /// The exact `@` mentions sent with the currently active turn, bound to any
    /// turn-completion error so Retry preserves original tab identities.
    pub active_turn_mentions: Vec<ComposerMention>,
    /// Backup of a pending fork promoted on `Created` until `TurnStarted`
    /// confirms the harness accepted the first turn.
    pub pending_fork_restore: Option<PendingForkRestore>,
}

/// An in-flight message waiting for `TurnStarted` or `Steered`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::ui) struct SentMessage {
    pub text: String,
    pub entry_id: Option<Uuid>,
    pub mentions: Vec<ComposerMention>,
    pub is_retry: bool,
}

/// Full rollback snapshot for a provisional fork until `TurnStarted`.
#[derive(Clone)]
pub(in crate::ui) struct PendingForkRestore {
    pub tab_id: Uuid,
    pub fork: PendingFork,
    pub mode: AssistantExecutionMode,
    pub mentions: Vec<ComposerMention>,
}

/// A message that waits for the end of the running turn, with the
/// transcript entry that shows it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::ui) struct QueuedMessage {
    pub entry: Uuid,
    pub text: String,
    pub mentions: Vec<ComposerMention>,
}

/// Where a reply message starts in its transcript entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::ui) struct ReplyMessage {
    pub entry: Uuid,
    /// The byte offset of the message in the text of the entry.
    pub start: usize,
    /// Whether the harness sent the full text of the message.
    pub completed: bool,
}

/// The conversation state that the thread list and the assistant toggle show.
/// A higher state is more urgent.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(in crate::ui) enum ThreadStatus {
    Idle,
    Ready,
    Working,
    Failed,
    Approval,
}

impl ThreadStatus {
    pub(in crate::ui) fn tooltip_status(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Ready => "Unread reply",
            Self::Working => "Working",
            Self::Failed => "Unread error",
            Self::Approval => "Needs approval",
        }
    }

    pub(in crate::ui) fn dot_status(self) -> Option<DotStatus> {
        match self {
            Self::Idle => None,
            Self::Working => Some(DotStatus::Working),
            Self::Ready => Some(DotStatus::Ready),
            Self::Failed => Some(DotStatus::Error),
            Self::Approval => Some(DotStatus::Attention),
        }
    }

    pub(super) fn of(run: &ThreadRun) -> Self {
        if run
            .pending_query
            .as_ref()
            .is_some_and(|pending| !pending.approved)
        {
            Self::Approval
        } else if run.active_turn.is_some() || run.pending_reply {
            Self::Working
        } else {
            match run.unread {
                Some(Unread::Error) => Self::Failed,
                Some(Unread::Reply) => Self::Ready,
                None => Self::Idle,
            }
        }
    }

    /// A conversation in this state keeps its tab open and on its connection.
    pub fn busy(self) -> bool {
        matches!(self, Self::Working | Self::Approval)
    }

    /// Names the state after a tab or conversation name.
    pub fn accessible_suffix(self) -> &'static str {
        match self {
            Self::Idle => "",
            Self::Working => ", assistant working",
            Self::Ready => ", assistant reply ready",
            Self::Failed => ", assistant reply failed",
            Self::Approval => ", assistant waiting for approval",
        }
    }
}

/// The first message from a tab without a conversation. Qrow sends it when
/// Codex has created the conversation.
pub(in crate::ui) struct FirstMessage {
    pub tab_id: Uuid,
    pub text: String,
    pub mode: AssistantExecutionMode,
    /// Shows the message until the conversation has it.
    pub entry: TranscriptEntry,
    /// `@` mentions picked in the composer for this first message.
    pub mentions: Vec<ComposerMention>,
}

/// A forked conversation attached to a new query tab before its first message
/// creates a remote harness thread.
#[derive(Clone)]
pub(in crate::ui) struct PendingFork {
    pub title: String,
    pub entries: Vec<TranscriptEntry>,
    pub prior_context: Option<String>,
}

/// A conversation, or a tab that does not have one yet.
#[derive(Clone, Debug)]
pub(super) enum ModeTarget {
    Thread(String),
    Tab(Uuid),
}

/// The time that quit waits for Codex to stop, including a forced stop.
pub(super) const QUIT_TIMEOUT: Duration = Duration::from_secs(2);

/// Qrow stops Codex when the pane stays closed for this time without Codex
/// work. The next open starts Codex again.
pub const CODEX_IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(in crate::ui) enum ComposerTarget {
    Tab(Uuid),
    Detached(String),
}

/// The assistant state of a window that outlives the pane: Codex, the
/// conversations, and their drafts. Qrow owns it, because tabs, quit, and
/// the workspace file use it too. The pane view keeps its own view state.
pub(in crate::ui) struct AssistantState {
    pub open: bool,
    pub maximized: bool,
    pub status: Status,
    pub service: Option<Service>,
    /// The harness that `service` runs.
    pub harness: Option<AssistantHarness>,
    pub snapshot: Option<HarnessSnapshot>,
    /// A closed conversation shown without opening a query tab.
    pub browsed_thread: Option<String>,
    pub transcripts: BTreeMap<String, Vec<TranscriptEntry>>,
    pub older_cursors: BTreeMap<String, String>,
    pub loaded_cursors: BTreeMap<String, BTreeSet<String>>,
    pub runs: BTreeMap<String, ThreadRun>,
    /// Conversations that the current Codex process has loaded.
    pub loaded_threads: BTreeSet<String>,
    /// First messages in the order of their `Create` commands.
    pub first_messages: VecDeque<FirstMessage>,
    /// Unsent messages outside the current composer target.
    pub drafts: BTreeMap<ComposerTarget, String>,
    /// Resolved `@` mentions picked from the composer popup per draft target.
    pub draft_mentions: BTreeMap<ComposerTarget, Vec<ComposerMention>>,
    /// The tab or closed conversation whose draft the composer shows.
    pub composer_target: Option<ComposerTarget>,
    /// Query modes of tabs that do not have a conversation yet.
    pub draft_modes: BTreeMap<Uuid, AssistantExecutionMode>,
    /// Tabs opened by New Conversation before their first message creates a thread.
    pub new_conversation_tabs: BTreeSet<Uuid>,
    pub resizing: Option<(Point<Pixels>, Pixels, bool)>,
    pub notice: Option<AssistantNotice>,
    pub sign_in: SignIn,
    pub previous_focus: Option<FocusHandle>,
    pub rename_form: Option<ConversationEditor>,
    pub pending_rename: Option<(String, String)>,
    /// Conversations with a title request from the user. The new title
    /// replaces a title that the user set.
    pub regenerating_titles: BTreeSet<String>,
    /// Conversations with an active Codex title request.
    pub pending_titles: BTreeSet<String>,
    /// Conversations that wait for their history before Qrow requests a title.
    pub title_history_reads: BTreeSet<String>,
    /// Conversations without a turn. Qrow does not save them.
    pub unstarted_threads: BTreeSet<String>,
    /// Stops an idle Codex while the pane is closed.
    pub idle_stop: Option<Task<()>>,
    /// The last Codex command or event, or the time that the pane closed.
    pub idle_since: Instant,
    /// The steps that show streamed replies run.
    pub revealing: bool,
    /// Saves transcripts next to the workspace. `None` in the demo.
    pub store: Option<crate::assistant::transcripts::TranscriptStore>,
    /// What Qrow knows about the saved transcript of each conversation.
    pub local: BTreeMap<String, LocalTranscript>,
    /// Saves the changed transcripts after a short delay.
    pub save_transcripts: Option<Task<()>>,
    /// Anchor entry IDs of expanded exploration tool-call groups.
    pub expanded_groups: BTreeSet<Uuid>,
    /// Forked conversations awaiting their first message on a newly opened tab.
    pub pending_forks: BTreeMap<Uuid, PendingFork>,
}

impl AssistantState {
    pub fn new(cx: &App) -> Self {
        Self {
            open: false,
            maximized: false,
            status: Status::Idle,
            service: None,
            harness: None,
            snapshot: None,
            browsed_thread: None,
            transcripts: BTreeMap::new(),
            older_cursors: BTreeMap::new(),
            loaded_cursors: BTreeMap::new(),
            runs: BTreeMap::new(),
            loaded_threads: BTreeSet::new(),
            first_messages: VecDeque::new(),
            drafts: BTreeMap::new(),
            draft_mentions: BTreeMap::new(),
            composer_target: None,
            draft_modes: BTreeMap::new(),
            new_conversation_tabs: BTreeSet::new(),
            resizing: None,
            notice: None,
            sign_in: SignIn::Idle,
            previous_focus: None,
            rename_form: None,
            pending_rename: None,
            regenerating_titles: BTreeSet::new(),
            pending_titles: BTreeSet::new(),
            title_history_reads: BTreeSet::new(),
            unstarted_threads: BTreeSet::new(),
            idle_stop: None,
            idle_since: cx.background_executor().now(),
            revealing: false,
            store: None,
            local: BTreeMap::new(),
            save_transcripts: None,
            expanded_groups: BTreeSet::new(),
            pending_forks: BTreeMap::new(),
        }
    }

    /// Stops Codex in the background. The window does not wait.
    pub fn stop(&mut self) {
        self.idle_stop = None;
        self.harness = None;
        if let Some(mut service) = self.service.take() {
            service.stop();
        }
    }

    /// Stops Codex at quit. Waits for it and for the background stops, so
    /// that no Codex process outlives Qrow.
    pub fn shutdown(&mut self) {
        let deadline = Instant::now() + QUIT_TIMEOUT;
        if let Some(mut service) = self.service.take() {
            let _ = service.shutdown_and_wait(QUIT_TIMEOUT);
        }
        Service::wait_for_background_stops(deadline);
    }

    /// Deletes the demo conversations and stops Codex at quit.
    pub fn shutdown_demo(&mut self, ids: Vec<String>) {
        let deadline = Instant::now() + QUIT_TIMEOUT;
        if let Some(mut service) = self.service.take()
            && let Err(error) = service.shutdown_and_delete(ids, QUIT_TIMEOUT)
        {
            eprintln!("Could not clean up demo assistant conversations: {error}");
        }
        Service::wait_for_background_stops(deadline);
    }
}

/// What the pane shows: the displayed conversation, or the first message of
/// the active tab before Codex creates its conversation.
pub(in crate::ui) struct Shown<'a> {
    pub thread: Option<String>,
    pub run: Option<&'a ThreadRun>,
    pub first_message: Option<&'a FirstMessage>,
    pub pending_approval: Option<&'a PendingQuery>,
    /// Codex owes a reply from the send until the turn ends. A query that
    /// waits for approval waits for you instead.
    pub waiting_for_agent: bool,
    pub entries: &'a [TranscriptEntry],
}

impl Shown<'_> {
    /// The rows of the transcript list: the button for older messages, the
    /// entries (with consecutive exploration calls grouped), and the line that
    /// shows while Codex works.
    pub fn rows(
        &self,
        has_older: bool,
        active_tab: Option<Uuid>,
        expanded_groups: &BTreeSet<Uuid>,
    ) -> TranscriptRows {
        // A streamed reply takes the Working row's place. Keeping both
        // would move the transcript down when the turn drops the status.
        let has_reply = self.entries.last().is_some_and(|entry| {
            entry.speaker == Speaker::Assistant
                && self.run.is_some_and(|run| {
                    run.active_turn
                        .as_deref()
                        .is_some_and(|turn| entry.turn_id.as_deref() == Some(turn))
                })
        });
        let mut rows = Vec::with_capacity(self.entries.len() + 3);
        if has_older {
            rows.push(Row::Older);
        }
        let mut index = 0;
        while index < self.entries.len() {
            let entry = &self.entries[index];
            if entry.is_exploration() {
                let mut end = index + 1;
                while end < self.entries.len()
                    && self.entries[end].is_exploration()
                    && self.entries[end].turn_id == entry.turn_id
                {
                    end += 1;
                }
                let count = end - index;
                if count >= 2 {
                    let revision = self.entries[index..end]
                        .iter()
                        .fold(0u64, |acc, item| acc.wrapping_add(item.revision()));
                    rows.push(Row::ExplorationGroup {
                        anchor_id: entry.id,
                        count,
                        expanded: expanded_groups.contains(&entry.id),
                        revision,
                    });
                    index = end;
                    continue;
                }
            }
            rows.push(Row::Entry {
                id: entry.id,
                revision: entry.revision(),
            });
            index += 1;
        }
        if let Some(first) = self.first_message {
            rows.push(Row::Entry {
                id: first.entry.id,
                revision: first.entry.revision(),
            });
        }
        if self.waiting_for_agent && !has_reply {
            rows.push(Row::Working);
        }
        TranscriptRows {
            source: match (&self.thread, active_tab) {
                (Some(thread), _) => Some(thread.clone()),
                (None, Some(tab)) => Some(tab.to_string()),
                (None, None) => None,
            },
            rows,
        }
    }

    /// The entries belonging to an exploration group starting at `anchor_id`.
    pub fn group_entries(&self, anchor_id: Uuid, count: usize) -> Option<&[TranscriptEntry]> {
        let start = self
            .entries
            .iter()
            .position(|entry| entry.id == anchor_id)?;
        self.entries.get(start..start.saturating_add(count))
    }

    /// The entry `id` of the transcript or of the first message.
    pub fn entry(&self, id: Uuid, index: usize) -> Option<&TranscriptEntry> {
        let first = self.first_message.map(|first| &first.entry);
        self.entries
            .get(index)
            .filter(|entry| entry.id == id)
            .or_else(|| {
                self.entries
                    .iter()
                    .chain(first)
                    .find(|entry| entry.id == id)
            })
    }
}

impl Qrow {
    pub(in crate::ui) fn active_tab_id(&self) -> Option<Uuid> {
        self.tabs.get(self.active).map(|tab| tab.saved.id)
    }

    /// The conversation shown in the pane, including a selected closed thread.
    pub(in crate::ui) fn displayed_thread(&self) -> Option<String> {
        if let Some(thread) = self.assistant_state.browsed_thread.as_ref()
            && self
                .assistant
                .conversation(thread)
                .is_some_and(|conversation| conversation.tab_id.is_none())
        {
            return Some(thread.clone());
        }
        self.active_tab_id()
            .and_then(|tab| self.assistant.conversation_for_tab(tab))
            .map(|conversation| conversation.thread_id.clone())
    }

    pub(in crate::ui) fn shown_conversation(&self) -> Shown<'_> {
        let thread = self.displayed_thread();
        let run = thread.as_deref().and_then(|thread| self.thread_run(thread));
        let active_tab = self.active_tab_id();
        let first_message = self.assistant_state.first_messages.iter().find(|first| {
            self.assistant_state.browsed_thread.is_none() && Some(first.tab_id) == active_tab
        });
        let pending_approval = run
            .and_then(|run| run.pending_query.as_ref())
            .filter(|pending| !pending.approved);
        let waiting_for_agent = first_message.is_some()
            || (run.is_some_and(|run| run.pending_reply || run.active_turn.is_some())
                && pending_approval.is_none());
        let entries = thread
            .as_deref()
            .and_then(|thread| self.assistant_state.transcripts.get(thread))
            .map(Vec::as_slice)
            .or_else(|| {
                (thread.is_none() && self.assistant_state.browsed_thread.is_none())
                    .then_some(active_tab)
                    .flatten()
                    .and_then(|tab| self.assistant_state.pending_forks.get(&tab))
                    .map(|fork| fork.entries.as_slice())
            })
            .unwrap_or(&[]);
        Shown {
            thread,
            run,
            first_message,
            pending_approval,
            waiting_for_agent,
            entries,
        }
    }

    /// The rows of the transcript that the pane shows.
    pub(in crate::ui) fn assistant_rows(&self) -> TranscriptRows {
        let shown = self.shown_conversation();
        let has_older = shown
            .thread
            .as_ref()
            .is_some_and(|thread| self.assistant_state.older_cursors.contains_key(thread));
        shown.rows(
            has_older,
            self.active_tab_id(),
            &self.assistant_state.expanded_groups,
        )
    }

    /// The index of a conversation's query tab.
    pub(in crate::ui) fn thread_tab_index(&self, thread_id: &str) -> Option<usize> {
        let tab = self.assistant.conversation(thread_id)?.tab_id?;
        self.tabs
            .iter()
            .position(|candidate| candidate.saved.id == tab)
    }

    pub(in crate::ui) fn thread_run(&self, thread_id: &str) -> Option<&ThreadRun> {
        self.assistant_state.runs.get(thread_id)
    }

    pub(in crate::ui) fn thread_run_mut(&mut self, thread_id: &str) -> &mut ThreadRun {
        self.assistant_state
            .runs
            .entry(thread_id.to_owned())
            .or_default()
    }

    pub(in crate::ui) fn thread_status(&self, thread_id: &str) -> ThreadStatus {
        self.thread_run(thread_id)
            .map_or(ThreadStatus::Idle, ThreadStatus::of)
    }

    /// The assistant state of a query tab, or `None` for a tab without a
    /// conversation.
    pub(in crate::ui) fn tab_assistant_status(&self, tab_id: Uuid) -> Option<ThreadStatus> {
        if self
            .assistant_state
            .first_messages
            .iter()
            .any(|first| first.tab_id == tab_id)
        {
            return Some(ThreadStatus::Working);
        }
        self.assistant
            .conversation_for_tab(tab_id)
            .map(|conversation| self.thread_status(&conversation.thread_id))
    }

    /// A tab whose conversation works or waits for approval cannot close or
    /// move.
    pub(in crate::ui) fn assistant_tab_busy(&self, tab_id: Uuid) -> bool {
        self.tab_assistant_status(tab_id)
            .is_some_and(ThreadStatus::busy)
    }

    /// Whether a conversation has a turn that quitting would stop.
    pub(in crate::ui) fn assistant_working(&self) -> bool {
        !self.assistant_state.first_messages.is_empty()
            || self
                .assistant_state
                .runs
                .values()
                .any(|run| run.active_turn.is_some() || run.pending_reply)
    }

    /// Whether Codex has work that a new Codex process would lose. A new
    /// process cannot resume a conversation without a turn, and it does not
    /// know the requests, tool calls, and sign-in of the old process.
    pub(super) fn codex_has_work(&self) -> bool {
        let panel = &self.assistant_state;
        self.assistant_working()
            || panel
                .runs
                .values()
                .any(|run| run.pending_query.is_some() || run.loading_older)
            || !panel.pending_titles.is_empty()
            || !panel.regenerating_titles.is_empty()
            || !panel.title_history_reads.is_empty()
            || panel.pending_rename.is_some()
            || matches!(panel.sign_in, SignIn::Starting | SignIn::Waiting { .. })
            || self
                .assistant
                .conversations
                .iter()
                .any(|conversation| panel.unstarted_threads.contains(&conversation.thread_id))
    }

    /// The most urgent state of all conversations, for the assistant toggle.
    pub(in crate::ui) fn assistant_status(&self) -> ThreadStatus {
        let first = if self.assistant_state.first_messages.is_empty() {
            ThreadStatus::Idle
        } else {
            ThreadStatus::Working
        };
        self.assistant_state
            .runs
            .values()
            .map(ThreadStatus::of)
            .fold(first, Ord::max)
    }

    /// The harness of a conversation. A tab without one uses the selected
    /// harness.
    pub(in crate::ui) fn conversation_harness(&self, thread_id: &str) -> AssistantHarness {
        self.assistant
            .conversation(thread_id)
            .map_or(self.settings.assistant.harness, |conversation| {
                conversation.harness
            })
    }

    /// Whether the selected harness keeps the conversation, so that Qrow can
    /// send its next message. The others show only their saved copy.
    pub(in crate::ui) fn conversation_runs(&self, thread_id: &str) -> bool {
        self.conversation_harness(thread_id) == self.settings.assistant.harness
    }

    /// What the running harness can do. Before its first snapshot, the
    /// features follow the kind of harness.
    pub(in crate::ui) fn harness_features(&self) -> crate::assistant::HarnessFeatures {
        self.assistant_state
            .snapshot
            .as_ref()
            .map(HarnessSnapshot::features)
            .unwrap_or_else(|| {
                let codex = self.settings.assistant.harness == AssistantHarness::Codex;
                crate::assistant::HarnessFeatures {
                    steer: codex,
                    history: codex,
                    sign_in: codex,
                }
            })
    }

    pub(super) fn mode_target(&self) -> Option<ModeTarget> {
        self.displayed_thread()
            .map(ModeTarget::Thread)
            .or_else(|| self.active_tab_id().map(ModeTarget::Tab))
    }

    /// The query mode of the displayed conversation. A tab without a
    /// conversation uses the mode for its first message.
    pub(in crate::ui) fn displayed_mode(&self) -> AssistantExecutionMode {
        match self.mode_target() {
            Some(ModeTarget::Thread(thread)) => self
                .assistant
                .conversation(&thread)
                .map(|conversation| conversation.execution_mode)
                .unwrap_or_default(),
            Some(ModeTarget::Tab(tab)) => self
                .assistant_state
                .draft_modes
                .get(&tab)
                .copied()
                .unwrap_or(self.settings.assistant.default_execution_mode),
            None => self.settings.assistant.default_execution_mode,
        }
    }

    pub(super) fn set_mode(
        &mut self,
        target: &ModeTarget,
        mode: AssistantExecutionMode,
        cx: &mut Context<Self>,
    ) {
        match target {
            ModeTarget::Thread(thread) => {
                if let Some(conversation) = self.assistant.conversation_mut(thread) {
                    conversation.execution_mode = mode;
                    self.changed(cx);
                }
            }
            ModeTarget::Tab(tab) => {
                self.assistant_state.draft_modes.insert(*tab, mode);
                cx.notify();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn sign_in_failures_apply_only_to_the_sign_in_on_screen() {
        let waiting = SignIn::Waiting {
            login_id: "login-2".into(),
            url: "https://example.invalid".into(),
        };
        let mut sign_in = waiting.clone();
        sign_in.complete(Some("login-1"), false, Some("Login cancelled"));
        assert_eq!(sign_in, waiting);
        sign_in.complete(Some("login-2"), false, Some("Login cancelled"));
        assert_eq!(sign_in, SignIn::Failed("Login cancelled".into()));

        // A sign-in that you cancelled in Qrow reports a failure later.
        let mut sign_in = SignIn::Idle;
        sign_in.complete(Some("login-2"), false, Some("Login cancelled"));
        assert_eq!(sign_in, SignIn::Idle);

        let mut sign_in = SignIn::Failed("Login cancelled".into());
        sign_in.complete(None, true, None);
        assert_eq!(sign_in, SignIn::Idle);
    }

    fn pending_query(approved: bool) -> PendingQuery {
        PendingQuery {
            call: ToolCall {
                request_id: json!(1),
                call_id: "call".into(),
                thread_id: "thread".into(),
                turn_id: "turn".into(),
                name: "query-run".into(),
                arguments: Value::Null,
            },
            tab_id: Uuid::new_v4(),
            revision: 0,
            sql: "SELECT 1".into(),
            statement_range: None,
            approved,
            started: false,
            kind: PendingQueryKind::Run,
            activity_index: None,
            detached: false,
            first_row: 0,
            held_after_web_search: false,
            sql_read_only: true,
        }
    }

    #[::core::prelude::v1::test]
    fn conversation_state_shows_approval_before_work_and_unread_replies() {
        let mut run = ThreadRun::default();
        assert_eq!(ThreadStatus::of(&run), ThreadStatus::Idle);
        run.unread = Some(Unread::Reply);
        assert_eq!(ThreadStatus::of(&run), ThreadStatus::Ready);
        run.unread = Some(Unread::Error);
        assert_eq!(ThreadStatus::of(&run), ThreadStatus::Failed);
        run.pending_reply = true;
        assert_eq!(ThreadStatus::of(&run), ThreadStatus::Working);
        run.active_turn = Some("turn".into());
        run.pending_query = Some(pending_query(true));
        assert_eq!(ThreadStatus::of(&run), ThreadStatus::Working);
        run.pending_query = Some(pending_query(false));
        assert_eq!(ThreadStatus::of(&run), ThreadStatus::Approval);
        assert!(ThreadStatus::Approval.busy() && ThreadStatus::Working.busy());
        assert!(!ThreadStatus::Ready.busy() && !ThreadStatus::Failed.busy());
    }

    #[::core::prelude::v1::test]
    fn the_assistant_toggle_shows_the_most_urgent_conversation_state() {
        let urgent = [
            ThreadStatus::Working,
            ThreadStatus::Idle,
            ThreadStatus::Ready,
            ThreadStatus::Approval,
            ThreadStatus::Failed,
        ]
        .into_iter()
        .fold(ThreadStatus::Idle, Ord::max);
        assert_eq!(urgent, ThreadStatus::Approval);
        assert!(ThreadStatus::Failed > ThreadStatus::Working);
        assert!(ThreadStatus::Working > ThreadStatus::Ready);
    }

    #[::core::prelude::v1::test]
    fn consecutive_exploration_calls_collapse_into_groups() {
        let tool = |kind, subject: Option<&str>, turn: &str| {
            TranscriptEntry::tool(
                ToolActivity {
                    kind,
                    subject: subject.map(str::to_owned),
                    target: None,
                    state: ToolState::Done(None),
                },
                turn.into(),
            )
        };
        let entries = vec![
            TranscriptEntry::new(Speaker::User, "Inspect orders", Some("turn-1".into())),
            tool(ToolKind::ListSchemas, None, "turn-1"),
            tool(ToolKind::DescribeRelation, Some("core.orders"), "turn-1"),
            tool(ToolKind::DescribeRelation, Some("core.users"), "turn-1"),
            tool(ToolKind::AppendQuery, Some("SELECT 1"), "turn-1"),
            tool(ToolKind::ReadQuery, None, "turn-1"),
            tool(ToolKind::ListSchemas, None, "turn-2"),
        ];
        let shown = Shown {
            thread: Some("thread-1".into()),
            run: None,
            first_message: None,
            pending_approval: None,
            waiting_for_agent: false,
            entries: &entries,
        };
        let mut expanded = BTreeSet::new();
        let rows = shown.rows(false, None, &expanded).rows;
        // User, Group(3), AppendQuery, single ReadQuery (turn-1), single ListSchemas (turn-2)
        assert_eq!(rows.len(), 5);
        assert!(matches!(rows[0], Row::Entry { id, .. } if id == entries[0].id));
        assert!(matches!(
            rows[1],
            Row::ExplorationGroup {
                anchor_id,
                count: 3,
                expanded: false,
                ..
            } if anchor_id == entries[1].id
        ));
        assert!(matches!(rows[2], Row::Entry { id, .. } if id == entries[4].id));
        assert!(matches!(rows[3], Row::Entry { id, .. } if id == entries[5].id));
        assert!(matches!(rows[4], Row::Entry { id, .. } if id == entries[6].id));

        let group = shown.group_entries(entries[1].id, 3).unwrap();
        assert_eq!(exploration_group_title(group), "Explored catalog (3)");
        assert_eq!(
            exploration_group_subjects(group).as_deref(),
            Some("core.orders, core.users")
        );

        expanded.insert(entries[1].id);
        let expanded_rows = shown.rows(false, None, &expanded).rows;
        assert!(matches!(
            expanded_rows[1],
            Row::ExplorationGroup { expanded: true, .. }
        ));
    }
}
