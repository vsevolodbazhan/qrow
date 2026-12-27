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
pub(super) const TIMEOUT: Duration = Duration::from_secs(120);
pub(super) const RETENTION: Duration = Duration::from_secs(300);
pub(super) const SIGN_IN_REQUIRED: &str = "Sign in to this connection in Qrow first.";

/// The profile of a read-only session for `sql`, or why Qrow blocks the query.
pub(super) fn prepare(mut profile: Profile, sql: &str) -> Result<Profile, Error> {
    if sql.len() > MAX_SQL {
        return Err("The SQL is longer than 64 KiB. Shorten it.".into());
    }
    if sql.contains('\0') {
        return Err("The SQL contains a NUL character. Remove it.".into());
    }
    match sql::statement_ranges_for(sql, profile.database_type).len() {
        1 => {}
        0 => return Err("The SQL has no statement. Send one read-only statement.".into()),
        _ => return Err("Send one statement in each run_query call.".into()),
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

pub(super) struct Preview {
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

    pub(super) fn truncated(&self) -> bool {
        self.truncated
    }

    pub(super) fn accept(&mut self, event: Event) -> Result<bool, Error> {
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
            // Server and authentication errors can contain secrets.
            Event::Error { .. } | Event::Disconnected => {
                return Err("Query failed. Check the connection and SQL in Qrow.".into());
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
