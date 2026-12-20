//! The window is the sole authority for external queries and cached data.
mod clients;
mod protocol;
mod query;
mod transport;

use super::*;
use crate::activity::ActivityEntry;
use clients::{ClientInfo, KnownClients};
use query::Preview;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::PathBuf, time::SystemTime};
pub use transport::bridge;
use transport::{Client, Server};

type Reply = Result<Value, &'static str>;
const MAX_RUNNING: usize = 4;
const MAX_RESULTS: usize = 8;
/// Cap blocked-query SQL recorded in Activity so repeated rejected calls cannot
/// quickly evict a connection's Activity history.
const MAX_BLOCKED_SQL: usize = 4 * 1024;

#[derive(Default)]
pub(super) struct Access {
    pub endpoint: Option<PathBuf>,
    access_path: Option<PathBuf>,
    server: Option<Server>,
    pub allowed: HashSet<Uuid>,
    pub error: bool,
    running: Vec<Running>,
    waiting: Vec<WaitingSignIn>,
    stopping: Vec<Worker>,
    results: Vec<Preview>,
    /// The clients that reported a name and are still connected.
    live: Vec<Client>,
    known: KnownClients,
}

/// A client in Settings: connected now, or in the last 30 days.
pub(super) struct ClientRow {
    pub name: String,
    pub label: String,
    pub sessions: usize,
    pub working: bool,
    pub last_connected: String,
}

struct Submission {
    client: Client,
    request: Value,
    connection: Uuid,
    sql: String,
    started: Instant,
}

impl Submission {
    fn deadline(&self) -> Instant {
        self.started + query::TIMEOUT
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

impl Running {
    fn poll(&mut self) -> Option<Result<(), &'static str>> {
        if !self.job.client.connected() {
            return Some(Err("Client disconnected."));
        }
        if self.job.deadline() <= Instant::now() {
            return Some(Err("Query timed out."));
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
        self.worker
            .is_finished()
            .then_some(Err("Query worker stopped."))
    }
}

impl Access {
    // Keep cancellation asynchronous during normal use. A workspace change
    // must also wait for workers already closing after a cancel or revocation.
    fn retire(&mut self, worker: Worker) {
        worker.shutdown();
        self.stopping.push(worker);
    }

    pub(super) fn shutdown(&mut self) {
        self.server = None;
        let now = SystemTime::now();
        for client in std::mem::take(&mut self.live) {
            if let Some(info) = client.info() {
                self.known.record(info, now);
            }
        }
        self.allowed.clear();
        self.results.clear();
        self.waiting.clear();
        for query in std::mem::take(&mut self.running) {
            self.retire(query.worker);
        }
    }

    pub(super) fn wait_for_shutdown(&mut self, deadline: Instant) {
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

    pub(super) fn waiting_sign_ins(&self) -> impl Iterator<Item = Uuid> + '_ {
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
    }

    pub fn enabled(&self) -> bool {
        self.server.is_some()
    }

    /// The text that asks a local agent to add Qrow to its MCP servers.
    pub fn prompt(&self) -> Option<String> {
        let endpoint = self.endpoint.as_ref()?;
        let command = std::env::current_exe().ok()?;
        let mut args = vec![json!("mcp")];
        // A client does not inherit a custom data directory of this window.
        if std::env::var_os("QROW_DATA_DIR").is_some()
            || *endpoint != crate::storage::local_data_directory().join(ENDPOINT)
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
    pub fn new(local: Option<&std::path::Path>) -> Self {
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
        .unwrap_or_else(|| crate::storage::local_data_directory().join(ENDPOINT))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    connection_id: Uuid,
    sql: String,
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

#[derive(serde::Serialize, Deserialize)]
struct SavedAccess {
    enabled: bool,
    grants: std::collections::BTreeMap<Uuid, Vec<u8>>,
}

// A workspace can change on another computer while the local grants stay here.
fn profile_digest(profile: &Profile) -> anyhow::Result<Vec<u8>> {
    use ring::digest::{SHA256, digest};
    Ok(digest(&SHA256, &serde_json::to_vec(profile)?)
        .as_ref()
        .to_vec())
}

impl Qrow {
    pub(super) fn restore_mcp(&mut self, local: Option<&std::path::Path>, cx: &mut Context<Self>) {
        let Some(local) = local.filter(|_| self.mcp.endpoint.is_some()) else {
            return;
        };
        let path = local.join("mcp-access.json");
        self.mcp.access_path = Some(path.clone());
        let Ok(bytes) = std::fs::read(path) else {
            return;
        };
        let Ok(saved) = serde_json::from_slice::<SavedAccess>(&bytes) else {
            return;
        };
        if !saved.enabled {
            return;
        }
        self.start_mcp(cx);
        if !self.mcp.enabled() {
            return;
        }
        for profile in &self.profiles {
            if let Some(expected) = saved.grants.get(&profile.id)
                && profile_digest(profile).is_ok_and(|actual| actual == *expected)
            {
                self.mcp.allowed.insert(profile.id);
            }
        }
        if self.mcp.allowed.len() != saved.grants.len() {
            self.save_mcp(cx);
        }
    }

    pub(super) fn save_mcp(&mut self, cx: &mut Context<Self>) {
        let Some(path) = &self.mcp.access_path else {
            return;
        };
        let write = || -> anyhow::Result<()> {
            let mut saved = SavedAccess {
                enabled: self.mcp.enabled(),
                grants: Default::default(),
            };
            for profile in &self.profiles {
                if self.mcp.allowed.contains(&profile.id) {
                    saved.grants.insert(profile.id, profile_digest(profile)?);
                }
            }
            std::fs::create_dir_all(path.parent().unwrap())?;
            storage::write_atomically(path, &serde_json::to_vec(&saved)?)
        };
        if let Err(error) = write() {
            // Do not leave old grants in place if a replacement fails.
            let _ = std::fs::remove_file(path);
            self.record_activity(
                crate::activity::APPLICATION,
                ActivityEntry::new(
                    Severity::Error,
                    format!("Could not save MCP access. Check access on restart: {error}"),
                )
                .with_source("MCP"),
                cx,
            );
        }
    }

    pub(super) fn set_mcp(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if enabled {
            self.start_mcp(cx);
            if !self.mcp.enabled() {
                return;
            }
        } else {
            self.mcp.server = None;
            for id in self.mcp.allowed.clone() {
                self.remove_mcp_access(id, cx);
            }
        }
        self.save_mcp(cx);
        cx.notify();
    }

    fn start_mcp(&mut self, cx: &mut Context<Self>) {
        if self.mcp.server.is_none() {
            let Some(path) = self.mcp.endpoint.clone() else {
                return;
            };
            match Server::start(path, self.wake.clone()) {
                Ok(server) => {
                    self.mcp.server = Some(server);
                    self.mcp.error = false;
                }
                Err(error) => {
                    self.mcp.error = true;
                    self.record_activity(
                        crate::activity::APPLICATION,
                        ActivityEntry::new(
                            Severity::Error,
                            format!("Could not start MCP: {error}"),
                        )
                        .with_source("MCP"),
                        cx,
                    );
                }
            }
        }
        cx.notify();
    }

    pub(super) fn revoke_mcp(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.mcp.allowed.contains(&id) {
            self.remove_mcp_access(id, cx);
            self.save_mcp(cx);
        }
    }

    fn remove_mcp_access(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if !self.mcp.allowed.remove(&id) {
            return;
        }
        self.mcp.results.retain(|r| r.connection != id);
        for query in self
            .mcp
            .running
            .extract_if(.., |q| q.job.connection == id)
            .collect::<Vec<_>>()
        {
            query
                .job
                .client
                .send(protocol::reply(query.job.request, Err("Access revoked.")));
            self.mcp.retire(query.worker);
            self.mcp_activity(
                id,
                &query.job.client,
                Severity::Info,
                &format!(
                    "Query cancelled: access revoked ({})",
                    format_duration(query.job.started.elapsed())
                ),
                cx,
            );
        }
        for wait in self
            .mcp
            .waiting
            .extract_if(.., |w| w.job.connection == id)
            .collect::<Vec<_>>()
        {
            wait.job
                .client
                .send(protocol::reply(wait.job.request, Err("Access revoked.")));
            self.mcp_activity(
                id,
                &wait.job.client,
                Severity::Info,
                &format!(
                    "Query cancelled: access revoked ({})",
                    format_duration(wait.job.started.elapsed())
                ),
                cx,
            );
        }
        cx.notify();
    }

    /// Whether an active MCP query worker is currently using `sign_in`.
    pub(super) fn mcp_sign_in_busy(&self, sign_in: Uuid) -> bool {
        self.mcp.running.iter().any(|query| {
            self.profiles.iter().any(|profile| {
                profile.id == query.job.connection
                    && profile.authentication.sign_in() == Some(sign_in)
            })
        })
    }

    /// Starts or fails MCP queries waiting on the OIDC browser sign-in `id`.
    pub(super) fn finish_mcp_sign_in_waits(
        &mut self,
        id: Uuid,
        ended: &Result<(), Option<String>>,
        cx: &mut Context<Self>,
    ) {
        let waiting: Vec<_> = self
            .mcp
            .waiting
            .extract_if(.., |w| w.sign_in == id)
            .collect();
        for wait in waiting {
            let job = wait.job;
            let result = match ended {
                _ if !job.client.connected() => Err("Client disconnected."),
                _ if job.deadline() <= Instant::now() => Err("Sign-in timed out."),
                _ if !self.mcp.allowed.contains(&job.connection) => Err("Access revoked."),
                Err(Some(_)) => Err("Sign-in failed. Check the Sign-ins sidebar in Qrow."),
                Err(None) => Err("Sign-in cancelled."),
                Ok(()) => self
                    .profiles
                    .iter()
                    .find(|p| p.id == job.connection && p.authentication.sign_in() == Some(id))
                    .ok_or("Connection not available.")
                    .and_then(|p| query::prepare(p.clone(), &job.sql)),
            };
            match result {
                Ok(profile) => self.start_mcp_worker(job, profile, false),
                Err(message) => {
                    let severity = if matches!(ended, Err(None)) || !job.client.connected() {
                        Severity::Info
                    } else {
                        Severity::Error
                    };
                    self.mcp_activity(
                        job.connection,
                        &job.client,
                        severity,
                        &with_duration(message, job.started.elapsed()),
                        cx,
                    );
                    job.client.send(protocol::reply(job.request, Err(message)));
                }
            }
        }
    }

    fn start_mcp_worker(&mut self, job: Submission, profile: Profile, can_retry_sign_in: bool) {
        let wake = self.wake.clone();
        let worker = Worker::with_connector(
            Arc::new(move || {
                let _ = wake.try_send(());
            }),
            self.connector.clone(),
            self.credential_provider(),
        );
        worker.run(profile, job.sql.clone());
        self.mcp.running.push(Running {
            worker,
            preview: Preview::new(job.connection, job.client.id),
            job,
            can_retry_sign_in,
        });
    }

    fn mcp_activity(
        &self,
        id: Uuid,
        client: &Client,
        severity: Severity,
        message: &str,
        cx: &mut Context<Self>,
    ) {
        self.record_activity(id, activity_entry(client, severity, message), cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn mcp_activity_with_sql(
        &self,
        id: Uuid,
        client: &Client,
        severity: Severity,
        message: &str,
        sql: &str,
        blocked: bool,
        cx: &mut Context<Self>,
    ) {
        let mut entry = activity_entry(client, severity, message);
        if sql.len() <= query::MAX_SQL && !sql.contains('\0') {
            if blocked {
                let bounded = truncate_utf8(sql, MAX_BLOCKED_SQL);
                entry = entry.with_blocked_sql(bounded);
            } else {
                entry = entry.with_sql(sql);
            }
        }
        self.record_activity(id, entry, cx);
    }

    pub(super) fn tick_mcp(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        self.mcp.stopping.retain(|worker| !worker.is_finished());
        if self.mcp.forget_disconnected() {
            cx.notify();
        }
        let server = self.mcp.server.as_ref()?;
        let requests: Vec<_> = server.inbox.try_iter().take(32).collect();
        if requests.len() == 32 {
            let _ = self.wake.try_send(());
        }
        self.mcp.results.retain(|p| p.expires > Instant::now());
        for (client, request) in requests {
            // Remember a client that left before the window read its notice.
            if request["method"] == "notifications/initialized" {
                if let Some(info) = client.info() {
                    self.mcp.known.record(info, SystemTime::now());
                    if client.connected() {
                        self.mcp.live.push(client);
                    }
                    cx.notify();
                }
                continue;
            }
            if !client.connected() {
                continue;
            }
            if request["method"] == "notifications/cancelled" {
                let target = &request["params"]["requestId"];
                if let Some(index) = self
                    .mcp
                    .running
                    .iter()
                    .position(|q| q.job.client.id == client.id && &q.job.request == target)
                {
                    let query = self.mcp.running.swap_remove(index);
                    self.mcp.retire(query.worker);
                    self.mcp_activity(
                        query.job.connection,
                        &query.job.client,
                        Severity::Info,
                        &format!(
                            "Query cancelled ({})",
                            format_duration(query.job.started.elapsed())
                        ),
                        cx,
                    );
                    cx.notify();
                } else if let Some(index) = self
                    .mcp
                    .waiting
                    .iter()
                    .position(|w| w.job.client.id == client.id && &w.job.request == target)
                {
                    let wait = self.mcp.waiting.swap_remove(index);
                    self.mcp_activity(
                        wait.job.connection,
                        &wait.job.client,
                        Severity::Info,
                        &format!(
                            "Query cancelled ({})",
                            format_duration(wait.job.started.elapsed())
                        ),
                        cx,
                    );
                    cx.notify();
                }
                continue;
            }
            let id = request["id"].clone();
            if self.mcp.has_active_request(client.id, &id) {
                client.send(protocol::error(id, -32600, "Duplicate request ID"));
                continue;
            }
            let name = request["params"]["name"].as_str().unwrap_or_default();
            let args = request["params"]["arguments"].clone();
            match self.mcp_call(&client, &id, name, args, cx) {
                Ok(None) => {}
                Ok(Some(value)) => client.send(protocol::reply(id, Ok(value))),
                Err(message) => client.send(protocol::reply(id, Err(message))),
            }
        }
        let now = Instant::now();
        for wait in std::mem::take(&mut self.mcp.waiting) {
            if !wait.job.client.connected() {
                self.mcp_activity(
                    wait.job.connection,
                    &wait.job.client,
                    Severity::Info,
                    &format!(
                        "Client disconnected ({})",
                        format_duration(wait.job.started.elapsed())
                    ),
                    cx,
                );
                cx.notify();
                continue;
            }
            if wait.job.deadline() <= now {
                let message = "Sign-in timed out.";
                self.mcp_activity(
                    wait.job.connection,
                    &wait.job.client,
                    Severity::Error,
                    &with_duration(message, wait.job.started.elapsed()),
                    cx,
                );
                wait.job
                    .client
                    .send(protocol::reply(wait.job.request, Err(message)));
                cx.notify();
                continue;
            }
            self.mcp.waiting.push(wait);
        }
        for mut query in std::mem::take(&mut self.mcp.running) {
            let Some(outcome) = query.poll() else {
                self.mcp.running.push(query);
                continue;
            };
            let connection = query.job.connection;
            if outcome == Err(query::SIGN_IN_REQUIRED)
                && query.can_retry_sign_in
                && query.job.client.connected()
                && self.mcp.allowed.contains(&connection)
                && let Some(sign_in) = self
                    .profiles
                    .iter()
                    .find(|p| p.id == connection)
                    .and_then(|p| p.authentication.sign_in())
                && (self.sign_in_changing(sign_in) || self.sign_in_needs_browser(sign_in))
            {
                self.mcp.retire(query.worker);
                self.mcp.waiting.push(WaitingSignIn {
                    job: query.job,
                    sign_in,
                });
                cx.notify();
                continue;
            }
            let reply = outcome.and_then(|()| query.preview.page(0));
            match &reply {
                Ok(_) => {
                    self.mcp_activity(
                        connection,
                        &query.job.client,
                        Severity::Info,
                        &format_completed(
                            query.preview.row_count(),
                            query.preview.truncated(),
                            query.job.started.elapsed(),
                        ),
                        cx,
                    );
                    if self.mcp.results.len() >= MAX_RESULTS {
                        self.mcp.results.remove(0);
                    }
                    query.preview.expires = Instant::now() + query::RETENTION;
                    self.mcp.results.push(query.preview);
                }
                Err(message) => self.mcp_activity(
                    connection,
                    &query.job.client,
                    Severity::Error,
                    &with_duration(message, query.job.started.elapsed()),
                    cx,
                ),
            }
            self.mcp.retire(query.worker);
            query
                .job
                .client
                .send(protocol::reply(query.job.request, reply));
            cx.notify();
        }
        self.mcp
            .running
            .iter()
            .map(|q| q.job.deadline())
            .chain(self.mcp.waiting.iter().map(|w| w.job.deadline()))
            .chain(self.mcp.results.iter().map(|p| p.expires))
            .min()
            .map(|t| t.saturating_duration_since(Instant::now()))
    }

    fn mcp_call(
        &mut self,
        client: &Client,
        request: &Value,
        name: &str,
        args: Value,
        cx: &mut Context<Self>,
    ) -> Result<Option<Value>, &'static str> {
        const INVALID: &str = "Invalid tool arguments.";
        if name == "list_connections" {
            let list: List = serde_json::from_value(args).map_err(|_| INVALID)?;
            let mut connections = Vec::new();
            let mut next = None;
            let mut remaining = crate::assistant::broker::MAX_TOOL_OUTPUT_BYTES - 1024;
            for p in self
                .profiles
                .iter()
                .filter(|p| self.mcp.allowed.contains(&p.id))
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
        let profile = self
            .profiles
            .iter()
            .find(|p| p.id == id && self.mcp.allowed.contains(&id))
            .ok_or("Connection not available.")?;
        match name {
            "run_query" => {
                let query: Query = serde_json::from_value(args).map_err(|_| INVALID)?;
                let profile = query::prepare(profile.clone(), &query.sql).inspect_err(|_| {
                    self.mcp_activity_with_sql(
                        id,
                        client,
                        Severity::Info,
                        "Blocked a query by the read-only rule",
                        &query.sql,
                        true,
                        cx,
                    );
                })?;
                if self.mcp.active_count() >= MAX_RUNNING {
                    return Err("Too many active queries. Try again later.");
                }
                self.mcp_activity_with_sql(
                    id,
                    client,
                    Severity::Info,
                    "Submitted query",
                    &query.sql,
                    false,
                    cx,
                );
                let job = Submission {
                    client: client.clone(),
                    request: request.clone(),
                    connection: query.connection_id,
                    sql: query.sql,
                    started: Instant::now(),
                };
                if let Authentication::Oidc { sign_in } = profile.authentication
                    && (self.sign_in_changing(sign_in) || self.sign_in_needs_browser(sign_in))
                {
                    self.mcp.waiting.push(WaitingSignIn { job, sign_in });
                } else {
                    self.start_mcp_worker(job, profile, true);
                }
                cx.notify();
                Ok(None)
            }
            "read_results" => {
                let page: Page = serde_json::from_value(args).map_err(|_| INVALID)?;
                self.mcp
                    .results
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
                let &(_, source, _) = protocol::METADATA
                    .iter()
                    .find(|t| t.0 == name)
                    .ok_or(INVALID)?;
                // Bound work on the window thread even if the client ignores
                // the array limits in the advertised schemas.
                if args.get("version").is_some()
                    || args["patterns"].as_array().is_some_and(|v| v.len() > 20)
                    || args["columns"].as_array().is_some_and(|v| v.len() > 50)
                    || args.to_string().len() > 8192
                {
                    return Err(INVALID);
                }
                self.mcp_metadata(source, args).map(Some)
            }
        }
    }
}

/// The source of an MCP entry in Activity, with the client's name if it sent one.
fn activity_source(info: Option<&ClientInfo>) -> String {
    match info {
        Some(info) => format!("MCP ({})", info.label()),
        None => "MCP".to_owned(),
    }
}

fn activity_entry(client: &Client, severity: Severity, message: &str) -> ActivityEntry {
    let source = activity_source(client.info());
    ActivityEntry::new(severity, format!("{source}: {message}")).with_source(source)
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
        Access, Arc, Client, DatabaseConnector, Duration, Instant, Preview, Profile, Running, Uuid,
        Worker, format_completed, json, mpsc, truncate_utf8, with_duration,
    };

    fn running(worker: Worker) -> Running {
        let id = Uuid::new_v4();
        let started = Instant::now();
        Running {
            job: super::Submission {
                client: Client::new(id, mpsc::sync_channel(1).0),
                request: json!(1),
                connection: Uuid::new_v4(),
                sql: "SELECT 1".into(),
                started,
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
            with_duration("Query timed out.", Duration::from_secs(120)),
            "Query timed out (120.00 s)"
        );
        assert_eq!(
            with_duration(
                "Query failed. Check the connection and SQL in Qrow.",
                Duration::from_millis(450),
            ),
            "Query failed. Check the connection and SQL in Qrow. (0.45 s)"
        );
        assert_eq!(truncate_utf8("SELECT 1", 100), "SELECT 1");
        assert_eq!(truncate_utf8("SELECT '長い'", 11), "SELECT '長");
    }

    #[test]
    fn unexpected_exit_wakes_the_window_and_fails_the_request() {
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
                assert_eq!(result, Err("Query worker stopped."));
                break;
            }
        }
    }

    #[test]
    fn shutdown_waits_for_running_and_previously_cancelled_workers() {
        let mut access = Access::default();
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
            access.running.push(running(worker));
        }
        let cancelled = access.running.pop().unwrap();
        access.retire(cancelled.worker);
        access.shutdown();
        assert!(!access.busy());
        assert_eq!(access.stopping.len(), 2);
        access.wait_for_shutdown(Instant::now() + Duration::from_secs(5));
        assert!(access.stopping.is_empty());
        for _ in 0..2 {
            done.recv_timeout(Duration::from_secs(1)).unwrap();
        }
    }
}
