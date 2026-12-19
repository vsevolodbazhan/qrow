//! The window is the sole authority for external queries and cached data.
mod protocol;
mod query;
mod transport;

use super::*;
use crate::activity::ActivityEntry;
use query::Preview;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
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
    server: Option<Server>,
    pub allowed: HashSet<Uuid>,
    pub error: bool,
    running: Vec<Running>,
    stopping: Vec<Worker>,
    results: Vec<Preview>,
}

struct Running {
    client: Client,
    request: Value,
    worker: Worker,
    preview: Preview,
    started: Instant,
    deadline: Instant,
}

impl Running {
    fn poll(&mut self) -> Option<Result<(), &'static str>> {
        if !self.client.connected() {
            return Some(Err("Client disconnected."));
        }
        if self.deadline <= Instant::now() {
            return Some(Err("Query timed out."));
        }
        for event in self.worker.events.try_iter() {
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
        self.allowed.clear();
        self.results.clear();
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
        !self.running.is_empty()
    }

    pub fn busy_for(&self, connection: Uuid) -> bool {
        self.running
            .iter()
            .any(|q| q.preview.connection == connection)
    }

    pub fn enabled(&self) -> bool {
        self.server.is_some()
    }

    pub fn config(&self, toml: bool) -> Option<String> {
        let command = std::env::current_exe().ok()?;
        let command = command.to_str()?;
        let args = ["mcp", self.endpoint.as_ref()?.to_str()?];
        if toml {
            Some(format!(
                "[mcp_servers.qrow]\ncommand = {}\nargs = {}\n",
                json!(command),
                json!(args)
            ))
        } else {
            serde_json::to_string_pretty(
                &json!({"mcpServers":{"qrow":{"command":command,"args":args}}}),
            )
            .ok()
        }
    }

    pub fn new(local: Option<&std::path::Path>) -> Self {
        Self {
            endpoint: local.map(|dir| dir.join("mcp.json")),
            ..Self::default()
        }
    }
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

impl Qrow {
    pub(super) fn set_mcp(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if enabled && self.mcp.server.is_none() {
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
        } else if !enabled {
            self.mcp.server = None;
            for id in self.mcp.allowed.clone() {
                self.revoke_mcp(id, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn revoke_mcp(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if !self.mcp.allowed.remove(&id) {
            return;
        }
        self.mcp.results.retain(|r| r.connection != id);
        for query in self
            .mcp
            .running
            .extract_if(.., |q| q.preview.connection == id)
            .collect::<Vec<_>>()
        {
            query
                .client
                .send(protocol::reply(query.request, Err("Access revoked.")));
            self.mcp.retire(query.worker);
            self.mcp_activity(
                id,
                Severity::Info,
                &format!(
                    "Query cancelled: access revoked ({})",
                    format_duration(query.started.elapsed())
                ),
                cx,
            );
        }
        cx.notify();
    }

    fn mcp_activity(&self, id: Uuid, severity: Severity, message: &str, cx: &mut Context<Self>) {
        self.record_activity(
            id,
            ActivityEntry::new(severity, format!("MCP: {message}")).with_source("MCP"),
            cx,
        );
    }

    fn mcp_activity_with_sql(
        &self,
        id: Uuid,
        severity: Severity,
        message: &str,
        sql: &str,
        blocked: bool,
        cx: &mut Context<Self>,
    ) {
        let mut entry = ActivityEntry::new(severity, format!("MCP: {message}")).with_source("MCP");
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
        let server = self.mcp.server.as_ref()?;
        let requests: Vec<_> = server.inbox.try_iter().take(32).collect();
        if requests.len() == 32 {
            let _ = self.wake.try_send(());
        }
        self.mcp.results.retain(|p| p.expires > Instant::now());
        for (client, request) in requests {
            if !client.connected() {
                continue;
            }
            if request["method"] == "notifications/cancelled" {
                if let Some(index) = self.mcp.running.iter().position(|q| {
                    q.client.id == client.id && q.request == request["params"]["requestId"]
                }) {
                    let query = self.mcp.running.swap_remove(index);
                    self.mcp.retire(query.worker);
                    self.mcp_activity(
                        query.preview.connection,
                        Severity::Info,
                        &format!(
                            "Query cancelled ({})",
                            format_duration(query.started.elapsed())
                        ),
                        cx,
                    );
                    cx.notify();
                }
                continue;
            }
            let id = request["id"].clone();
            if self
                .mcp
                .running
                .iter()
                .any(|q| q.client.id == client.id && q.request == id)
            {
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
        for mut query in std::mem::take(&mut self.mcp.running) {
            let Some(outcome) = query.poll() else {
                self.mcp.running.push(query);
                continue;
            };
            let connection = query.preview.connection;
            let reply = outcome.and_then(|()| query.preview.page(0));
            match &reply {
                Ok(_) => {
                    self.mcp_activity(
                        connection,
                        Severity::Info,
                        &format_completed(
                            query.preview.row_count(),
                            query.preview.truncated(),
                            query.started.elapsed(),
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
                    Severity::Error,
                    &with_duration(message, query.started.elapsed()),
                    cx,
                ),
            }
            self.mcp.retire(query.worker);
            query.client.send(protocol::reply(query.request, reply));
            cx.notify();
        }
        self.mcp
            .running
            .iter()
            .map(|q| q.deadline)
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
                        Severity::Info,
                        "Blocked a query by the read-only rule",
                        &query.sql,
                        true,
                        cx,
                    );
                })?;
                if self.mcp.running.len() >= MAX_RUNNING {
                    return Err("Too many active queries. Try again later.");
                }
                let wake = self.wake.clone();
                let credentials = self.credential_provider();
                let worker = Worker::with_connector(
                    Arc::new(move || {
                        let _ = wake.try_send(());
                    }),
                    self.connector.clone(),
                    Arc::new(move |profile| {
                        use crate::connector::Secret;
                        Ok(match credentials(profile)? {
                            Secret::External(source) => Secret::External(source.cached_only()),
                            other => other,
                        })
                    }),
                );
                self.mcp_activity_with_sql(
                    id,
                    Severity::Info,
                    "Submitted query",
                    &query.sql,
                    false,
                    cx,
                );
                worker.run(profile, query.sql);
                let started = Instant::now();
                self.mcp.running.push(Running {
                    worker,
                    preview: Preview::new(query.connection_id, client.id),
                    client: client.clone(),
                    request: request.clone(),
                    started,
                    deadline: started + query::TIMEOUT,
                });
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
        Worker, format_completed, json, mpsc, query, truncate_utf8, with_duration,
    };

    fn running(worker: Worker) -> Running {
        let id = Uuid::new_v4();
        let started = Instant::now();
        Running {
            client: Client::new(id, mpsc::sync_channel(1).0),
            request: json!(1),
            worker,
            preview: Preview::new(Uuid::new_v4(), id),
            started,
            deadline: started + query::TIMEOUT,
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
