use crate::sync::LockExt as _;
use crate::{
    connector::{
        Cancellation, Completion, Connector, QueryError, QueryState, Secret, Session,
        wait_for_result,
    },
    logs::{ExecutionId, LogEvent, LogKind, Severity, row_count_label},
    model::{Column, MAX_RESULT_BYTES, MAX_RESULT_ROWS, PREVIEW_ROWS, Profile, Row},
};
use anyhow::{Context, Result};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

mod download;
mod lifecycle;
mod run_export;
pub use download::{Cursor, Download};
pub use run_export::SessionChanged;

struct Drain {
    execution: ExecutionId,
    transfer: crate::model::transfer::Transfer,
    source: Arc<crate::export::Snapshot>,
    producer: crate::export::spool::Producer,
    download: Arc<Download>,
    _guard: crate::export::Writer,
    _transport: Arc<crate::export::budget::Allowance>,
}

struct Pending {
    rows: Vec<Row>,
    _memory: crate::export::budget::Allocation,
}

enum Command {
    RunExport(Box<run_export::Request>),
    Run(Box<Profile>, Vec<String>, ExecutionId),
    UpdateProfile(Box<Profile>),
    More,
    Drain(Box<Drain>),
    Disconnect,
    Shutdown,
}
pub enum Event {
    Session {
        execution: ExecutionId,
        generation: uuid::Uuid,
    },
    PreviewRows {
        execution: ExecutionId,
        rows: crate::export::Rows,
    },
    PreviewComplete {
        execution: ExecutionId,
        complete: bool,
    },
    Connecting,
    Authenticating(bool),
    Connected,
    Running,
    /// One statement in a multi-statement run started on the session.
    StatementStarted {
        index: usize,
        total: usize,
    },
    /// A statement in a multi-statement run is about to send a result set.
    ResultStarted {
        sql: String,
    },
    /// A statement in a multi-statement run finished fetching its preview.
    ResultFinished {
        duration: Duration,
        partial: bool,
    },
    Columns(Vec<Column>),
    ExportContext(crate::export::Context),
    Cursor {
        execution: ExecutionId,
        state: Cursor,
    },
    DownloadProgress {
        execution: ExecutionId,
        rows: usize,
        bytes: u64,
        elapsed: Duration,
        percentage: Option<f64>,
    },
    Downloaded {
        execution: ExecutionId,
        spool: Arc<crate::export::spool::Spool>,
    },
    DownloadFailed {
        execution: ExecutionId,
        message: String,
        consumed: bool,
        disconnected: bool,
    },
    Rows(Vec<Row>),
    /// A statement without a result set changed this number of rows.
    RowCount(u64),
    Ready {
        more: bool,
        limited: bool,
    },
    Cancelled,
    Error {
        message: String,
        disconnected: bool,
        /// The connection needs a new browser sign-in.
        sign_in_required: bool,
        /// What the server said about the statement, or `None` for an error
        /// of the connection, the sign-in, or Qrow.
        statement_error: Option<String>,
    },
    CancelError(String),
    Disconnected,
    IdleDisconnected,
    KeepAliveStarted,
    KeepAliveFinished,
}

struct SessionIdentity {
    generation: uuid::Uuid,
    profile: Profile,
}

#[derive(Clone)]
enum CancelTarget {
    Transport(Arc<dyn Cancellation>),
    Operation(Arc<dyn Cancellation>),
}

#[derive(Default)]
struct CancelState {
    target: Option<CancelTarget>,
    transport_aborted: bool,
}

type Target = Arc<Mutex<CancelState>>;
/// Returns the password or the access tokens of a connection. It runs on the
/// worker thread before each new session.
pub type CredentialProvider = Arc<dyn Fn(&Profile) -> Result<Secret> + Send + Sync>;
/// Reports the stable ID of active work that defers idle disconnection.
pub type IdleGuard = Arc<dyn Fn() -> Option<u64> + Send + Sync>;

// The worker handle also owns an event sender for cancellation. The event
// channel therefore stays open even if the runner unwinds without a reply.
struct WorkerExit {
    done: mpsc::Sender<()>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Drop for WorkerExit {
    fn drop(&mut self) {
        if self.done.send(()).is_ok() {
            (self.wake)();
        }
    }
}

pub struct Worker {
    session_identity: Arc<Mutex<Option<SessionIdentity>>>,
    tx: mpsc::Sender<Command>,
    pub events: mpsc::Receiver<Event>,
    pub logs: mpsc::Receiver<LogEvent>,
    event_tx: mpsc::Sender<Event>,
    cancelled: Arc<AtomicBool>,
    target: Target,
    wake: Arc<dyn Fn() + Send + Sync>,
    generation: Arc<AtomicU64>,
    next_execution: Arc<AtomicU64>,
    stopped: Arc<AtomicBool>,
    done: mpsc::Receiver<()>,
    idle_guard: Arc<Mutex<Option<IdleGuard>>>,
    download: Arc<Mutex<Option<Arc<Download>>>>,
}

impl Worker {
    pub fn with_connector(
        wake: Arc<dyn Fn() + Send + Sync>,
        connector: Arc<dyn Connector>,
        credentials: CredentialProvider,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let (event_tx, events) = mpsc::channel();
        let (log_tx, logs) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let target = Arc::new(Mutex::new(CancelState::default()));
        let generation = Arc::new(AtomicU64::new(0));
        let (done_tx, done) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let idle_guard = Arc::new(Mutex::new(None));
        let download = Arc::new(Mutex::new(None));
        let session_identity = Arc::new(Mutex::new(None));
        let runner = Runner {
            session_identity: session_identity.clone(),
            session: None,
            profile: None,
            rows: 0,
            bytes: 0,
            current_execution: None,
            cancelled: cancelled.clone(),
            target: target.clone(),
            tx: event_tx.clone(),
            log_tx,
            wake: wake.clone(),
            connector,
            credentials,
            stopped: stopped.clone(),
            execution: None,
            idle_guard: idle_guard.clone(),
            download: download.clone(),
            cursor: Cursor::Unavailable,
            pending: None,
            buffered_result: None,
            buffer_draft: None,
        };
        thread::spawn(move || {
            let _exit = WorkerExit {
                done: done_tx,
                wake: runner.wake.clone(),
            };
            // Drop the session before signalling completion, including on unwind.
            let mut runner = runner;
            let mut idle_started = Instant::now();
            let mut idle_refresh = None;
            loop {
                let command = match runner.idle_interval() {
                    Some(interval) => match rx.recv_timeout({
                        let remaining = interval.saturating_sub(idle_started.elapsed());
                        if remaining.is_zero() && runner.idle_disconnect_deferred(&mut idle_refresh)
                        {
                            Duration::from_millis(100)
                        } else {
                            remaining
                        }
                    }) {
                        Ok(command) => command,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if runner.idle_disconnect_deferred(&mut idle_refresh) {
                                continue;
                            }
                            runner.maintain();
                            idle_started = Instant::now();
                            idle_refresh = None;
                            continue;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    },
                    None => match rx.recv() {
                        Ok(command) => command,
                        Err(_) => break,
                    },
                };
                let result = match command {
                    Command::RunExport(request) => {
                        runner.run_export(*request);
                        Ok(())
                    }
                    Command::Run(profile, statements, execution_id) => {
                        runner.run(*profile, statements, execution_id)
                    }
                    Command::UpdateProfile(profile) => {
                        runner.update_profile(*profile);
                        Ok(())
                    }
                    Command::More => runner.fetch_preview(),
                    Command::Drain(drain) => {
                        runner.drain(*drain);
                        Ok(())
                    }
                    Command::Disconnect => {
                        runner.buffered_result = None;
                        runner.buffer_draft = None;
                        runner.disconnect();
                        runner.log(
                            None,
                            Severity::Info,
                            LogKind::Disconnected,
                            "Disconnected",
                            None,
                        );
                        runner.emit(Event::Disconnected);
                        Ok(())
                    }
                    Command::Shutdown => break,
                };
                if let Err(error) = result {
                    let transport_aborted = {
                        let mut state = runner.target.lock_unpoisoned();
                        let aborted = state.transport_aborted;
                        state.target = None;
                        state.transport_aborted = false;
                        aborted
                    };
                    if error.is::<crate::external_auth::Cancelled>() {
                        runner.buffered_result = None;
                        runner.buffer_draft = None;
                        runner.disconnect();
                        runner.emit(Event::Disconnected);
                        runner.emit(Event::Cancelled);
                        idle_started = Instant::now();
                        continue;
                    }
                    if error.is::<crate::export::Cancelled>()
                        || (transport_aborted && runner.cancelled.load(Ordering::SeqCst))
                    {
                        let was_connected = runner.session.is_some();
                        let message = if runner.execution.is_some() {
                            "Execution cancelled before the server returned a query handle"
                        } else {
                            "Connection cancelled"
                        };
                        runner.flush_pending_buffer();
                        runner.disconnect();
                        runner.log(
                            runner.execution_id(),
                            Severity::Info,
                            LogKind::Cancelled,
                            message,
                            runner.execution_duration(),
                        );
                        if was_connected {
                            runner.emit(Event::Disconnected);
                        }
                        runner.emit(Event::Cancelled);
                        idle_started = Instant::now();
                        continue;
                    }
                    runner.flush_pending_buffer();
                    let message = crate::connector::error_message(&error);
                    let execution_completed = runner
                        .execution
                        .as_ref()
                        .is_some_and(|execution| execution.execution_completed);
                    let statement_error = error
                        .downcast_ref::<QueryError>()
                        .filter(|_| runner.session.is_some())
                        .map(QueryError::full);
                    let mut disconnected =
                        error.downcast_ref::<QueryError>().is_none() || runner.session.is_none();
                    if !disconnected
                        && let Some(session) = runner.session.as_mut()
                        && session.close_operation().is_err()
                    {
                        disconnected = true;
                    }
                    if disconnected {
                        runner.disconnect();
                    }
                    runner.clear_target();
                    runner.log(
                        runner.execution_id(),
                        Severity::Error,
                        LogKind::Error,
                        message.clone(),
                        runner.execution_duration(),
                    );
                    if !execution_completed {
                        runner.log(
                            runner.execution_id(),
                            Severity::Info,
                            LogKind::ExecutionCompleted,
                            format_execution_failure(runner.execution_duration()),
                            runner.execution_duration(),
                        );
                    }
                    let sign_in_required =
                        crate::oidc::failure(&error) == crate::oidc::Failure::SignInRequired;
                    runner.emit(Event::Error {
                        message,
                        disconnected,
                        sign_in_required,
                        statement_error,
                    });
                }
                idle_started = Instant::now();
                idle_refresh = None;
            }
            runner.disconnect();
        });
        Self {
            session_identity,
            tx,
            events,
            logs,
            event_tx,
            cancelled,
            target,
            wake,
            generation,
            next_execution: Arc::new(AtomicU64::new(1)),
            stopped,
            done,
            idle_guard,
            download,
        }
    }

    pub fn run(&self, profile: Profile, sql: String) -> ExecutionId {
        let execution_id = ExecutionId(self.next_execution.fetch_add(1, Ordering::SeqCst));
        self.run_with_id(profile, sql, execution_id)
    }
    pub fn run_with_id(
        &self,
        profile: Profile,
        sql: String,
        execution_id: ExecutionId,
    ) -> ExecutionId {
        self.run_statements_with_id(profile, vec![sql], execution_id)
    }
    pub fn run_statements(&self, profile: Profile, statements: Vec<String>) -> ExecutionId {
        let execution_id = ExecutionId(self.next_execution.fetch_add(1, Ordering::SeqCst));
        self.run_statements_with_id(profile, statements, execution_id)
    }
    pub fn run_statements_with_id(
        &self,
        profile: Profile,
        statements: Vec<String>,
        execution_id: ExecutionId,
    ) -> ExecutionId {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.cancelled.store(false, Ordering::SeqCst);
        let _ = self
            .tx
            .send(Command::Run(Box::new(profile), statements, execution_id));
        execution_id
    }
    pub fn more(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.cancelled.store(false, Ordering::SeqCst);
        let _ = self.tx.send(Command::More);
    }
    /// Append this exact result's delivered prefix and remaining worker-owned cursor.
    pub fn drain(
        &self,
        execution: ExecutionId,
        source: Arc<crate::export::Snapshot>,
        jobs: &crate::export::Jobs,
        cancel: Arc<AtomicBool>,
    ) -> std::io::Result<Arc<Download>> {
        self.drain_with_transfer(execution, source, jobs, cancel, None)
    }
    /// Capture an export-only fetch policy without changing the live query's settings.
    pub fn drain_with_transfer(
        &self,
        execution: ExecutionId,
        source: Arc<crate::export::Snapshot>,
        jobs: &crate::export::Jobs,
        cancel: Arc<AtomicBool>,
        transfer: Option<crate::model::transfer::Transfer>,
    ) -> std::io::Result<Arc<Download>> {
        let profile = self
            .session_identity
            .lock_unpoisoned()
            .as_ref()
            .map(|session| session.profile.clone())
            .ok_or_else(|| std::io::Error::other("The result session ended."))?;
        let transfer = transfer.unwrap_or_else(|| profile.transfer.clone());
        transfer.validate().map_err(std::io::Error::other)?;
        let table = source.table(None);
        let transport = crate::export::budget::GLOBAL.allowance(64 * crate::export::budget::MIB)?;
        let (spool, producer) =
            crate::export::spool::Spool::new(table.columns, table.rows.context())?;
        let download = Download::new(spool, cancel.clone());
        let callback_download = Arc::downgrade(&download);
        let guard = jobs.register_for_profile(
            cancel,
            Some(Arc::new(move || {
                if let Some(download) = callback_download.upgrade() {
                    download.cancel_in_background();
                }
            })),
            profile.id,
            profile.transfer.settings().concurrent_exports,
        )?;
        self.tx
            .send(Command::Drain(Box::new(Drain {
                execution,
                transfer,
                source,
                producer,
                download: download.clone(),
                _guard: guard,
                _transport: transport,
            })))
            .map_err(|_| std::io::Error::other("The query worker stopped."))?;
        Ok(download)
    }
    pub fn update_profile(&self, profile: Profile) -> Result<()> {
        profile.lifecycle.validate()?;
        profile.transfer.validate()?;
        if let Some(session) = self.session_identity.lock_unpoisoned().as_mut()
            && session.profile.connection_identity_eq(&profile)
        {
            session.profile = profile.clone();
        }
        let _ = self.tx.send(Command::UpdateProfile(Box::new(profile)));
        Ok(())
    }
    /// Change idle protection without restarting the idle timer.
    /// Explicit disconnection and keep-alive queries do not use this guard.
    pub fn set_idle_guard(&self, guard: Option<IdleGuard>) {
        *self.idle_guard.lock_unpoisoned() = guard;
    }
    pub fn disconnect(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        let _ = self.tx.send(Command::Disconnect);
    }
    pub fn shutdown(&self) {
        if !self.stopped.swap(true, Ordering::SeqCst) {
            self.cancel();
            let _ = self.tx.send(Command::Shutdown);
        }
    }
    /// The sender is dropped after the single completion notification.
    pub fn is_finished(&self) -> bool {
        !matches!(self.done.try_recv(), Err(mpsc::TryRecvError::Empty))
    }
    pub fn wait_for_shutdown(&self, timeout: Duration) {
        let _ = self.done.recv_timeout(timeout);
    }
    pub fn cancel(&self) {
        if let Some(download) = self.download.lock_unpoisoned().clone() {
            download.cancel();
            return;
        }
        self.cancelled.store(true, Ordering::SeqCst);
        let cancellation = {
            let mut state = self.target.lock_unpoisoned();
            match state.target.clone() {
                Some(CancelTarget::Transport(transport)) => {
                    state.transport_aborted = true;
                    Some(CancelTarget::Transport(transport))
                }
                Some(CancelTarget::Operation(operation)) => {
                    Some(CancelTarget::Operation(operation))
                }
                None => None,
            }
        };
        match cancellation {
            Some(CancelTarget::Transport(transport)) => {
                transport.abort_transport();
            }
            Some(CancelTarget::Operation(cancellation)) => {
                let tx = self.event_tx.clone();
                let wake = self.wake.clone();
                let generation = self.generation.clone();
                let current = generation.load(Ordering::SeqCst);
                thread::spawn(move || {
                    if let Err(error) = cancellation.cancel()
                        && generation.load(Ordering::SeqCst) == current
                    {
                        let _ = tx.send(Event::CancelError(format!(
                            "Cancellation request failed: {error:#}"
                        )));
                        wake();
                    }
                });
            }
            None => {}
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Runner {
    session_identity: Arc<Mutex<Option<SessionIdentity>>>,
    idle_guard: Arc<Mutex<Option<IdleGuard>>>,
    stopped: Arc<AtomicBool>,
    session: Option<Box<dyn Session>>,
    profile: Option<Profile>,
    rows: usize,
    bytes: usize,
    current_execution: Option<ExecutionId>,
    execution: Option<ExecutionTiming>,
    cancelled: Arc<AtomicBool>,
    target: Target,
    tx: mpsc::Sender<Event>,
    log_tx: mpsc::Sender<LogEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
    connector: Arc<dyn Connector>,
    credentials: CredentialProvider,
    download: Arc<Mutex<Option<Arc<Download>>>>,
    cursor: Cursor,
    pending: Option<Pending>,
    /// Buffered preview of the latest non-final result-producing statement in a
    /// multi-statement run, flushed only if no later statement produces results.
    buffered_result: Option<BufferedResult>,
    /// Rows collected so far while fetching a non-final statement preview.
    buffer_draft: Option<BufferDraft>,
}

struct BufferedResult {
    sql: String,
    columns: Vec<Column>,
    export_context: crate::export::Context,
    rows: Vec<Row>,
    cursor: Cursor,
    duration: Duration,
    partial: bool,
    limited: bool,
}

struct BufferDraft {
    sql: String,
    columns: Vec<Column>,
    export_context: crate::export::Context,
    rows: Vec<Row>,
}

struct ExecutionTiming {
    id: ExecutionId,
    started: Instant,
    fetch_page: usize,
    execution_completed: bool,
}

struct FetchSummary {
    execution_id: Option<ExecutionId>,
    started: Instant,
    page: usize,
    start_row: usize,
    fetched: usize,
    more: bool,
    limited: bool,
}

enum PreviewOutcome {
    Ready { more: bool, limited: bool },
    Cancelled,
}

impl Runner {
    fn emit(&self, event: Event) {
        let _ = self.tx.send(event);
        (self.wake)();
    }
    fn log(
        &self,
        execution_id: Option<ExecutionId>,
        severity: Severity,
        kind: LogKind,
        text: impl Into<String>,
        duration: Option<Duration>,
    ) {
        let mut event = LogEvent::at(SystemTime::now(), execution_id, severity, kind, text);
        event.duration = duration;
        self.emit_log(event);
    }
    fn emit_log(&self, event: LogEvent) {
        let _ = self.log_tx.send(event);
        (self.wake)();
    }
    fn execution_id(&self) -> Option<ExecutionId> {
        self.current_execution
    }
    fn execution_duration(&self) -> Option<Duration> {
        self.execution
            .as_ref()
            .map(|execution| execution.started.elapsed())
    }
    fn complete_execution(&mut self, has_results: bool) {
        let Some(execution) = self.execution.as_mut() else {
            return;
        };
        if execution.execution_completed {
            return;
        }
        execution.execution_completed = true;
        let duration = execution.started.elapsed();
        let execution_id = execution.id;
        let row_count = if has_results {
            None
        } else {
            self.session
                .as_ref()
                .and_then(|session| session.row_count())
        };
        self.log(
            Some(execution_id),
            Severity::Info,
            LogKind::ExecutionCompleted,
            match (has_results, row_count) {
                (true, _) => format!(
                    "Query finished on the server ({})",
                    format_duration(duration)
                ),
                (false, Some(rows)) => format!(
                    "Query finished on the server: {} ({})",
                    row_count_label(rows),
                    format_duration(duration)
                ),
                (false, None) => format!(
                    "Query finished on the server without a result set ({})",
                    format_duration(duration)
                ),
            },
            Some(duration),
        );
        if let Some(rows) = row_count {
            self.emit(Event::RowCount(rows));
        }
    }
    fn clear_target(&self) {
        let mut state = self.target.lock_unpoisoned();
        state.target = None;
        state.transport_aborted = false;
    }

    fn set_operation_target(&self, cancellation: Arc<dyn Cancellation>) {
        let mut state = self.target.lock_unpoisoned();
        state.target = Some(CancelTarget::Operation(cancellation));
    }

    fn connection_control(&self) -> crate::connector::ConnectionControl {
        let target = self.target.clone();
        let cancelled = self.cancelled.clone();
        crate::connector::ConnectionControl::new(
            cancelled.clone(),
            Arc::new(move |transport| {
                let mut state = target.lock_unpoisoned();
                if cancelled.load(Ordering::SeqCst) || state.transport_aborted {
                    state.transport_aborted = true;
                    drop(state);
                    transport.abort_transport();
                    return Err(crate::export::Cancelled.into());
                }
                state.target = Some(CancelTarget::Transport(transport));
                Ok(())
            }),
        )
    }

    fn disconnect(&mut self) {
        *self.session_identity.lock_unpoisoned() = None;
        self.cursor = Cursor::Unavailable;
        self.pending = None;
        if let Some(mut session) = self.session.take() {
            let _ = session.close();
        }
        self.target.lock_unpoisoned().target = None;
        self.profile = None;
    }
    fn update_profile(&mut self, profile: Profile) {
        if self.session.is_some()
            && self
                .profile
                .as_ref()
                .is_some_and(|current| current.connection_identity_eq(&profile))
        {
            self.profile = Some(profile);
        }
    }
    fn prepare_session(
        &mut self,
        profile: Profile,
        execution_id: ExecutionId,
        control: Option<&crate::connector::ConnectionControl>,
        cancel: Arc<AtomicBool>,
    ) -> Result<()> {
        let reconnect = self.session.is_none()
            || self
                .profile
                .as_ref()
                .is_none_or(|current| !current.connection_identity_eq(&profile));
        if reconnect {
            if let Some(control) = control {
                control.check()?;
                if let Some(transport) = self
                    .session
                    .as_ref()
                    .and_then(|session| session.transport_cancellation())
                {
                    control.register(transport)?;
                }
            }
            let had_session = self.session.is_some();
            self.disconnect();
            if let Some(control) = control
                && let Err(error) = control.check()
            {
                if had_session {
                    self.emit(Event::Disconnected);
                }
                return Err(error);
            }
            let connect_started = Instant::now();
            self.emit(Event::Connecting);
            let cancelled = cancel;
            let events = self.tx.clone();
            let wake = self.wake.clone();
            let secret =
                (self.credentials)(&profile)?.with_control(crate::external_auth::Control::new(
                    Arc::new(move || cancelled.load(Ordering::SeqCst)),
                    Arc::new(move |waiting| {
                        let _ = events.send(Event::Authenticating(waiting));
                        wake();
                    }),
                ));
            self.session = Some(match control {
                Some(control) => self
                    .connector
                    .connect_controlled(&profile, secret, control)?,
                None => self.connector.connect(&profile, secret)?,
            });
            *self.session_identity.lock_unpoisoned() = Some(SessionIdentity {
                generation: uuid::Uuid::new_v4(),
                profile: profile.clone(),
            });
            self.log(
                Some(execution_id),
                Severity::Info,
                LogKind::Connected,
                format!(
                    "Connected to {} ({})",
                    profile.name,
                    format_duration(connect_started.elapsed())
                ),
                Some(connect_started.elapsed()),
            );
            self.profile = Some(profile);
            self.emit(Event::Connected);
        } else {
            if let Some(session) = self.session_identity.lock_unpoisoned().as_mut() {
                session.profile = profile.clone();
            }
            self.profile = Some(profile);
        }
        if let Some(control) = control {
            control.check()?;
            if let Some(transport) = self.session_ref()?.transport_cancellation() {
                control.register(transport)?;
            }
        }
        Ok(())
    }

    /// The open session of the tab. `prepare_session` opens it before a
    /// statement uses it.
    fn session_mut(&mut self) -> Result<&mut (dyn Session + 'static)> {
        self.session
            .as_deref_mut()
            .context("Session is disconnected")
    }

    fn session_ref(&self) -> Result<&(dyn Session + 'static)> {
        self.session.as_deref().context("Session is disconnected")
    }

    fn run(
        &mut self,
        profile: Profile,
        statements: Vec<String>,
        execution_id: ExecutionId,
    ) -> Result<()> {
        anyhow::ensure!(
            !statements.is_empty(),
            "Write or select a SQL statement first."
        );
        let total = statements.len();
        let multi = total > 1;
        let profile_name = profile.name.clone();
        self.cursor = Cursor::Unavailable;
        self.pending = None;
        self.buffered_result = None;
        self.buffer_draft = None;
        self.current_execution = Some(execution_id);
        self.execution = None;
        profile.lifecycle.validate()?;
        // Before the session opens, so that blocked SQL does not connect.
        // The session stays: the statement did not reach the server.
        if let Err(error) = statements
            .iter()
            .try_for_each(|sql| profile.check_read_only(sql))
        {
            let message = error.to_string();
            self.log(
                Some(execution_id),
                Severity::Error,
                LogKind::Error,
                message.clone(),
                None,
            );
            self.emit(Event::Error {
                message,
                disconnected: false,
                sign_in_required: false,
                statement_error: None,
            });
            return Ok(());
        }
        self.rows = 0;
        self.bytes = 0;
        if multi {
            let first = &statements[0];
            self.emit_log(
                LogEvent::at(
                    SystemTime::now(),
                    Some(execution_id),
                    Severity::Info,
                    LogKind::Submitted,
                    format!("Submitted statement 1 of {total}:\n{first}"),
                )
                .with_connection(profile_name.clone())
                .with_sql(first.clone()),
            );
        }
        self.clear_target();
        let control = self.connection_control();
        self.prepare_session(
            profile,
            execution_id,
            Some(&control),
            self.cancelled.clone(),
        )?;
        let (was_aborted, was_cancelled) = {
            let mut state = self.target.lock_unpoisoned();
            if state.transport_aborted {
                (true, true)
            } else if self.cancelled.load(Ordering::SeqCst) {
                state.target = None;
                (false, true)
            } else {
                (false, false)
            }
        };
        if was_aborted {
            return Err(crate::export::Cancelled.into());
        }
        if was_cancelled {
            self.log(
                Some(execution_id),
                Severity::Info,
                LogKind::Cancelled,
                "Execution cancelled before submission",
                self.execution_duration(),
            );
            self.emit(Event::Cancelled);
            return Ok(());
        }
        for (offset, sql) in statements.into_iter().enumerate() {
            let index = offset + 1;
            let is_last = index == total;
            if offset > 0 {
                if self.cancelled.load(Ordering::SeqCst) {
                    self.flush_buffered_result();
                    self.log(
                        Some(execution_id),
                        Severity::Info,
                        LogKind::Cancelled,
                        format!("Execution cancelled before statement {index} of {total}"),
                        None,
                    );
                    self.emit(Event::Cancelled);
                    return Ok(());
                }
                self.emit_log(
                    LogEvent::at(
                        SystemTime::now(),
                        Some(execution_id),
                        Severity::Info,
                        LogKind::Submitted,
                        format!("Submitted statement {index} of {total}:\n{sql}"),
                    )
                    .with_connection(profile_name.clone())
                    .with_sql(sql.clone()),
                );
            }
            if multi {
                self.emit(Event::StatementStarted { index, total });
            } else {
                self.emit(Event::Running);
            }
            self.rows = 0;
            self.bytes = 0;
            self.pending = None;
            self.execution = Some(ExecutionTiming {
                id: execution_id,
                started: Instant::now(),
                fetch_page: 0,
                execution_completed: false,
            });
            self.target.lock_unpoisoned().target = None;
            let cancellation = self.session_mut()?.execute_controlled(&sql, &control)?;
            let (was_aborted, was_cancelled) = {
                let mut state = self.target.lock_unpoisoned();
                let was_aborted = state.transport_aborted;
                let was_cancelled = self.cancelled.load(Ordering::SeqCst);
                state.target = Some(CancelTarget::Operation(cancellation.clone()));
                (was_aborted, was_cancelled)
            };
            if was_aborted {
                return Err(crate::export::Cancelled.into());
            }
            self.emit_session(execution_id);
            self.log(
                Some(execution_id),
                Severity::Info,
                LogKind::ExecutionStarted,
                "SQL accepted by the server",
                None,
            );
            // Catch cancellation requested before ExecuteStatement returned its handle.
            if was_cancelled {
                cancellation.cancel()?;
            }
            let state = wait_for_result(self.session_mut()?, None)?;
            let finished = matches!(state, QueryState::Finished { .. });
            match state {
                QueryState::Cancelled => {
                    self.session_mut()?.close_operation()?;
                    self.clear_target();
                    self.flush_buffered_result();
                    self.log(
                        Some(execution_id),
                        Severity::Info,
                        LogKind::Cancelled,
                        "Query cancelled by the server",
                        self.execution_duration(),
                    );
                    self.emit(Event::Cancelled);
                    return Ok(());
                }
                QueryState::Streaming { has_results } | QueryState::Finished { has_results } => {
                    if self.cancelled.load(Ordering::SeqCst) {
                        let finished = if finished {
                            true
                        } else {
                            cancellation.cancel()?;
                            matches!(
                                self.session_mut()?.finish_execution()?,
                                Completion::Finished { .. }
                            )
                        };
                        self.session_mut()?.close_operation()?;
                        self.clear_target();
                        self.flush_buffered_result();
                        if finished {
                            self.log(
                                Some(execution_id),
                                Severity::Info,
                                LogKind::Cancelled,
                                "Query finished after cancellation was requested",
                                self.execution_duration(),
                            );
                        } else {
                            self.log(
                                Some(execution_id),
                                Severity::Info,
                                LogKind::Cancelled,
                                "Query cancelled by the server",
                                self.execution_duration(),
                            );
                        }
                        if finished && !multi {
                            self.emit(Event::Ready {
                                more: false,
                                limited: false,
                            });
                        } else {
                            self.emit(Event::Cancelled);
                        }
                        return Ok(());
                    }
                    let columns = if has_results {
                        self.session_mut()?.columns()?
                    } else {
                        Vec::new()
                    };
                    if columns.is_empty() {
                        if !finished && self.finish_preview_execution()? {
                            return Ok(());
                        }
                        // Read the row count before the operation closes.
                        self.complete_execution(false);
                        self.session_mut()?.close_operation()?;
                        self.clear_target();
                        continue;
                    }
                    // Kyuubi/Spark synthesizes a 1-column `Result: STRING` schema with 0 rows for
                    // DDL and DML commands such as `CREATE VIEW` and `DROP VIEW`. Peek the first
                    // batch in multi-statement runs so empty command placeholders do not overwrite
                    // an earlier result set.
                    let is_kyuubi = self.profile.as_ref().is_some_and(|profile| {
                        profile.database_type == crate::model::DatabaseType::Kyuubi
                    });
                    let initial_batch = if multi
                        && is_kyuubi
                        && is_kyuubi_placeholder_schema(&columns)
                        && !crate::sql::starts_with_query_keyword(
                            &sql,
                            crate::model::DatabaseType::Kyuubi,
                        ) {
                        if self.finish_cancelled_fetch()? {
                            return Ok(());
                        }
                        let _fetch_memory = crate::export::budget::GLOBAL
                            .acquire(128 * crate::export::budget::MIB)?;
                        let batch = self.session_mut()?.fetch(PREVIEW_ROWS)?;
                        if self.finish_cancelled_fetch()? {
                            return Ok(());
                        }
                        if batch.rows.is_empty() && !self.session_ref()?.result_limited() {
                            if !finished && self.finish_preview_execution()? {
                                return Ok(());
                            }
                            self.complete_execution(false);
                            self.session_mut()?.close_operation()?;
                            self.clear_target();
                            continue;
                        }
                        Some(batch)
                    } else {
                        None
                    };
                    if finished {
                        self.complete_execution(true);
                    }
                    let export_context = self.session_ref()?.export_context();
                    if is_last {
                        self.buffered_result = None;
                        self.buffer_draft = None;
                        if multi {
                            self.emit(Event::ResultStarted { sql });
                        }
                        self.emit(Event::Columns(columns));
                        self.emit(Event::ExportContext(export_context));
                        match self.fetch_preview_for(true, multi, initial_batch)? {
                            PreviewOutcome::Cancelled => return Ok(()),
                            PreviewOutcome::Ready { more, limited } => {
                                self.emit(Event::Ready { more, limited });
                                return Ok(());
                            }
                        }
                    } else {
                        self.buffer_draft = Some(BufferDraft {
                            sql,
                            columns,
                            export_context,
                            rows: Vec::new(),
                        });
                        match self.fetch_preview_for(false, multi, initial_batch)? {
                            PreviewOutcome::Cancelled => return Ok(()),
                            PreviewOutcome::Ready { .. } => {}
                        }
                    }
                }
                QueryState::Running => anyhow::bail!("The query result is not ready"),
            }
        }
        let limited = self.flush_buffered_result();
        self.emit(Event::Ready {
            more: false,
            limited,
        });
        Ok(())
    }

    /// Emits any buffered non-final result set to the UI once, returning whether
    /// it hit the preview limit.
    fn flush_buffered_result(&mut self) -> bool {
        let Some(result) = self.buffered_result.take() else {
            return false;
        };
        let execution_id = self.current_execution;
        self.emit(Event::ResultStarted { sql: result.sql });
        self.emit(Event::Columns(result.columns));
        self.emit(Event::ExportContext(result.export_context));
        if !result.rows.is_empty() {
            self.emit(Event::Rows(result.rows));
        }
        self.cursor = result.cursor;
        if let Some(execution) = execution_id {
            self.emit(Event::Cursor {
                execution,
                state: result.cursor,
            });
        }
        self.emit(Event::ResultFinished {
            duration: result.duration,
            partial: result.partial,
        });
        result.limited
    }

    /// On error or cancellation, flushes partial rows downloaded for the
    /// in-progress non-final statement if any; otherwise flushes any earlier
    /// completed buffered result.
    fn flush_pending_buffer(&mut self) {
        if let Some(draft) = self.buffer_draft.take()
            && !draft.rows.is_empty()
        {
            self.buffered_result = None;
            self.emit(Event::ResultStarted { sql: draft.sql });
            self.emit(Event::Columns(draft.columns));
            self.emit(Event::ExportContext(draft.export_context));
            self.emit(Event::Rows(draft.rows));
            return;
        }
        self.flush_buffered_result();
    }

    fn finish_preview_execution(&mut self) -> Result<bool> {
        if self
            .execution
            .as_ref()
            .is_some_and(|execution| !execution.execution_completed)
        {
            let completion = self.session_mut()?.finish_execution()?;
            if completion == Completion::Cancelled {
                self.cancelled.store(true, Ordering::SeqCst);
            }
            if self.finish_cancelled_fetch()? {
                return Ok(true);
            }
            if let Completion::Finished { has_results } = completion {
                self.complete_execution(has_results);
            }
        }
        self.finish_cancelled_fetch()
    }

    fn fetch_preview(&mut self) -> Result<()> {
        if let PreviewOutcome::Ready { more, limited } =
            self.fetch_preview_for(true, false, None)?
        {
            self.emit(Event::Ready { more, limited });
        }
        Ok(())
    }

    fn fetch_preview_for(
        &mut self,
        keep_cursor: bool,
        multi: bool,
        mut initial_batch: Option<crate::model::Batch>,
    ) -> Result<PreviewOutcome> {
        if self.pending.is_some() {
            self.set_cursor(Cursor::Available);
            return Ok(PreviewOutcome::Ready {
                more: false,
                limited: true,
            });
        }
        let execution_id = self.execution_id();
        let fetch_started = Instant::now();
        let page = self
            .execution
            .as_mut()
            .map(|execution| {
                execution.fetch_page += 1;
                execution.fetch_page
            })
            .unwrap_or(1);
        self.log(
            execution_id,
            Severity::Info,
            LogKind::FetchStarted,
            format!("Fetching preview page {page}"),
            None,
        );
        let start_row = self.rows;
        let mut fetched = 0;
        let live_cursor = self
            .profile
            .as_ref()
            .is_some_and(|profile| profile.database_type == crate::model::DatabaseType::Kyuubi);
        while fetched < PREVIEW_ROWS {
            if self.finish_cancelled_fetch()? {
                return Ok(PreviewOutcome::Cancelled);
            }
            let fetch_memory = live_cursor
                .then(|| crate::export::budget::GLOBAL.acquire(128 * crate::export::budget::MIB))
                .transpose()?;
            let batch = match initial_batch.take() {
                Some(batch) => batch,
                None => self.session_mut()?.fetch(PREVIEW_ROWS - fetched)?,
            };
            // A blocked fetch may return after Cancel was requested.
            if self.finish_cancelled_fetch()? {
                return Ok(PreviewOutcome::Cancelled);
            }
            let count = batch.rows.len();
            anyhow::ensure!(
                count <= PREVIEW_ROWS - fetched,
                "Connector returned more rows than requested"
            );
            let bytes: usize = batch
                .rows
                .iter()
                .map(|row| {
                    row.capacity() * std::mem::size_of::<Option<String>>()
                        + row.iter().flatten().map(String::capacity).sum::<usize>()
                })
                .sum();
            let limited = self.session_ref()?.result_limited()
                || self.rows + count > MAX_RESULT_ROWS
                || self.bytes.saturating_add(bytes) > MAX_RESULT_BYTES;
            if limited || count == 0 {
                if self.finish_preview_execution()? {
                    return Ok(PreviewOutcome::Cancelled);
                }
                let buffered = self.buffer_draft.is_some();
                if keep_cursor
                    && limited
                    && count > 0
                    && live_cursor
                    && !self.session_ref()?.result_limited()
                {
                    self.pending = Some(Pending {
                        rows: batch.rows,
                        _memory: fetch_memory.unwrap(),
                    });
                    self.set_cursor(Cursor::Available);
                } else {
                    self.session_mut()?.close_operation()?;
                    self.clear_target();
                    self.pending = None;
                    let cursor = if limited {
                        Cursor::Unavailable
                    } else {
                        Cursor::Complete
                    };
                    if buffered {
                        self.cursor = cursor;
                    } else {
                        self.set_cursor(cursor);
                    }
                }
                self.fetch_completed(FetchSummary {
                    execution_id,
                    started: fetch_started,
                    page,
                    start_row,
                    fetched,
                    more: false,
                    limited,
                });
                let duration = self.execution_duration().unwrap_or_default();
                if let Some(draft) = self.buffer_draft.take() {
                    self.buffered_result = Some(BufferedResult {
                        sql: draft.sql,
                        columns: draft.columns,
                        export_context: draft.export_context,
                        rows: draft.rows,
                        cursor: self.cursor,
                        duration,
                        partial: limited,
                        limited,
                    });
                } else if multi {
                    self.emit(Event::ResultFinished {
                        duration,
                        partial: limited,
                    });
                }
                return Ok(PreviewOutcome::Ready {
                    more: false,
                    limited,
                });
            }
            fetched += count;
            self.rows += count;
            self.bytes += bytes;
            if let Some(draft) = &mut self.buffer_draft {
                draft.rows.extend(batch.rows);
            } else {
                self.emit(Event::Rows(batch.rows));
            }
        }
        if !keep_cursor {
            // Probe for one more row before closing so an exact page-sized result
            // (for example 1,000 rows followed by COMMIT) stays complete, not partial.
            let mut has_more = self.session_ref()?.result_limited();
            if !has_more {
                if self.finish_cancelled_fetch()? {
                    return Ok(PreviewOutcome::Cancelled);
                }
                let _fetch_memory = live_cursor
                    .then(|| {
                        crate::export::budget::GLOBAL.acquire(128 * crate::export::budget::MIB)
                    })
                    .transpose()?;
                let probe = self.session_mut()?.fetch(1)?;
                if self.finish_cancelled_fetch()? {
                    return Ok(PreviewOutcome::Cancelled);
                }
                has_more = !probe.rows.is_empty() || self.session_ref()?.result_limited();
            }
            self.fetch_completed(FetchSummary {
                execution_id,
                started: fetch_started,
                page,
                start_row,
                fetched,
                more: has_more,
                limited: false,
            });
            if self.finish_preview_execution()? {
                return Ok(PreviewOutcome::Cancelled);
            }
            self.session_mut()?.close_operation()?;
            self.clear_target();
            self.pending = None;
            let cursor = if has_more {
                Cursor::Unavailable
            } else {
                Cursor::Complete
            };
            let duration = self.execution_duration().unwrap_or_default();
            if let Some(draft) = self.buffer_draft.take() {
                self.cursor = cursor;
                self.buffered_result = Some(BufferedResult {
                    sql: draft.sql,
                    columns: draft.columns,
                    export_context: draft.export_context,
                    rows: draft.rows,
                    cursor,
                    duration,
                    partial: has_more,
                    limited: false,
                });
            } else {
                self.set_cursor(cursor);
                if multi {
                    self.emit(Event::ResultFinished {
                        duration,
                        partial: has_more,
                    });
                }
            }
            return Ok(PreviewOutcome::Ready {
                more: false,
                limited: false,
            });
        }
        self.fetch_completed(FetchSummary {
            execution_id,
            started: fetch_started,
            page,
            start_row,
            fetched,
            more: true,
            limited: false,
        });
        if self.finish_preview_execution()? {
            return Ok(PreviewOutcome::Cancelled);
        }
        self.set_cursor(if live_cursor {
            Cursor::Available
        } else {
            Cursor::Unavailable
        });
        if multi {
            self.emit(Event::ResultFinished {
                duration: self.execution_duration().unwrap_or_default(),
                partial: false,
            });
        }
        Ok(PreviewOutcome::Ready {
            more: true,
            limited: false,
        })
    }

    fn set_cursor(&mut self, state: Cursor) {
        self.cursor = state;
        if let Some(execution) = self.current_execution {
            self.emit(Event::Cursor { execution, state });
        }
    }

    fn drain(&mut self, drain: Drain) {
        let Drain {
            execution,
            transfer,
            source,
            mut producer,
            download,
            _guard,
            _transport,
        } = drain;
        // More can have been queued while the dialog's snapshot was open.
        // Refuse a stale prefix before advancing or cancelling any cursor.
        if self.current_execution != Some(execution)
            || self.cursor != Cursor::Available
            || source.row_count() != self.rows
        {
            let message =
                "The result changed. Reopen Export to use the current downloaded rows.".to_owned();
            download
                .spool()
                .expect("A cursor drain has a spool")
                .fail(message.clone());
            drop(producer);
            drop(source);
            drop(_transport);
            drop(_guard);
            self.emit(Event::DownloadFailed {
                execution,
                message,
                consumed: false,
                disconnected: false,
            });
            return;
        }
        let target = match self.target.lock_unpoisoned().target.clone() {
            Some(CancelTarget::Operation(target)) => Some(target),
            _ => None,
        };
        let Some(target) = target else {
            let message = "The result cursor is no longer available.".to_owned();
            download
                .spool()
                .expect("A cursor drain has a spool")
                .fail(message.clone());
            drop(producer);
            drop(source);
            drop(_transport);
            drop(_guard);
            self.emit(Event::DownloadFailed {
                execution,
                message,
                consumed: false,
                disconnected: false,
            });
            return;
        };
        if let Err(error) = download.bind(target, _guard.fork()) {
            download
                .spool()
                .expect("A cursor drain has a spool")
                .cancel();
            drop(producer);
            drop(source);
            drop(_transport);
            drop(_guard);
            self.emit(Event::DownloadFailed {
                execution,
                message: error.to_string(),
                consumed: false,
                disconnected: false,
            });
            return;
        }
        *self.download.lock_unpoisoned() = Some(download.clone());
        self.set_cursor(Cursor::Draining);
        let started = Instant::now();
        let mut count = 0usize;
        let mut progress_dirty = false;
        let context = source.table(None).rows.context().clone();
        let mut preview = run_export::ExportPreview::new(self.rows, self.bytes);
        let result = (|| -> Result<()> {
            let mut profile = self
                .profile
                .as_ref()
                .context("Session is disconnected")?
                .clone();
            profile.transfer = transfer;
            let session = self.session_mut()?;
            session.configure_export(&profile.transfer)?;
            session.start_export_fetch()?;
            for batch in source.batches() {
                producer.append(batch, download.cancelled())?;
                count += batch.len();
            }
            if let Some(mut pending) = self.pending.take() {
                producer.append(&pending.rows, download.cancelled())?;
                count += pending.rows.len();
                preview.append(self, execution, &mut pending.rows, &context)?;
            }
            let transfer_started = Instant::now();
            let initial_bytes = download.spool().unwrap().bytes();
            let mut last_progress: Option<Instant> = None;
            loop {
                crate::export::check_cancelled(download.cancelled())?;
                let _fetch_memory = producer.reserve_fetch()?;
                let requested = self.session_ref()?.export_fetch_rows();
                anyhow::ensure!(
                    (1..=crate::model::transfer::MAX_FETCH_ROWS).contains(&requested),
                    "Invalid export fetch count"
                );
                let mut batch = self.session_mut()?.fetch(requested)?;
                crate::export::check_cancelled(download.cancelled())?;
                anyhow::ensure!(
                    batch.rows.len() <= requested,
                    "Connector returned more rows than requested"
                );
                if batch.rows.is_empty() {
                    break;
                }
                producer.append(&batch.rows, download.cancelled())?;
                count += batch.rows.len();
                preview.append(self, execution, &mut batch.rows, &context)?;
                let bytes = download
                    .spool()
                    .expect("A cursor drain has a spool")
                    .bytes();
                let now = Instant::now();
                let should_emit = last_progress
                    .is_none_or(|prev| now.duration_since(prev) >= run_export::PROGRESS_INTERVAL)
                    || (profile.database_type == crate::model::DatabaseType::Kyuubi
                        && profile.transfer.settings().speed_limit_mb > 0);
                if should_emit {
                    last_progress = Some(now);
                    progress_dirty = false;
                    self.emit(Event::DownloadProgress {
                        execution,
                        rows: count,
                        bytes,
                        elapsed: started.elapsed(),
                        percentage: None,
                    });
                } else {
                    progress_dirty = true;
                }
                drop(batch);
                run_export::pace(
                    &profile,
                    bytes.saturating_sub(initial_bytes),
                    transfer_started,
                    download.cancelled(),
                )?;
            }
            self.session_mut()?.close_operation()?;
            download.complete(producer)?;
            Ok(())
        })();
        if progress_dirty {
            self.emit(Event::DownloadProgress {
                execution,
                rows: count,
                bytes: download
                    .spool()
                    .expect("A cursor drain has a spool")
                    .bytes(),
                elapsed: started.elapsed(),
                percentage: None,
            });
        }
        self.rows = preview.rows;
        self.bytes = preview.bytes;
        if result.is_ok() {
            self.emit(Event::PreviewComplete {
                execution,
                complete: count == preview.rows,
            });
        }
        let event = match result {
            Ok(()) => {
                self.clear_target();
                *self.download.lock_unpoisoned() = None;
                self.set_cursor(Cursor::Downloaded);
                Event::Downloaded {
                    execution,
                    spool: download.spool().expect("A cursor drain has a spool"),
                }
            }
            Err(error) => {
                let message = crate::connector::error_message(&error);
                download.fail(message.clone());
                let close = self
                    .session
                    .as_mut()
                    .is_none_or(|session| session.close_operation().is_err());
                let disconnected = !download.stopped() || close;
                self.clear_target();
                *self.download.lock_unpoisoned() = None;
                if disconnected {
                    self.disconnect();
                }
                self.set_cursor(Cursor::Consumed);
                Event::DownloadFailed {
                    execution,
                    message,
                    consumed: true,
                    disconnected,
                }
            }
        };
        drop(source);
        drop(_transport);
        drop(_guard);
        drop(download);
        self.emit(event);
    }

    fn fetch_completed(&self, summary: FetchSummary) {
        let FetchSummary {
            execution_id,
            started,
            page,
            start_row,
            fetched,
            more,
            limited,
        } = summary;
        let group = crate::logs::group_digits;
        let range = if fetched == 0 {
            "no rows".to_owned()
        } else {
            format!(
                "rows {}–{}",
                group(start_row + 1),
                group(start_row + fetched)
            )
        };
        let mut notes = Vec::new();
        if page > 1 {
            notes.push(format!("page {page}"));
        }
        if self.rows != fetched {
            notes.push(format!("{} loaded", group(self.rows)));
        }
        notes.push(
            if limited {
                "preview limit reached"
            } else if more {
                "more available"
            } else {
                "all rows"
            }
            .to_owned(),
        );
        notes.push(format_duration(started.elapsed()));
        self.log(
            execution_id,
            Severity::Info,
            LogKind::FetchCompleted,
            format!("Fetched {range} ({})", notes.join(", ")),
            Some(started.elapsed()),
        );
    }

    fn finish_cancelled_fetch(&mut self) -> Result<bool> {
        if !self.cancelled.load(Ordering::SeqCst) {
            return Ok(false);
        }
        // The operation owns cancellation cleanup. Closing does not roll back SQL.
        self.session_mut()?.close_operation()?;
        self.clear_target();
        self.pending = None;
        self.cursor = Cursor::Consumed;
        self.flush_pending_buffer();
        self.log(
            self.execution_id(),
            Severity::Info,
            LogKind::Cancelled,
            "Preview fetch cancelled; downloaded rows retained",
            self.execution_duration(),
        );
        self.emit(Event::Cancelled);
        Ok(true)
    }
}

fn is_kyuubi_placeholder_schema(columns: &[Column]) -> bool {
    matches!(
        columns,
        [column] if column.name == "Result" && column.data_type.eq_ignore_ascii_case("STRING")
    )
}

fn format_duration(duration: Duration) -> String {
    format!("{:.2} s", duration.as_secs_f64())
}

fn format_execution_failure(duration: Option<Duration>) -> String {
    duration.map_or_else(
        || "Execution failed before query submission".into(),
        |duration| format!("Execution failed after {}", format_duration(duration)),
    )
}
