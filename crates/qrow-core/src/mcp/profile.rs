//! `catalog_profile_relation`: a catalog read, then one query, whose rows
//! become a [profile](crate::profile).
use super::{Error, Reply, query, query::Preview};
use crate::{
    model::{self, Column, DatabaseType},
    profile::{self, SAMPLE_ROWS, Target},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

pub(super) const MAX_COLUMNS: usize = 50;
/// In a columnar table, each column adds to the cost of a full scan.
const MAX_SCAN_COLUMNS: usize = 20;
const MAX_FILTER: usize = 4096;
/// The time limit of a sample in seconds. It is short, because a sample of a
/// view, or with a filter that few rows match, can read much data.
const SAMPLE_TIMEOUT: u64 = 60;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    connection_id: Uuid,
    schema: String,
    relation: String,
    columns: Option<Vec<String>>,
    filter: Option<String>,
    #[serde(default)]
    full_scan: bool,
    timeout_seconds: Option<u64>,
}

/// What the rows of a profile query mean.
pub(super) struct Job {
    schema: Value,
    relation: Value,
    kind: Value,
    columns: Vec<Column>,
    omitted: usize,
    full_scan: bool,
    approximate_distinct: bool,
}

impl Request {
    pub(super) fn check(&self) -> Result<(), Error> {
        let count = self.columns.as_ref().map(Vec::len);
        if self.full_scan && !count.is_some_and(|count| (1..=MAX_SCAN_COLUMNS).contains(&count)) {
            return Err(format!(
                "full_scan reads the whole table. Name 1 to {MAX_SCAN_COLUMNS} columns, or omit full_scan to read a sample."
            )
            .into());
        }
        if count.is_some_and(|count| !(1..=MAX_COLUMNS).contains(&count)) {
            return Err(format!("Name 1 to {MAX_COLUMNS} columns.").into());
        }
        if self
            .filter
            .as_ref()
            .is_some_and(|filter| filter.len() > MAX_FILTER)
        {
            return Err("The filter is longer than 4 KiB. Shorten it.".into());
        }
        self.timeout().map(|_| ())
    }

    pub(super) fn timeout(&self) -> Result<Duration, Error> {
        let default = (!self.full_scan).then_some(SAMPLE_TIMEOUT);
        query::timeout(self.timeout_seconds.or(default))
    }

    /// The arguments of the catalog tool that reads the columns.
    pub(super) fn describe(&self) -> Value {
        json!({"connection_id":self.connection_id,"schema":self.schema,"relation":self.relation,
            "columns":self.columns.as_deref().unwrap_or_default()})
    }

    /// The SQL for the relation that the catalog tool `described`.
    pub(super) fn plan(
        &self,
        described: &Value,
        database_type: DatabaseType,
    ) -> Result<(String, Job), Error> {
        let known: Vec<Column> = described["columns"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|column| {
                Some(Column {
                    name: column["name"].as_str()?.to_owned(),
                    data_type: column["data_type"].as_str()?.to_owned(),
                })
            })
            .collect();
        let columns = match &self.columns {
            Some(names) => names
                .iter()
                .map(|name| find(&known, name))
                .collect::<Result<Vec<_>, _>>()?,
            None => known.iter().take(MAX_COLUMNS).cloned().collect(),
        };
        if columns.is_empty() {
            return Err("The relation has no columns.".into());
        }
        let total = described["column_count"].as_u64().unwrap_or_default() as usize;
        let target = Target {
            database_type,
            schema: described["schema"].as_str().unwrap_or(&self.schema),
            relation: described["relation"].as_str().unwrap_or(&self.relation),
            columns: &columns,
            filter: self
                .filter
                .as_deref()
                .filter(|filter| !filter.trim().is_empty()),
        };
        let sql = if self.full_scan {
            target.scan_sql()
        } else {
            target.sample_sql()
        };
        let job = Job {
            schema: described["schema"].clone(),
            relation: described["relation"].clone(),
            kind: described["kind"].clone(),
            omitted: total.saturating_sub(columns.len()),
            columns,
            full_scan: self.full_scan,
            approximate_distinct: self.full_scan && profile::approximate_distinct(database_type),
        };
        Ok((sql, job))
    }
}

fn find(known: &[Column], name: &str) -> Result<Column, Error> {
    known
        .iter()
        .find(|column| column.name == name)
        .or_else(|| {
            known
                .iter()
                .find(|column| column.name.eq_ignore_ascii_case(name))
        })
        .cloned()
        .ok_or_else(|| {
            let name = super::truncate_utf8(name, 200);
            format!(
                "The relation has no column {name}. Check the names with catalog_describe_relation."
            )
            .into()
        })
}

impl Job {
    pub(super) fn reply(&self, preview: &Preview) -> Reply {
        let rows: &[model::Row] = preview.rows();
        let (count, complete, columns) = if self.full_scan {
            let (count, columns) = rows
                .first()
                .and_then(|row| profile::scan(&self.columns, row))
                .ok_or("Qrow could not read the profile from the result.")?;
            (count, true, columns)
        } else {
            // A sample with all rows that it asked for can miss others.
            let complete = !preview.truncated() && rows.len() < SAMPLE_ROWS;
            (
                rows.len() as u64,
                complete,
                profile::sample(&self.columns, rows),
            )
        };
        Ok(json!({
            "schema":self.schema, "relation":self.relation, "kind":self.kind,
            "full_scan":self.full_scan, "rows":count, "complete":complete,
            "approximate_distinct":self.approximate_distinct,
            "columns":columns, "omitted_columns":self.omitted,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worker::Event;

    fn plan(request: Value) -> (String, Job) {
        let mut arguments = json!({"connection_id":Uuid::nil(),"schema":"S","relation":"T"});
        arguments
            .as_object_mut()
            .unwrap()
            .extend(request.as_object().unwrap().clone());
        let request: Request = serde_json::from_value(arguments).unwrap();
        request.check().unwrap();
        // The catalog finds names without letter case and returns the real ones.
        let columns: Vec<_> = (0..60)
            .map(|n| json!({"name":format!("c{n}"),"data_type":"int"}))
            .collect();
        let described = json!({"schema":"s","relation":"t","kind":"view",
            "column_count":60,"columns":columns});
        request.plan(&described, DatabaseType::Trino).unwrap()
    }

    fn preview(rows: usize, columns: usize) -> Preview {
        let mut preview = Preview::new(Uuid::nil(), Uuid::nil());
        let row = vec![Some("1".to_owned()); columns];
        preview.accept(Event::Rows(vec![row; rows])).unwrap();
        preview
            .accept(Event::Ready {
                more: false,
                limited: false,
            })
            .unwrap();
        preview
    }

    #[test]
    fn a_sample_tells_whether_it_read_all_rows() {
        let (sql, job) = plan(json!({"filter":" "}));
        assert!(
            sql.ends_with("\"c49\"\nFROM \"s\".\"t\"\nLIMIT 1000"),
            "{sql}"
        );
        for (rows, complete) in [(0, true), (999, true), (1000, false)] {
            let reply = job.reply(&preview(rows, 50)).unwrap();
            assert_eq!(reply["rows"], rows);
            assert_eq!(reply["complete"], complete);
            assert_eq!(reply["omitted_columns"], 10);
            assert_eq!(reply["columns"].as_array().unwrap().len(), 50);
        }
    }

    #[test]
    fn a_full_scan_has_exact_rows_and_a_longer_time_limit() {
        let (sql, job) = plan(json!({"full_scan":true,"columns":["C1"],"filter":"c2 = 1"}));
        assert!(sql.contains("approx_distinct(\"c1\")"), "{sql}");
        assert!(sql.ends_with("WHERE (\nc2 = 1\n)"), "{sql}");
        let reply = job.reply(&preview(1, 5)).unwrap();
        assert_eq!(reply["rows"], 1);
        assert_eq!(reply["approximate_distinct"], true);
        assert_eq!(reply["columns"][0]["nulls"], 0);
        job.reply(&preview(0, 5)).unwrap_err();
        let timeout = |full_scan| {
            let request = json!({"connection_id":Uuid::nil(),"schema":"s","relation":"t",
                "full_scan":full_scan});
            let request: Request = serde_json::from_value(request).unwrap();
            request.timeout().unwrap().as_secs()
        };
        assert_eq!((timeout(false), timeout(true)), (60, 120));
    }
}
