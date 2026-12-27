//! Read-only access for local MCP clients: grants, queries, result pages, and
//! the audit log, which also shows in Activity.
//!
//! The [`Service`] decides what a client can do. It does not depend on a user
//! interface. Its [`Host`] supplies the connections, sign-ins, and cached
//! metadata, and calls [`Service::tick`] after each wake.
mod audit;
mod clients;
mod profile;
mod protocol;
mod query;
mod transport;

use crate::{
    activity::{APPLICATION, ActivityEntry},
    assistant::broker::MAX_TOOL_OUTPUT_BYTES,
    logs::Severity,
    model::{Authentication, Profile},
    storage,
    worker::{Event, Worker},
};
use audit::Record;
use clients::KnownClients;
use query::Preview;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::{Duration, Instant, SystemTime},
};
pub use transport::bridge;
use transport::{Client, Server};
use uuid::Uuid;

/// The result of a tool call. Clients read the error text, so it must not
/// contain secrets or local paths. The only server messages in it are errors
/// of the client's own statement.
pub type Reply = Result<Value, Error>;
pub type Error = Cow<'static, str>;
/// Asks the host to call [`Service::tick`] soon. Any thread can call it.
pub type Wake = Arc<dyn Fn() + Send + Sync>;
const MAX_RUNNING: usize = 4;
const MAX_RESULTS: usize = 8;
/// Metadata calls that wait for the cache, a refresh, or a file.
const MAX_LOOKUPS: usize = 32;
/// Shorter than the tool time limit of common clients. A refresh continues
/// after it, so a later call finds the data.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(45);
/// The longest arguments of a metadata call, in bytes of JSON.
const MAX_LOOKUP_ARGUMENTS: usize = 8 * 1024;
const LOOKUP_POLL: Duration = Duration::from_millis(50);
/// Cap the SQL of a blocked query in the audit log and in Activity so repeated
/// rejected calls cannot quickly evict their history.
const MAX_BLOCKED_SQL: usize = 4 * 1024;

/// The refresh that a catalog call started, to know when it ended.
pub struct StartedRefresh {
    /// The number of refresh batches that ended before it.
    pub idle_reports: u64,
    pub scope: crate::catalog::Scope,
}

/// The answer of [`Host::metadata`].
pub enum Metadata {
    Done(Reply),
    /// Ask again soon. It has the refresh that this call started, if any.
    Wait(Option<StartedRefresh>),
    /// A background task sends the reply and wakes the host.
    Background(mpsc::Receiver<Reply>),
}

/// What the service needs from the application that runs it.
pub trait Host {
    /// All connections of the workspace. The service filters them by grant.
    fn profiles(&self) -> &[Profile];
    fn wake(&self) -> Wake;
    /// A new worker with its own session, never the worker of a query tab.
    /// Its events must wake the host.
    fn worker(&self) -> Worker;
    /// Whether the sign-in must finish in the browser, or is changing, before
    /// a new session can open. The host starts the sign-ins that
    /// [`Service::waiting_sign_ins`] returns.
    fn sign_in_pending(&self, sign_in: Uuid) -> bool;
    /// Answers a catalog or dbt tool of the assistant from cached data only.
    /// The service checks the grant first and removes error details after.
    /// Data that is missing in the cache can be read from the database, only
    /// with the connection of the call and without a browser sign-in.
    /// `started` is the refresh that an earlier attempt of this call started.
    fn metadata(
        &mut self,
        tool: &str,
        arguments: &Value,
        started: Option<&StartedRefresh>,
    ) -> Metadata;
    fn record(&mut self, connection: Uuid, entry: ActivityEntry);
    /// Adds a query tab with the SQL of a client. It must not run the SQL or
    /// change the selected tab. The error says why the host refuses the tab.
    fn open_tab(&mut self, tab: NewTab) -> Result<(), Error>;
    /// The state that a user interface shows changed.
    fn changed(&mut self);
}

/// A query tab that a client asks for.
pub struct NewTab {
    pub connection: Uuid,
    pub sql: String,
    pub title: Option<String>,
    /// The name that the client reported. Nothing proves it.
    pub client: Option<String>,
}

/// The MCP access of one workspace. The default service is unavailable.
#[derive(Default)]
pub struct Service {
    endpoint: Option<PathBuf>,
    access_path: Option<PathBuf>,
    server: Option<Server>,
    allowed: HashSet<Uuid>,
    failed: bool,
    running: Vec<Running>,
    waiting: Vec<WaitingSignIn>,
    lookups: Vec<Lookup>,
    stopping: Vec<Worker>,
    results: Vec<Preview>,
    /// The clients that reported a name and are still connected.
    live: Vec<Client>,
    known: KnownClients,
    audit: audit::Log,
}

/// A client in Settings: connected now, or in the last 30 days.
pub struct ClientRow {
    pub name: String,
    pub label: String,
    pub sessions: usize,
    pub working: bool,
    pub last_connected: String,
}

struct Submission {
    id: Uuid,
    client: Client,
    request: Value,
    connection: Uuid,
    sql: String,
    started: Instant,
    timeout: Duration,
    /// Set when the rows become a profile instead of a result.
    profile: Option<profile::Job>,
}

impl Submission {
    fn deadline(&self) -> Instant {
        self.started + self.timeout
    }

    /// The record of an outcome, with the time that the query took.
    fn record(&self, severity: Severity, outcome: &str) -> Record {
        let message = with_duration(outcome, self.started.elapsed());
        self.exact_record(severity, &message)
    }

    fn exact_record(&self, severity: Severity, message: &str) -> Record {
        Record {
            query: Some(self.id),
            ..Record::new(self.connection, &self.client, severity, message)
        }
    }
}

struct Running {
    job: Submission,
    worker: Worker,
    preview: Preview,
    can_retry_sign_in: bool,
}

struct WaitingSignIn {
    job: Submission,
    sign_in: Uuid,
}

/// A metadata call that waits.
struct Lookup {
    client: Client,
    request: Value,
    connection: Uuid,
    tool: &'static str,
    arguments: Value,
    deadline: Instant,
    refresh: Option<StartedRefresh>,
    background: Option<mpsc::Receiver<Reply>>,
    /// The profile that starts after the catalog has the columns.
    profile: Option<profile::Request>,
}

impl Lookup {
    fn answer(&self, reply: Reply) {
        self.client
            .send(protocol::reply(self.request.clone(), reply));
    }

    /// The reply, or `None` while the call waits.
    fn poll(&mut self, host: &mut dyn Host) -> Option<Reply> {
        if self.background.is_none() {
            match host.metadata(self.tool, &self.arguments, self.refresh.as_ref()) {
                Metadata::Done(reply) => return Some(reply),
                Metadata::Wait(Some(refresh)) => self.refresh = Some(refresh),
                Metadata::Wait(None) => {}
                Metadata::Background(receiver) => self.background = Some(receiver),
            }
        }
        match self.background.as_ref().map(mpsc::Receiver::try_recv) {
            Some(Ok(reply)) => return Some(reply),
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                return Some(Err("Qrow could not read the metadata.".into()));
            }
            _ => {}
        }
        (self.deadline <= Instant::now()).then(|| {
            Err("Qrow is still reading the metadata. Call the tool again in a minute.".into())
        })
    }
}

impl Running {
    fn poll(&mut self) -> Option<Result<(), Error>> {
        if !self.job.client.connected() {
            return Some(Err("Client disconnected.".into()));
        }
        for event in self.worker.events.try_iter() {
            // Once connected, SQL may have reached the server. Never replay it.
            if matches!(event, Event::Connected) {
                self.can_retry_sign_in = false;
            }
            match self.preview.accept(event) {
                Ok(false) => {}
                Ok(true) => return Some(Ok(())),
                Err(message) => return Some(Err(message)),
            }
        }
        // After the events, so that the stage is current.
        if self.job.deadline() <= Instant::now() {
            return Some(Err(self.preview.stage.timed_out().into()));
        }
        self.worker
            .is_finished()
            .then_some(Err("Query worker stopped.".into()))
    }
}

impl Service {
    // Keep cancellation asynchronous during normal use. A workspace change
    // must also wait for workers already closing after a cancel or revocation.
    fn retire(&mut self, worker: Worker) {
        worker.shutdown();
        self.stopping.push(worker);
    }

    pub fn shutdown(&mut self) {
        self.server = None;
        let now = SystemTime::now();
        for client in std::mem::take(&mut self.live) {
            if let Some(info) = client.info() {
                self.known.record(info, now);
            }
        }
        self.allowed.clear();
        self.results.clear();
        self.lookups.clear();
        let waiting = std::mem::take(&mut self.waiting);
        let running = std::mem::take(&mut self.running);
        for job in waiting
            .iter()
            .map(|wait| &wait.job)
            .chain(running.iter().map(|query| &query.job))
        {
            // The host is closing, so nothing can show an error of the log.
            let _ = self
                .audit
                .append(&job.record(Severity::Info, "Query cancelled: MCP stopped."));
        }
        for query in running {
            self.retire(query.worker);
        }
    }

    pub fn wait_for_shutdown(&mut self, deadline: Instant) {
        for worker in self.stopping.drain(..) {
            worker.wait_for_shutdown(deadline.saturating_duration_since(Instant::now()));
        }
    }

    pub fn busy(&self) -> bool {
        !self.running.is_empty() || !self.waiting.is_empty()
    }

    pub fn busy_for(&self, connection: Uuid) -> bool {
        self.running.iter().any(|q| q.job.connection == connection)
            || self.waiting.iter().any(|w| w.job.connection == connection)
    }

    pub fn waiting_sign_ins(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.waiting.iter().map(|w| w.sign_in)
    }

    fn active_count(&self) -> usize {
        self.running.len() + self.waiting.len()
    }

    fn has_active_request(&self, client: Uuid, request: &Value) -> bool {
        self.running
            .iter()
            .any(|q| q.job.client.id == client && &q.job.request == request)
            || self
                .waiting
                .iter()
                .any(|w| w.job.client.id == client && &w.job.request == request)
            || self
                .lookups
                .iter()
                .any(|l| l.client.id == client && &l.request == request)
    }

    pub fn enabled(&self) -> bool {
        self.server.is_some()
    }

    /// Whether the workspace can serve MCP at all.
    pub fn available(&self) -> bool {
        self.endpoint.is_some()
    }

    /// Whether the last attempt to start the server failed.
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Whether clients can use the connection.
    pub fn allows(&self, connection: Uuid) -> bool {
        self.allowed.contains(&connection)
    }

    /// The text that asks a local agent to add Qrow to its MCP servers.
    pub fn prompt(&self) -> Option<String> {
        let endpoint = self.endpoint.as_ref()?;
        let command = std::env::current_exe().ok()?;
        let mut args = vec![json!("mcp")];
        // A client does not inherit a custom data directory of this window.
        if std::env::var_os("QROW_DATA_DIR").is_some()
            || *endpoint != storage::local_data_directory().join(ENDPOINT)
        {
            args.push(json!(endpoint.to_str()?));
        }
        Some(format!(
            "Add this MCP server:\n\nname: qrow\ncommand: {}\nargs: {}\n",
            json!(command.to_str()?),
            Value::Array(args)
        ))
    }

    /// MCP for the local data directory `local`, or unavailable without one.
    pub fn new(local: Option<&Path>) -> Self {
        Self {
            endpoint: local.map(|dir| dir.join(ENDPOINT)),
            known: KnownClients::load(local, SystemTime::now()),
            ..Self::default()
        }
    }

    /// The connected clients first, then the others, newest first.
    pub fn client_rows(&self) -> Vec<ClientRow> {
        let now = SystemTime::now();
        let named = |client: &Client, name: &str| client.info().is_some_and(|i| i.name == name);
        let mut rows: Vec<_> = self
            .known
            .list
            .iter()
            .map(|known| ClientRow {
                name: known.name.clone(),
                label: known.label().to_owned(),
                sessions: self.live.iter().filter(|c| named(c, &known.name)).count(),
                working: self
                    .running
                    .iter()
                    .any(|q| named(&q.job.client, &known.name))
                    || self
                        .waiting
                        .iter()
                        .any(|w| named(&w.job.client, &known.name)),
                last_connected: clients::last_connected(known, now),
            })
            .collect();
        rows.sort_by_key(|row| row.sessions == 0);
        rows
    }

    /// Records the clients that disconnected. Returns whether any did.
    fn forget_disconnected(&mut self) -> bool {
        let (live, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.live)
            .into_iter()
            .partition(Client::connected);
        self.live = live;
        let now = SystemTime::now();
        for client in &gone {
            if let Some(info) = client.info() {
                self.known.record(info, now);
            }
        }
        !gone.is_empty()
    }
}

/// The file that names the socket of the running window.
const ENDPOINT: &str = "mcp.json";

/// The endpoint file for `qrow mcp [PATH]`. A missing PATH, for example from
/// a configuration that named a workspace's endpoint file, uses the file in
/// the local data directory. The bridge checks it at each connection.
fn bridge_endpoint(path: Option<std::ffi::OsString>) -> PathBuf {
    path.map(PathBuf::from)
        .filter(|path| path.is_file())
        .unwrap_or_else(|| storage::local_data_directory().join(ENDPOINT))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    /// The call checks it for all tools.
    #[serde(rename = "connection_id")]
    _connection: Uuid,
    sql: String,
    timeout_seconds: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenTab {
    connection_id: Uuid,
    sql: String,
    title: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    connection_id: Uuid,
    result_id: Uuid,
    offset: usize,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    offset: usize,
}

#[derive(Serialize, Deserialize)]
struct SavedAccess {
    enabled: bool,
    grants: BTreeMap<Uuid, Vec<u8>>,
}

// A workspace can change on another computer while the local grants stay here.
fn profile_digest(profile: &Profile) -> anyhow::Result<Vec<u8>> {
    use ring::digest::{SHA256, digest};
    Ok(digest(&SHA256, &serde_json::to_vec(profile)?)
        .as_ref()
        .to_vec())
}

impl Service {
    /// Reads the access that the workspace saved in its local directory. Only
    /// connections that did not change since then get access again.
    pub fn restore(&mut self, local: Option<&Path>, host: &mut dyn Host) {
        let Some(local) = local.filter(|_| self.endpoint.is_some()) else {
            return;
        };
        self.restore_audit(local, host);
        let path = local.join("mcp-access.json");
        self.access_path = Some(path.clone());
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let Ok(saved) = serde_json::from_slice::<SavedAccess>(&bytes) else {
            return;
        };
        if !saved.enabled {
            return;
        }
        self.start(host);
        if !self.enabled() {
            return;
        }
        for profile in host.profiles() {
            if let Some(expected) = saved.grants.get(&profile.id)
                && profile_digest(profile).is_ok_and(|actual| actual == *expected)
            {
                self.allowed.insert(profile.id);
            }
        }
        if self.allowed.len() != saved.grants.len() {
            self.save(host);
        }
    }

    /// Shows the audit log of earlier sessions in Activity, also when MCP is
    /// off. The errors were in an earlier session, so they are not unseen.
    fn restore_audit(&mut self, local: &Path, host: &mut dyn Host) {
        let (audit, records, result) = audit::Log::open(local, SystemTime::now());
        self.audit = audit;
        if let Err(error) = result {
            report(host, format!("Could not update the MCP history: {error}"));
        }
        for record in records {
            if host.profiles().iter().any(|p| p.id == record.connection) {
                let entry = record.entry().restored(record.timestamp());
                host.record(record.connection, entry);
            }
        }
    }

    /// Deletes the audit log of the connection.
    pub fn forget_history(&mut self, connection: Uuid, host: &mut dyn Host) {
        if let Err(error) = self.audit.forget(connection) {
            report(
                host,
                format!("Could not delete the MCP history of a connection: {error}"),
            );
        }
    }

    /// Adds `record` to the audit log and to Activity.
    fn record(&mut self, record: &Record, host: &mut dyn Host) {
        if let Err(error) = self.audit.append(record) {
            report(host, format!("Could not save the MCP history: {error}"));
        }
        host.record(record.connection, record.entry());
    }

    fn save(&mut self, host: &mut dyn Host) {
        let Some(path) = &self.access_path else {
            return;
        };
        let write = || -> anyhow::Result<()> {
            let mut saved = SavedAccess {
                enabled: self.enabled(),
                grants: Default::default(),
            };
            for profile in host.profiles() {
                if self.allowed.contains(&profile.id) {
                    saved.grants.insert(profile.id, profile_digest(profile)?);
                }
            }
            std::fs::create_dir_all(path.parent().unwrap())?;
            storage::write_atomically(path, &serde_json::to_vec(&saved)?)
        };
        if let Err(error) = write() {
            // Do not leave old grants in place if a replacement fails.
            let _ = std::fs::remove_file(path);
            report(
                host,
                format!("Could not save MCP access. Check access on restart: {error}"),
            );
        }
    }

    pub fn set_enabled(&mut self, enabled: bool, host: &mut dyn Host) {
        if enabled {
            self.start(host);
            if !self.enabled() {
                return;
            }
        } else {
            self.server = None;
            for id in self.allowed.clone() {
                self.remove_access(id, host);
            }
        }
        self.save(host);
        host.changed();
    }

    fn start(&mut self, host: &mut dyn Host) {
        if self.server.is_none() {
            let Some(path) = self.endpoint.clone() else {
                return;
            };
            match Server::start(path, host.wake()) {
                Ok(server) => {
                    self.server = Some(server);
                    self.failed = false;
                }
                Err(error) => {
                    self.failed = true;
                    report(host, format!("Could not start MCP: {error}"));
                }
            }
        }
        host.changed();
    }

    /// Gives clients access to an existing connection while MCP is on.
    pub fn allow(&mut self, id: Uuid, host: &mut dyn Host) {
        if self.enabled() && host.profiles().iter().any(|p| p.id == id) {
            self.allowed.insert(id);
            self.save(host);
            host.changed();
        }
    }

    /// Removes access to the connection. Its queries stop and its cached
    /// results go away.
    pub fn revoke(&mut self, id: Uuid, host: &mut dyn Host) {
        if self.allowed.contains(&id) {
            self.remove_access(id, host);
            self.save(host);
        }
    }

    fn remove_access(&mut self, id: Uuid, host: &mut dyn Host) {
        const CANCELLED: &str = "Query cancelled: access revoked.";
        if !self.allowed.remove(&id) {
            return;
        }
        self.results.retain(|r| r.connection != id);
        for lookup in self.lookups.extract_if(.., |l| l.connection == id) {
            lookup.client.send(protocol::reply(
                lookup.request,
                Err("Access revoked.".into()),
            ));
        }
        for query in self
            .running
            .extract_if(.., |q| q.job.connection == id)
            .collect::<Vec<_>>()
        {
            let record = query.job.record(Severity::Info, CANCELLED);
            self.record(&record, host);
            query.job.client.send(protocol::reply(
                query.job.request,
                Err("Access revoked.".into()),
            ));
            self.retire(query.worker);
        }
        for wait in self
            .waiting
            .extract_if(.., |w| w.job.connection == id)
            .collect::<Vec<_>>()
        {
            let record = wait.job.record(Severity::Info, CANCELLED);
            self.record(&record, host);
            wait.job.client.send(protocol::reply(
                wait.job.request,
                Err("Access revoked.".into()),
            ));
        }
        host.changed();
    }

    /// Whether an active MCP query worker is currently using `sign_in`.
    pub fn sign_in_busy(&self, sign_in: Uuid, profiles: &[Profile]) -> bool {
        self.running.iter().any(|query| {
            profiles.iter().any(|profile| {
                profile.id == query.job.connection
                    && profile.authentication.sign_in() == Some(sign_in)
            })
        })
    }

    /// Starts or fails MCP queries waiting on the OIDC browser sign-in `id`.
    pub fn finish_sign_in(
        &mut self,
        id: Uuid,
        ended: &Result<(), Option<String>>,
        host: &mut dyn Host,
    ) {
        let waiting: Vec<_> = self.waiting.extract_if(.., |w| w.sign_in == id).collect();
        for wait in waiting {
            let job = wait.job;
            let result: Result<Profile, Error> = match ended {
                _ if !job.client.connected() => Err("Client disconnected.".into()),
                _ if job.deadline() <= Instant::now() => {
                    Err(query::Stage::SigningIn.timed_out().into())
                }
                _ if !self.allowed.contains(&job.connection) => Err("Access revoked.".into()),
                Err(Some(_)) => Err("Sign-in failed. Check the Sign-ins sidebar in Qrow.".into()),
                Err(None) => Err("Sign-in cancelled.".into()),
                Ok(()) => host
                    .profiles()
                    .iter()
                    .find(|p| p.id == job.connection && p.authentication.sign_in() == Some(id))
                    .ok_or_else(|| "Connection not available.".into())
                    .and_then(|p| query::prepare(p.clone(), &job.sql)),
            };
            match result {
                Ok(profile) => self.start_worker(job, profile, false, host),
                Err(message) => {
                    let severity = if matches!(ended, Err(None)) || !job.client.connected() {
                        Severity::Info
                    } else {
                        Severity::Error
                    };
                    self.record(&job.record(severity, &message), host);
                    job.client.send(protocol::reply(job.request, Err(message)));
                }
            }
        }
    }

    fn start_worker(
        &mut self,
        job: Submission,
        profile: Profile,
        can_retry_sign_in: bool,
        host: &dyn Host,
    ) {
        let worker = host.worker();
        worker.run(profile, job.sql.clone());
        self.running.push(Running {
            worker,
            preview: Preview::new(job.connection, job.client.id),
            job,
            can_retry_sign_in,
        });
    }

    /// Handles the requests, query events, and time limits since the last
    /// call. Returns the delay until the next time limit, or `None` when idle.
    pub fn tick(&mut self, host: &mut dyn Host) -> Option<Duration> {
        self.stopping.retain(|worker| !worker.is_finished());
        if self.forget_disconnected() {
            host.changed();
        }
        let server = self.server.as_ref()?;
        let requests: Vec<_> = server.inbox.try_iter().take(32).collect();
        if requests.len() == 32 {
            host.wake()();
        }
        self.results.retain(|p| p.expires > Instant::now());
        for (client, request) in requests {
            // Remember a client that left before the window read its notice.
            if request["method"] == "notifications/initialized" {
                if let Some(info) = client.info() {
                    self.known.record(info, SystemTime::now());
                    if client.connected() {
                        self.live.push(client);
                    }
                    host.changed();
                }
                continue;
            }
            if !client.connected() {
                continue;
            }
            if request["method"] == "notifications/cancelled" {
                let target = &request["params"]["requestId"];
                if let Some(index) = self
                    .running
                    .iter()
                    .position(|q| q.job.client.id == client.id && &q.job.request == target)
                {
                    let query = self.running.swap_remove(index);
                    self.retire(query.worker);
                    let record = query.job.record(Severity::Info, "Query cancelled.");
                    self.record(&record, host);
                    host.changed();
                } else if let Some(index) = self
                    .waiting
                    .iter()
                    .position(|w| w.job.client.id == client.id && &w.job.request == target)
                {
                    let wait = self.waiting.swap_remove(index);
                    let record = wait.job.record(Severity::Info, "Query cancelled.");
                    self.record(&record, host);
                    host.changed();
                } else {
                    self.lookups
                        .retain(|l| l.client.id != client.id || &l.request != target);
                }
                continue;
            }
            let id = request["id"].clone();
            if self.has_active_request(client.id, &id) {
                client.send(protocol::error(id, -32600, "Duplicate request ID"));
                continue;
            }
            let name = request["params"]["name"].as_str().unwrap_or_default();
            let args = request["params"]["arguments"].clone();
            match self.call(&client, &id, name, args, host) {
                Ok(None) => {}
                Ok(Some(value)) => client.send(protocol::reply(id, Ok(value))),
                Err(message) => client.send(protocol::reply(id, Err(message))),
            }
        }
        self.answer_lookups(host);
        let now = Instant::now();
        for wait in std::mem::take(&mut self.waiting) {
            if !wait.job.client.connected() {
                let record = wait.job.record(Severity::Info, "Client disconnected.");
                self.record(&record, host);
                host.changed();
                continue;
            }
            if wait.job.deadline() <= now {
                let message = query::Stage::SigningIn.timed_out();
                self.record(&wait.job.record(Severity::Error, message), host);
                wait.job
                    .client
                    .send(protocol::reply(wait.job.request, Err(message.into())));
                host.changed();
                continue;
            }
            self.waiting.push(wait);
        }
        for mut query in std::mem::take(&mut self.running) {
            let Some(outcome) = query.poll() else {
                self.running.push(query);
                continue;
            };
            let connection = query.job.connection;
            if matches!(&outcome, Err(error) if error == query::SIGN_IN_REQUIRED)
                && query.can_retry_sign_in
                && query.job.client.connected()
                && self.allowed.contains(&connection)
                && let Some(sign_in) = host
                    .profiles()
                    .iter()
                    .find(|p| p.id == connection)
                    .and_then(|p| p.authentication.sign_in())
                && host.sign_in_pending(sign_in)
            {
                self.retire(query.worker);
                self.waiting.push(WaitingSignIn {
                    job: query.job,
                    sign_in,
                });
                host.changed();
                continue;
            }
            let reply = outcome.and_then(|()| match &query.job.profile {
                Some(profile) => profile.reply(&query.preview),
                None => query.preview.page(0),
            });
            match &reply {
                Ok(_) => {
                    let message = format_completed(
                        query.preview.row_count(),
                        query.preview.truncated(),
                        query.job.started.elapsed(),
                    );
                    let record = query.job.exact_record(Severity::Info, &message);
                    self.record(&record, host);
                    // The client does not know the rows of a profile.
                    if query.job.profile.is_none() {
                        if self.results.len() >= MAX_RESULTS {
                            self.results.remove(0);
                        }
                        query.preview.expires = Instant::now() + query::RETENTION;
                        self.results.push(query.preview);
                    }
                }
                Err(message) => self.record(&query.job.record(Severity::Error, message), host),
            }
            self.retire(query.worker);
            query
                .job
                .client
                .send(protocol::reply(query.job.request, reply));
            host.changed();
        }
        self.running
            .iter()
            .map(|q| q.job.deadline())
            .chain(self.waiting.iter().map(|w| w.job.deadline()))
            .chain(self.results.iter().map(|p| p.expires))
            .chain((!self.lookups.is_empty()).then(|| Instant::now() + LOOKUP_POLL))
            .min()
            .map(|t| t.saturating_duration_since(Instant::now()))
    }

    /// Answers the metadata calls that are ready or whose time ended.
    fn answer_lookups(&mut self, host: &mut dyn Host) {
        for mut lookup in std::mem::take(&mut self.lookups) {
            if !lookup.client.connected() {
                continue;
            }
            match lookup.poll(host) {
                Some(reply) => match self.finish_lookup(&lookup, reply, host) {
                    Ok(None) => {}
                    Ok(Some(value)) => lookup.answer(Ok(value)),
                    Err(message) => lookup.answer(Err(message)),
                },
                None => self.lookups.push(lookup),
            }
        }
    }

    fn call(
        &mut self,
        client: &Client,
        request: &Value,
        name: &str,
        args: Value,
        host: &mut dyn Host,
    ) -> Result<Option<Value>, Error> {
        const INVALID: &str = "Invalid tool arguments.";
        if name == "connection_list" {
            let list: List = serde_json::from_value(args).map_err(|_| INVALID)?;
            let mut connections = Vec::new();
            let mut next = None;
            let mut remaining = MAX_TOOL_OUTPUT_BYTES - 1024;
            for p in host
                .profiles()
                .iter()
                .filter(|p| self.allowed.contains(&p.id))
                .skip(list.offset)
            {
                let entry = json!({"connection_id":p.id,"name":p.name,"dialect":p.database_type.connector_name(),
                    "notes":p.assistant_notes,"dbt":p.dbt.is_some(),"read_only":true});
                let bytes = entry.to_string().len() + 1;
                if bytes > remaining && !connections.is_empty() {
                    next = Some(list.offset + connections.len());
                    break;
                }
                remaining = remaining.saturating_sub(bytes);
                connections.push(entry);
            }
            return Ok(Some(json!({"connections":connections,"next_offset":next})));
        }
        let id: Uuid =
            serde_json::from_value(args["connection_id"].clone()).map_err(|_| INVALID)?;
        let profile = host
            .profiles()
            .iter()
            .find(|p| p.id == id && self.allowed.contains(&id))
            .ok_or("Connection not available.")?;
        match name {
            "query_run" => {
                let query: Query = serde_json::from_value(args).map_err(|_| INVALID)?;
                let timeout = query::timeout(query.timeout_seconds)?;
                self.submit(
                    client,
                    request,
                    profile.clone(),
                    query.sql,
                    timeout,
                    None,
                    host,
                )?;
                Ok(None)
            }
            "catalog_profile_relation" => {
                let profile: profile::Request =
                    serde_json::from_value(args).map_err(|_| INVALID)?;
                profile.check()?;
                let arguments = profile.describe();
                if arguments.to_string().len() > MAX_LOOKUP_ARGUMENTS {
                    return Err(INVALID.into());
                }
                self.look_up(
                    Lookup {
                        client: client.clone(),
                        request: request.clone(),
                        connection: id,
                        tool: "catalog-describe-relation",
                        arguments,
                        deadline: Instant::now() + LOOKUP_TIMEOUT,
                        refresh: None,
                        background: None,
                        profile: Some(profile),
                    },
                    host,
                )
            }
            "tab_open" => {
                let tab: OpenTab = serde_json::from_value(args).map_err(|_| INVALID)?;
                query::check_text(&tab.sql)?;
                if tab.sql.trim().is_empty() {
                    return Err("The SQL is empty.".into());
                }
                let record = Record {
                    sql: recorded_sql(&tab.sql, query::MAX_SQL),
                    ..Record::new(id, client, Severity::Info, "Opened a query tab")
                };
                host.open_tab(NewTab {
                    connection: tab.connection_id,
                    sql: tab.sql,
                    title: tab.title,
                    client: client.info().map(|info| info.label().to_owned()),
                })?;
                self.record(&record, host);
                Ok(Some(json!({"opened": true})))
            }
            "query_read_results" => {
                let page: Page = serde_json::from_value(args).map_err(|_| INVALID)?;
                self.results
                    .iter()
                    .find(|p| {
                        p.id == page.result_id
                            && p.client == client.id
                            && p.connection == page.connection_id
                    })
                    .ok_or("Result not available.")?
                    .page(page.offset)
                    .map(Some)
            }
            _ => {
                let source = protocol::metadata_tool(name).ok_or(INVALID)?;
                // Bound work on the host thread even if the client ignores
                // the array limits in the advertised schemas.
                if args.get("version").is_some()
                    || args["patterns"].as_array().is_some_and(|v| v.len() > 20)
                    || args["columns"].as_array().is_some_and(|v| v.len() > 50)
                    || args.to_string().len() > MAX_LOOKUP_ARGUMENTS
                {
                    return Err(INVALID.into());
                }
                self.look_up(
                    Lookup {
                        client: client.clone(),
                        request: request.clone(),
                        connection: id,
                        tool: source,
                        arguments: args,
                        deadline: Instant::now() + LOOKUP_TIMEOUT,
                        refresh: None,
                        background: None,
                        profile: None,
                    },
                    host,
                )
            }
        }
    }

    /// Answers the call now, or keeps it until the metadata is ready.
    fn look_up(&mut self, mut lookup: Lookup, host: &mut dyn Host) -> Result<Option<Value>, Error> {
        if let Some(reply) = lookup.poll(host) {
            return self.finish_lookup(&lookup, reply, host);
        }
        if self.lookups.len() >= MAX_LOOKUPS {
            return Err("Too many metadata calls wait. Try again later.".into());
        }
        self.lookups.push(lookup);
        Ok(None)
    }

    /// The reply to the client, or `None` when a query of the call started.
    fn finish_lookup(
        &mut self,
        lookup: &Lookup,
        reply: Reply,
        host: &mut dyn Host,
    ) -> Result<Option<Value>, Error> {
        let value = clean_metadata(reply)?;
        let Some(request) = &lookup.profile else {
            return Ok(Some(value));
        };
        let profile = host
            .profiles()
            .iter()
            .find(|p| p.id == lookup.connection && self.allowed.contains(&p.id))
            .cloned()
            .ok_or("Connection not available.")?;
        let (sql, job) = request.plan(&value, profile.database_type)?;
        let timeout = request.timeout()?;
        self.submit(
            &lookup.client,
            &lookup.request,
            profile,
            sql,
            timeout,
            Some(job),
            host,
        )?;
        Ok(None)
    }

    /// Starts the SQL of a client in its own read-only session. `job` tells
    /// what the rows mean when the client did not write the SQL.
    #[allow(clippy::too_many_arguments)]
    fn submit(
        &mut self,
        client: &Client,
        request: &Value,
        profile: Profile,
        sql: String,
        timeout: Duration,
        job: Option<profile::Job>,
        host: &mut dyn Host,
    ) -> Result<(), Error> {
        let connection = profile.id;
        let profile = query::prepare(profile, &sql).inspect_err(|_| {
            let message = "Blocked a query by the read-only rule";
            let record = Record {
                sql: recorded_sql(&sql, MAX_BLOCKED_SQL),
                blocked: true,
                ..Record::new(connection, client, Severity::Info, message)
            };
            self.record(&record, host);
        })?;
        if self.active_count() >= MAX_RUNNING {
            return Err("Too many active queries. Try again later.".into());
        }
        let job = Submission {
            id: Uuid::new_v4(),
            client: client.clone(),
            request: request.clone(),
            connection,
            sql,
            started: Instant::now(),
            timeout,
            profile: job,
        };
        let record = Record {
            sql: recorded_sql(&job.sql, query::MAX_SQL),
            ..job.exact_record(Severity::Info, "Submitted query")
        };
        self.record(&record, host);
        if let Authentication::Oidc { sign_in } = profile.authentication
            && host.sign_in_pending(sign_in)
        {
            self.waiting.push(WaitingSignIn { job, sign_in });
        } else {
            self.start_worker(job, profile, true, host);
        }
        host.changed();
        Ok(())
    }
}

/// The part of `sql` that the audit log and Activity keep.
fn recorded_sql(sql: &str, max_bytes: usize) -> Option<String> {
    (sql.len() <= query::MAX_SQL && !sql.contains('\0') && !sql.trim().is_empty())
        .then(|| truncate_utf8(sql, max_bytes).to_owned())
}

/// Shows a problem of MCP itself, which belongs to no connection.
fn report(host: &mut dyn Host, error: String) {
    let entry = ActivityEntry::new(Severity::Error, error).with_source("MCP");
    host.record(APPLICATION, entry);
}

fn clean_metadata(reply: Reply) -> Reply {
    reply
        .map(|mut value| {
            redact_errors(&mut value);
            value
        })
        .map_err(|error| protocol::public_tool_names(&error).into())
}

/// Catalog errors can include authentication details from the last refresh.
/// Errors of a dbt manifest can include local paths and file contents.
fn redact_errors(value: &mut Value) {
    fn redact(value: &mut Value) {
        if let Some(object) = value.as_object_mut() {
            object.remove("error");
        }
    }
    redact(value);
    if let Some(manifest) = value.get_mut("manifest") {
        redact(manifest);
    }
    if let Some(schemas) = value.get_mut("schemas").and_then(Value::as_array_mut) {
        schemas.iter_mut().for_each(redact);
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn format_duration(duration: Duration) -> String {
    format!("{:.2} s", duration.as_secs_f64())
}

fn format_completed(rows: usize, truncated: bool, duration: Duration) -> String {
    let count = crate::logs::group_digits(rows);
    let rows = match (rows, truncated) {
        (_, true) => format!("{count}+ rows"),
        (1, false) => "1 row".to_owned(),
        (_, false) => format!("{count} rows"),
    };
    format!("Query completed: {rows} ({})", format_duration(duration))
}

fn with_duration(message: &str, duration: Duration) -> String {
    let duration = format_duration(duration);
    match message.strip_suffix('.') {
        Some(body) if !body.contains(". ") => format!("{body} ({duration})"),
        _ => format!("{message} ({duration})"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActivityEntry, Arc, Authentication, Client, Duration, Error, Host, Instant, Metadata,
        NewTab, PathBuf, Preview, Profile, Reply, Running, Service, StartedRefresh, Uuid, Value,
        Wake, Worker, format_completed, json, truncate_utf8, with_duration,
    };
    use crate::connector::DatabaseConnector;
    #[cfg(unix)]
    use std::os::unix::net::UnixStream;
    use std::{
        io::{BufRead, BufReader, Write},
        sync::mpsc,
    };
    #[cfg(windows)]
    use uds_windows::UnixStream;

    /// A host without a user interface.
    struct TestHost {
        profiles: Vec<Profile>,
        wake: Wake,
        pending: Option<Uuid>,
        metadata: Value,
        metadata_ready: bool,
        background: Option<mpsc::Receiver<Reply>>,
        refreshes: usize,
        activity: Vec<(Uuid, ActivityEntry)>,
        tabs: Vec<NewTab>,
    }

    impl Host for TestHost {
        fn profiles(&self) -> &[Profile] {
            &self.profiles
        }
        fn wake(&self) -> Wake {
            self.wake.clone()
        }
        fn worker(&self) -> Worker {
            panic!("the test must not open a session")
        }
        fn sign_in_pending(&self, sign_in: Uuid) -> bool {
            self.pending == Some(sign_in)
        }
        fn metadata(&mut self, _: &str, _: &Value, started: Option<&StartedRefresh>) -> Metadata {
            if let Some(receiver) = self.background.take() {
                return Metadata::Background(receiver);
            }
            if self.metadata_ready {
                return Metadata::Done(Ok(self.metadata.clone()));
            }
            Metadata::Wait(started.is_none().then(|| {
                self.refreshes += 1;
                StartedRefresh {
                    idle_reports: 0,
                    scope: crate::catalog::Scope::Connection,
                }
            }))
        }
        fn record(&mut self, connection: Uuid, entry: ActivityEntry) {
            self.activity.push((connection, entry));
        }
        fn open_tab(&mut self, tab: NewTab) -> Result<(), Error> {
            self.tabs.push(tab);
            Ok(())
        }
        fn changed(&mut self) {}
    }

    /// The service with one client on its socket.
    struct Harness {
        service: Service,
        host: TestHost,
        woken: mpsc::Receiver<()>,
        client: Option<BufReader<UnixStream>>,
        dir: tempfile::TempDir,
    }

    impl Harness {
        fn new(profiles: Vec<Profile>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let (wake, woken) = mpsc::channel();
            let mut host = TestHost {
                profiles,
                wake: Arc::new(move || {
                    let _ = wake.send(());
                }),
                pending: None,
                metadata: Value::Null,
                metadata_ready: true,
                background: None,
                refreshes: 0,
                activity: Vec::new(),
                tabs: Vec::new(),
            };
            let mut service = Service::new(Some(dir.path()));
            service.restore(Some(dir.path()), &mut host);
            Self {
                service,
                host,
                woken,
                client: None,
                dir,
            }
        }

        fn connect(&mut self) {
            let endpoint = std::fs::read(self.dir.path().join(super::ENDPOINT)).unwrap();
            let socket: PathBuf = serde_json::from_slice(&endpoint).unwrap();
            let socket = UnixStream::connect(socket).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            self.client = Some(BufReader::new(socket));
            self.send(
                &json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
                "protocolVersion":"2025-06-18","clientInfo":{"name":"test"}}}),
            );
            assert_eq!(self.receive()["id"], 0);
            self.send(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        }

        fn send(&mut self, message: &Value) {
            let client = self.client.as_mut().unwrap();
            writeln!(client.get_mut(), "{message}").unwrap();
        }

        fn receive(&mut self) -> Value {
            let mut line = String::new();
            self.client.as_mut().unwrap().read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        }

        /// Ticks after each wake until `done`.
        fn tick_until(&mut self, done: impl Fn(&Self) -> bool) {
            while !done(self) {
                self.woken.recv_timeout(Duration::from_secs(5)).unwrap();
                self.service.tick(&mut self.host);
            }
        }

        fn request(&mut self, name: &str, arguments: Value) {
            self.send(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":name,"arguments":arguments}}));
        }

        /// Calls a tool that answers in the tick that reads the request.
        fn call(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
            self.request(name, arguments);
            // The reply wakes nobody, so read it with ticks in between.
            let client = self.client.as_ref().unwrap().get_ref();
            client
                .set_read_timeout(Some(Duration::from_millis(20)))
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut line = String::new();
            while !line.ends_with('\n') {
                assert!(Instant::now() < deadline, "no reply to {name}");
                self.service.tick(&mut self.host);
                let _ = self.client.as_mut().unwrap().read_line(&mut line);
            }
            self.client
                .as_ref()
                .unwrap()
                .get_ref()
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            tool_result(&serde_json::from_str(&line).unwrap())
        }
    }

    fn tool_result(reply: &Value) -> Result<Value, String> {
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        if reply["result"]["isError"] == true {
            Err(text.into())
        } else {
            Ok(serde_json::from_str(text).unwrap())
        }
    }

    fn profile(name: &str) -> Profile {
        Profile {
            id: Uuid::new_v4(),
            name: name.into(),
            ..Profile::default()
        }
    }

    #[test]
    fn a_profile_needs_known_columns_and_a_read_only_filter() {
        let shared = profile("shared");
        let id = shared.id;
        let mut mcp = Harness::new(vec![shared]);
        mcp.service.set_enabled(true, &mut mcp.host);
        mcp.service.allow(id, &mut mcp.host);
        mcp.connect();
        mcp.host.metadata = json!({"schema":"s","relation":"t","kind":"table","column_count":1,
            "columns":[{"name":"id","data_type":"int"}]});
        let mut error = |extra: Value| {
            let mut arguments = json!({"connection_id":id,"schema":"s","relation":"t"});
            arguments
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            mcp.call("catalog_profile_relation", arguments).unwrap_err()
        };
        for (extra, expected) in [
            (json!({"full_scan":true}), "Name 1 to 20 columns"),
            (
                json!({"full_scan":true,"columns":vec!["id"; 21]}),
                "Name 1 to 20 columns",
            ),
            (json!({"columns":[]}), "Name 1 to 50 columns"),
            (json!({"columns":["nope"]}), "no column nope"),
            (json!({"timeout_seconds":601}), "from 1 to 600"),
            (json!({"filter":"x".repeat(4097)}), "longer than 4 KiB"),
            (
                json!({"filter":"true); DELETE FROM t WHERE (true"}),
                "one statement",
            ),
            (json!({"limit":5}), "Invalid tool arguments"),
        ] {
            let error = error(extra);
            assert!(error.contains(expected), "{error}");
        }
        assert!(!mcp.service.busy());
        // Only the SQL with the bad filter reached the read-only check.
        assert_eq!(mcp.host.activity.len(), 1);
    }

    #[test]
    fn a_client_opens_a_tab_only_on_an_allowed_connection() {
        let (shared, private) = (profile("shared"), profile("private"));
        let (id, other) = (shared.id, private.id);
        let mut mcp = Harness::new(vec![shared, private]);
        mcp.service.set_enabled(true, &mut mcp.host);
        mcp.service.allow(id, &mut mcp.host);
        mcp.connect();
        // Qrow does not run the SQL, so the read-only rule does not apply.
        let sql = "UPDATE t SET a = 1";
        for arguments in [
            json!({"connection_id":other,"sql":sql}),
            json!({"connection_id":id,"sql":" \n"}),
            json!({"connection_id":id,"sql":"SELECT '\0'"}),
            json!({"connection_id":id,"sql":"x".repeat(super::query::MAX_SQL + 1)}),
            json!({"connection_id":id,"sql":sql,"run":true}),
        ] {
            mcp.call("tab_open", arguments).unwrap_err();
        }
        assert!(mcp.host.tabs.is_empty() && mcp.host.activity.is_empty());
        let reply = mcp.call(
            "tab_open",
            json!({"connection_id":id,"sql":sql,"title":"Fix"}),
        );
        assert_eq!(reply, Ok(json!({"opened":true})));
        let tab = &mcp.host.tabs[0];
        assert_eq!((tab.connection, tab.sql.as_str()), (id, sql));
        assert_eq!(tab.title.as_deref(), Some("Fix"));
        assert_eq!(tab.client.as_deref(), Some("test"));
        assert_eq!(mcp.host.activity.len(), 1);
        assert!(!mcp.service.busy());
    }

    #[test]
    fn serves_only_allowed_connections_without_a_window() {
        let (shared, private) = (profile("shared"), profile("private"));
        let (id, other) = (shared.id, private.id);
        let mut mcp = Harness::new(vec![shared, private]);
        // A grant needs MCP to be on and an existing connection.
        mcp.service.allow(id, &mut mcp.host);
        assert!(!mcp.service.allows(id));
        mcp.service.set_enabled(true, &mut mcp.host);
        mcp.service.allow(id, &mut mcp.host);
        mcp.service.allow(Uuid::new_v4(), &mut mcp.host);
        assert_eq!(mcp.service.allowed.len(), 1);
        mcp.connect();

        let list = mcp.call("connection_list", json!({})).unwrap();
        assert_eq!(list["connections"].as_array().unwrap().len(), 1);
        assert_eq!(list["connections"][0]["name"], "shared");
        assert_eq!(mcp.service.client_rows()[0].sessions, 1);

        mcp.host.metadata = json!({"error":"private","schemas":[{"name":"sales","error":"private"}],
            "manifest":{"error":"private","models":1}});
        let schemas = json!({"connection_id":id});
        assert_eq!(
            mcp.call("catalog_list_schemas", schemas.clone()).unwrap(),
            json!({"schemas":[{"name":"sales"}],"manifest":{"models":1}})
        );
        let unavailable = Err("Connection not available.".to_owned());
        assert_eq!(
            mcp.call("catalog_list_schemas", json!({"connection_id":other})),
            unavailable
        );
        assert!(
            mcp.call(
                "query_run",
                json!({"connection_id":id,"sql":"DELETE FROM t"})
            )
            .is_err()
        );
        let (connection, entry) = mcp.host.activity.last().unwrap();
        assert_eq!(*connection, id);
        assert_eq!(entry.sql(), Some("DELETE FROM t"));
        assert!(!entry.can_open_sql_in_tab());

        mcp.service.revoke(id, &mut mcp.host);
        assert_eq!(mcp.call("catalog_list_schemas", schemas), unavailable);
        mcp.service.set_enabled(false, &mut mcp.host);
        assert!(!mcp.dir.path().join(super::ENDPOINT).exists());
    }

    #[test]
    fn a_metadata_call_waits_for_one_refresh_and_ends_with_the_access() {
        let connection = profile("warehouse");
        let id = connection.id;
        let mut mcp = Harness::new(vec![connection]);
        mcp.service.set_enabled(true, &mut mcp.host);
        mcp.service.allow(id, &mut mcp.host);
        mcp.connect();
        let arguments = json!({"connection_id":id});
        mcp.host.metadata_ready = false;
        mcp.host.metadata = json!({"schemas":[]});
        mcp.request("catalog_list_schemas", arguments.clone());
        mcp.tick_until(|mcp| !mcp.service.lookups.is_empty());
        for _ in 0..3 {
            let delay = mcp.service.tick(&mut mcp.host).unwrap();
            assert!(delay <= super::LOOKUP_POLL);
        }
        assert_eq!(mcp.host.refreshes, 1);
        assert!(!mcp.service.busy(), "a lookup must not hold a quit");
        mcp.host.metadata_ready = true;
        mcp.service.tick(&mut mcp.host);
        assert_eq!(tool_result(&mcp.receive()), Ok(json!({"schemas":[]})));

        // A background reply, with the public name of a tool in its error.
        let (reply, receiver) = mpsc::channel();
        mcp.host.background = Some(receiver);
        mcp.request("dbt_read_sql", arguments.clone());
        mcp.tick_until(|mcp| !mcp.service.lookups.is_empty());
        reply
            .send(Err("Find it with dbt-search-models.".into()))
            .unwrap();
        mcp.service.tick(&mut mcp.host);
        assert_eq!(
            tool_result(&mcp.receive()),
            Err("Find it with dbt_search_models.".into())
        );

        mcp.host.metadata_ready = false;
        mcp.request("catalog_list_relations", arguments.clone());
        mcp.tick_until(|mcp| !mcp.service.lookups.is_empty());
        mcp.service.lookups[0].deadline = Instant::now();
        mcp.service.tick(&mut mcp.host);
        let error = tool_result(&mcp.receive()).unwrap_err();
        assert!(error.contains("still reading"), "{error}");

        mcp.request("catalog_list_relations", arguments);
        mcp.tick_until(|mcp| !mcp.service.lookups.is_empty());
        mcp.service.revoke(id, &mut mcp.host);
        assert_eq!(tool_result(&mcp.receive()), Err("Access revoked.".into()));
        assert!(mcp.service.lookups.is_empty());
    }

    #[test]
    fn a_query_waits_for_the_sign_in_of_the_host() {
        let sign_in = Uuid::new_v4();
        let mut connection = profile("warehouse");
        connection.authentication = Authentication::Oidc { sign_in };
        let id = connection.id;
        let mut mcp = Harness::new(vec![connection]);
        mcp.host.pending = Some(sign_in);
        mcp.service.set_enabled(true, &mut mcp.host);
        mcp.service.allow(id, &mut mcp.host);
        mcp.connect();
        mcp.request("query_run", json!({"connection_id":id,"sql":"SELECT 1"}));
        mcp.tick_until(|mcp| mcp.service.busy_for(id));
        assert_eq!(
            mcp.service.waiting_sign_ins().collect::<Vec<_>>(),
            [sign_in]
        );
        // No worker uses the sign-in yet, so it can start.
        assert!(!mcp.service.sign_in_busy(sign_in, &mcp.host.profiles));
        mcp.service
            .finish_sign_in(sign_in, &Err(None), &mut mcp.host);
        assert_eq!(
            tool_result(&mcp.receive()),
            Err("Sign-in cancelled.".into())
        );
        assert!(!mcp.service.busy());
    }

    #[test]
    fn restores_grants_only_for_unchanged_connections() {
        let (kept, changed) = (profile("kept"), profile("changed"));
        let (kept_id, changed_id) = (kept.id, changed.id);
        let mut mcp = Harness::new(vec![kept, changed]);
        mcp.service.set_enabled(true, &mut mcp.host);
        for id in [kept_id, changed_id] {
            mcp.service.allow(id, &mut mcp.host);
        }
        mcp.service.shutdown();
        mcp.host.profiles[1].host = "other.example".into();
        let mut restored = Service::new(Some(mcp.dir.path()));
        restored.restore(Some(mcp.dir.path()), &mut mcp.host);
        assert!(restored.enabled());
        assert!(restored.allows(kept_id));
        assert!(!restored.allows(changed_id));
    }

    #[test]
    fn the_audit_log_survives_a_restart_until_the_user_deletes_it() {
        let sign_in = Uuid::new_v4();
        let mut connection = profile("warehouse");
        connection.authentication = Authentication::Oidc { sign_in };
        let id = connection.id;
        let mut mcp = Harness::new(vec![connection]);
        mcp.host.pending = Some(sign_in);
        mcp.service.set_enabled(true, &mut mcp.host);
        mcp.service.allow(id, &mut mcp.host);
        mcp.connect();
        let sql = |sql: &str| json!({"connection_id":id,"sql":sql});
        mcp.call("query_run", sql("DELETE FROM t")).unwrap_err();
        mcp.request("query_run", sql("SELECT 1"));
        mcp.tick_until(|mcp| mcp.service.busy_for(id));
        mcp.service
            .finish_sign_in(sign_in, &Err(Some("private".into())), &mut mcp.host);
        mcp.receive();
        mcp.request("query_run", sql("SELECT 2"));
        mcp.tick_until(|mcp| mcp.service.busy_for(id));
        // Quitting records the end of the query that still waits.
        mcp.service.shutdown();

        let path = mcp.dir.path().join(super::audit::FILE);
        let saved: Vec<super::Record> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(saved.len(), 5);
        assert!(saved.iter().all(|r| r.session == saved[0].session));
        assert_eq!(saved[0].query, None);
        assert!(saved[1].query.is_some() && saved[1].query == saved[2].query);
        assert!(saved[3].query == saved[4].query && saved[3].query != saved[1].query);

        let live = std::mem::take(&mut mcp.host.activity);
        let mut restored = Service::new(Some(mcp.dir.path()));
        restored.restore(Some(mcp.dir.path()), &mut mcp.host);
        let entries: Vec<_> = mcp.host.activity.iter().map(|(_, entry)| entry).collect();
        assert_eq!(entries.len(), 5);
        for ((_, live), entry) in live.iter().zip(&entries) {
            assert_eq!((&live.text, live.sql()), (&entry.text, entry.sql()));
            assert_eq!(live.can_open_sql_in_tab(), entry.can_open_sql_in_tab());
            assert!(
                live.timestamp.duration_since(entry.timestamp).unwrap() < Duration::from_secs(1)
            );
        }
        assert!(live[2].1.counts() && entries[2].is_error() && !entries[2].counts());
        assert!(
            entries[4]
                .text
                .starts_with("MCP (test): Query cancelled: MCP stopped (")
        );
        assert!(!std::fs::read_to_string(&path).unwrap().contains("private"));

        restored.forget_history(id, &mut mcp.host);
        assert_eq!(std::fs::read(&path).unwrap(), b"");
    }

    fn running(worker: Worker) -> Running {
        let id = Uuid::new_v4();
        let started = Instant::now();
        Running {
            job: super::Submission {
                profile: None,
                id: Uuid::new_v4(),
                client: Client::new(id, mpsc::sync_channel(1).0),
                request: json!(1),
                connection: Uuid::new_v4(),
                sql: "SELECT 1".into(),
                started,
                timeout: Duration::from_secs(120),
            },
            worker,
            preview: Preview::new(Uuid::new_v4(), id),
            can_retry_sign_in: false,
        }
    }

    #[test]
    fn formats_mcp_completion_and_error_outcomes() {
        assert_eq!(
            format_completed(0, false, Duration::from_millis(50)),
            "Query completed: 0 rows (0.05 s)"
        );
        assert_eq!(
            format_completed(1, false, Duration::from_millis(210)),
            "Query completed: 1 row (0.21 s)"
        );
        assert_eq!(
            format_completed(1000, true, Duration::from_millis(1420)),
            "Query completed: 1,000+ rows (1.42 s)"
        );
        assert_eq!(
            with_duration("Query cancelled.", Duration::from_secs(120)),
            "Query cancelled (120.00 s)"
        );
        assert_eq!(
            with_duration(
                "Could not connect. Check the connection in Qrow.",
                Duration::from_millis(450),
            ),
            "Could not connect. Check the connection in Qrow. (0.45 s)"
        );
        assert_eq!(truncate_utf8("SELECT 1", 100), "SELECT 1");
        assert_eq!(truncate_utf8("SELECT '長い'", 11), "SELECT '長");
    }

    #[test]
    fn unexpected_exit_wakes_the_host_and_fails_the_request() {
        let (wake, notified) = mpsc::channel();
        let worker = Worker::with_connector(
            Arc::new(move || {
                let _ = wake.send(());
            }),
            Arc::new(DatabaseConnector::new(Default::default())),
            Arc::new(|_| panic!("synthetic credential worker failure")),
        );
        let mut query = running(worker);
        query.worker.run(Profile::default(), "SELECT 1".into());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            notified
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            if let Some(result) = query.poll() {
                assert_eq!(result, Err("Query worker stopped.".into()));
                break;
            }
        }
    }

    #[test]
    fn shutdown_waits_for_running_and_previously_cancelled_workers() {
        let mut service = Service::default();
        let (exited, done) = mpsc::channel();
        for _ in 0..2 {
            let exited = exited.clone();
            let worker = Worker::with_connector(
                Arc::new(move || {
                    let _ = exited.send(());
                }),
                Arc::new(DatabaseConnector::new(Default::default())),
                Arc::new(|_| unreachable!()),
            );
            service.running.push(running(worker));
        }
        let cancelled = service.running.pop().unwrap();
        service.retire(cancelled.worker);
        service.shutdown();
        assert!(!service.busy());
        assert_eq!(service.stopping.len(), 2);
        service.wait_for_shutdown(Instant::now() + Duration::from_secs(5));
        assert!(service.stopping.is_empty());
        for _ in 0..2 {
            done.recv_timeout(Duration::from_secs(1)).unwrap();
        }
    }
}
