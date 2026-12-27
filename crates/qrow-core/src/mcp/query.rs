//! One short-lived session per query. Never borrow a tab's transaction or cursor.
use super::{Error, Reply};
use crate::{
    assistant::broker::{MAX_TOOL_ROWS, bound_rows_after},
    model::{Column, Profile, Row},
    sql,
    worker::Event,
};
use serde_json::json;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub(super) const MAX_SQL: usize = 64 * 1024;
const MAX_CACHE_BYTES: usize = 4 * 1024 * 1024;
/// The time limit of a query in seconds when the client gives none.
pub(super) const DEFAULT_TIMEOUT: u64 = 120;
pub(super) const MAX_TIMEOUT: u64 = 600;
/// The longest server message that a client receives, in bytes.
const MAX_ERROR: usize = 4 * 1024;
pub(super) const RETENTION: Duration = Duration::from_secs(300);
pub(super) const SIGN_IN_REQUIRED: &str = "Sign in to this connection in Qrow first.";

/// Refuses SQL that is too long, or that an editor or a server cannot show.
pub(super) fn check_text(sql: &str) -> Result<(), Error> {
    if sql.len() > MAX_SQL {
        return Err("The SQL is longer than 64 KiB. Shorten it.".into());
    }
    if sql.contains('\0') {
        return Err("The SQL contains a NUL character. Remove it.".into());
    }
    Ok(())
}

/// The profile of a read-only session for `sql`, or why Qrow blocks the query.
pub(super) fn prepare(mut profile: Profile, sql: &str) -> Result<Profile, Error> {
    check_text(sql)?;
    match sql::statement_ranges_for(sql, profile.database_type).len() {
        1 => {}
        0 => return Err("The SQL has no statement. Send one read-only statement.".into()),
        _ => return Err("Send one statement in each query_run call.".into()),
    }
    // The session is read-only, which also makes Postgres use standard strings.
    profile.read_only = true;
    profile.lifecycle.keep_alive_seconds = 0;
    if let Some(name) = profile.read_only_parameter() {
        return Err(format!(
            "The session parameter {name} of this connection prevents read-only access. Ask the user to remove it in Connection Settings."
        )
        .into());
    }
    sql::read_only::check_new_session(sql, profile.database_type)?;
    Ok(profile)
}

pub(super) fn timeout(seconds: Option<u64>) -> Result<Duration, Error> {
    let seconds = seconds.unwrap_or(DEFAULT_TIMEOUT);
    if !(1..=MAX_TIMEOUT).contains(&seconds) {
        return Err(format!("timeout_seconds must be from 1 to {MAX_TIMEOUT}.").into());
    }
    Ok(Duration::from_secs(seconds))
}

/// What a query does now. It tells the client why the query timed out or
/// failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Connecting,
    SigningIn,
    Running,
    Reading,
}

impl Stage {
    pub(super) fn after(self, event: &Event) -> Self {
        match event {
            Event::Connecting | Event::Authenticating(false) => Self::Connecting,
            Event::Authenticating(true) => Self::SigningIn,
            Event::Connected | Event::Running => Self::Running,
            Event::Columns(_) => Self::Reading,
            _ => self,
        }
    }

    pub(super) fn timed_out(self) -> &'static str {
        match self {
            Self::Connecting => {
                "Timed out while connecting to the database. The query did not start. Ask the user to check the connection in Qrow."
            }
            Self::SigningIn => {
                "Timed out while waiting for the browser sign-in. The query did not start. Ask the user to complete the sign-in, then run the query again."
            }
            Self::Running => {
                "Timed out while waiting for the database to finish the query. Narrow the query or set a longer timeout_seconds."
            }
            Self::Reading => {
                "Timed out while reading the rows. Select fewer rows or columns, or set a longer timeout_seconds."
            }
        }
    }

    /// The client does not receive the cause, because errors of connections
    /// and sign-ins can contain secrets.
    fn connection_failed(self) -> &'static str {
        match self {
            Self::Connecting | Self::SigningIn => {
                "Could not connect to the database. The query did not start. Ask the user to check the connection in Qrow."
            }
            Self::Running | Self::Reading => {
                "The connection to the database failed during the query. Run it again. If it fails again, ask the user to check the connection in Qrow."
            }
        }
    }
}

/// The part of a server error that helps to correct the SQL. It has no stack
/// trace, and no credentials or parameters of a URL.
fn statement_error(message: &str) -> String {
    let end = [
        "\nDiagnostics:",
        "\n\tat ",
        "\n    at ",
        "\nJVM stacktrace:",
    ]
    .iter()
    .filter_map(|marker| message.find(marker))
    .min()
    .unwrap_or(message.len());
    let mut rest = message[..end].trim();
    let mut text = String::from("Query failed: ");
    while let Some(scheme) = rest.find("://") {
        let (before, url) = rest.split_at(scheme + 3);
        text.push_str(before);
        // Credentials can contain any other character, so the whole word is
        // the URL. This can also remove a quote or a bracket after it.
        let end = url.find(char::is_whitespace).unwrap_or(url.len());
        let (url, after) = url.split_at(end);
        let host = url.rfind('@').map_or(0, |at| at + 1);
        let parameters = url.find(['?', ';', '#']).unwrap_or(url.len());
        // An `@` after a separator is in a password or in a parameter. Omit
        // the URL, because either side can have a secret.
        text.push_str(url.get(host..parameters).unwrap_or("…"));
        rest = after;
    }
    text.push_str(rest);
    let bounded = super::truncate_utf8(&text, MAX_ERROR).len();
    if bounded < text.len() {
        text.truncate(bounded);
        text.push('…');
    }
    text
}

pub(super) struct Preview {
    pub(super) stage: Stage,
    pub(super) id: Uuid,
    pub(super) connection: Uuid,
    pub(super) client: Uuid,
    pub(super) expires: Instant,
    columns: Vec<Column>,
    rows: Vec<Row>,
    bytes: usize,
    truncated: bool,
}

impl Preview {
    pub(super) fn new(connection: Uuid, client: Uuid) -> Self {
        Self {
            stage: Stage::Connecting,
            id: Uuid::new_v4(),
            connection,
            client,
            expires: Instant::now() + RETENTION,
            columns: vec![],
            rows: vec![],
            bytes: 0,
            truncated: false,
        }
    }

    pub(super) fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub(super) fn truncated(&self) -> bool {
        self.truncated
    }

    pub(super) fn accept(&mut self, event: Event) -> Result<bool, Error> {
        self.stage = self.stage.after(&event);
        match event {
            Event::Columns(columns) => {
                if columns.len() > 1024
                    || serde_json::to_vec(&columns).map_or(true, |v| v.len() > 32 * 1024)
                {
                    return Err("Too many columns. Select fewer columns.".into());
                }
                self.columns = columns;
            }
            Event::Rows(rows) => {
                for row in rows {
                    let size = row
                        .iter()
                        .map(|cell| {
                            std::mem::size_of_val(cell) + cell.as_ref().map_or(0, String::len)
                        })
                        .sum::<usize>();
                    if self.bytes + size > MAX_CACHE_BYTES
                        || self.rows.len() == crate::model::PREVIEW_ROWS
                    {
                        self.truncated = true;
                        return Ok(true);
                    }
                    self.bytes += size;
                    self.rows.push(row);
                }
            }
            Event::Ready { more, limited } => {
                self.truncated = more || limited;
                return Ok(true);
            }
            Event::Error {
                sign_in_required: true,
                ..
            } => return Err(SIGN_IN_REQUIRED.into()),
            Event::Error {
                statement_error: Some(message),
                ..
            } => return Err(statement_error(&message).into()),
            Event::Error { .. } | Event::Disconnected => {
                return Err(self.stage.connection_failed().into());
            }
            Event::Cancelled => return Err("Query cancelled.".into()),
            _ => {}
        }
        Ok(false)
    }

    pub(super) fn page(&self, offset: usize) -> Reply {
        if offset > self.rows.len() {
            return Err("Invalid result offset.".into());
        }
        let mut value = json!({
            "result_id":self.id, "columns":self.columns, "truncated":self.truncated,
            "downloaded_rows":self.rows.len(),
        });
        let page = bound_rows_after(&self.rows, offset, MAX_TOOL_ROWS, value.to_string().len())
            .map_err(|_| "Invalid page.")?;
        value["rows"] = json!(page.rows);
        value["omitted_row_offsets"] = json!(page.omitted_row_offsets);
        value["next_offset"] =
            json!((page.next_offset < self.rows.len()).then_some(page.next_offset));
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::{Event, Preview, Profile, Uuid, json, prepare};
    use crate::model::DatabaseType;

    #[test]
    fn guards_writable_profiles_before_opening_a_session() {
        for database_type in [
            DatabaseType::Postgres,
            DatabaseType::Trino,
            DatabaseType::Kyuubi,
        ] {
            let profile = Profile {
                database_type,
                ..Profile::default()
            };
            for sql in [
                "",
                "-- comment",
                "SELECT 1; SELECT 2",
                "DELETE FROM x",
                "SET role admin",
                "BEGIN",
                "EXPLAIN ANALYZE SELECT 1",
                "WITH x AS (DELETE FROM t RETURNING *) SELECT * FROM x",
            ] {
                assert!(prepare(profile.clone(), sql).is_err(), "{sql}");
            }
            assert!(
                prepare(profile.clone(), "SELECT ';' AS value;")
                    .unwrap()
                    .read_only
            );
            assert!(!profile.read_only);
        }
    }

    #[test]
    fn a_blocked_query_gets_its_own_reason() {
        let mut profile = Profile {
            database_type: DatabaseType::Postgres,
            ..Profile::default()
        };
        let long = format!("SELECT '{}'", "x".repeat(super::MAX_SQL));
        for (sql, reason) in [
            (long.as_str(), "longer than 64 KiB"),
            ("SELECT '\0'", "NUL character"),
            ("-- comment", "no statement"),
            ("SELECT 1; SELECT 2", "one statement in each"),
            ("DELETE FROM x", "DELETE only reads data"),
        ] {
            let error = prepare(profile.clone(), sql).unwrap_err();
            assert!(error.contains(reason), "{error}");
            assert!(!error.contains("Turn off"), "{error}");
        }
        for sql in ["SELECT 1 AS copy", r"SELECT 'a_b' LIKE 'a\_b'"] {
            prepare(profile.clone(), sql).unwrap();
        }
        profile
            .parameters
            .insert("standard_conforming_strings".into(), "off".into());
        let error = prepare(profile, "SELECT 1").unwrap_err();
        assert!(error.contains("standard_conforming_strings"), "{error}");
    }

    #[test]
    fn a_statement_error_reaches_the_client_without_traces_or_url_secrets() {
        for (message, expected) in [
            (
                "42703: column \"idd\" does not exist\nAt character 8 of the SQL.\nHint: Use \"id\".",
                "Query failed: 42703: column \"idd\" does not exist\nAt character 8 of the SQL.\nHint: Use \"id\".",
            ),
            (
                "[TABLE_OR_VIEW_NOT_FOUND] t; line 1 pos 14\n\tat org.example.Main(/opt/private)",
                "Query failed: [TABLE_OR_VIEW_NOT_FOUND] t; line 1 pos 14",
            ),
            (
                "Syntax error\nDiagnostics:\n/opt/private\nSQL state: 42000",
                "Query failed: Syntax error",
            ),
            (
                "Cannot read jdbc:x://u:p@db:1/a;password=p, s3://b/k?sig=p#p and 'https://h/x?t=p'.",
                "Query failed: Cannot read jdbc:x://db:1/a s3://b/k and 'https://h/x",
            ),
            (
                "Cannot read https://[2001:db8::1]/data?token=p or postgresql://u:p,p'p@db/data",
                "Query failed: Cannot read https://[2001:db8::1]/data or postgresql://db/data",
            ),
            (
                "Cannot read x://db/a?user=u@h&password=p or x://u:p?p@db/a today",
                "Query failed: Cannot read x://… or x://… today",
            ),
        ] {
            assert_eq!(super::statement_error(message), expected);
        }
        let long = super::statement_error(&"é".repeat(super::MAX_ERROR));
        assert!(long.len() <= super::MAX_ERROR + 3 && long.ends_with('…'));
    }

    #[test]
    fn other_errors_name_the_stage_and_hide_the_cause() {
        let error = |statement: Option<&str>| Event::Error {
            message: "private".into(),
            disconnected: true,
            sign_in_required: false,
            statement_error: statement.map(str::to_owned),
        };
        let run = |events: Vec<Event>| {
            let mut preview = Preview::new(Uuid::new_v4(), Uuid::new_v4());
            for event in events {
                assert!(!preview.accept(event).unwrap());
            }
            preview
        };
        for (events, timed_out, failed) in [
            (vec![Event::Connecting], "connecting", "Could not connect"),
            (
                vec![Event::Connecting, Event::Authenticating(true)],
                "browser sign-in",
                "Could not connect",
            ),
            (
                vec![Event::Authenticating(true), Event::Authenticating(false)],
                "connecting",
                "Could not connect",
            ),
            (
                vec![Event::Connecting, Event::Connected, Event::Running],
                "finish the query",
                "during the query",
            ),
            (
                vec![Event::Connected, Event::Columns(vec![])],
                "reading the rows",
                "during the query",
            ),
        ] {
            let mut preview = run(events);
            assert!(preview.stage.timed_out().contains(timed_out));
            let message = preview.accept(error(None)).unwrap_err();
            assert!(message.contains(failed), "{message}");
            assert!(!message.contains("private"), "{message}");
        }
        assert_eq!(
            run(vec![]).accept(error(Some("bad SQL"))).unwrap_err(),
            "Query failed: bad SQL"
        );
    }

    #[test]
    fn the_time_limit_has_a_default_and_bounds() {
        assert_eq!(super::timeout(None).unwrap().as_secs(), 120);
        assert_eq!(super::timeout(Some(600)).unwrap().as_secs(), 600);
        for seconds in [0, 601, u64::MAX] {
            assert!(super::timeout(Some(seconds)).is_err());
        }
    }

    #[test]
    fn page_advances_over_oversized_rows_without_requerying() {
        let mut preview = Preview::new(Uuid::new_v4(), Uuid::new_v4());
        let mut rows = vec![vec![Some("x".repeat(70000))]];
        rows.extend(vec![vec![None]; 100]);
        assert!(!preview.accept(Event::Rows(rows)).unwrap());
        let first = preview.page(0).unwrap();
        assert_eq!(first["omitted_row_offsets"], json!([0]));
        assert_eq!(first["next_offset"], 100);
        let last = preview.page(100).unwrap();
        assert_eq!(last["rows"], json!([[null]]));
        assert!(last["next_offset"].is_null());
        assert!(preview.page(102).is_err());
    }
}
