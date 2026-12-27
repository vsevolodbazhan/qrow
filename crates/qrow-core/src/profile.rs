//! A profile of the columns of a relation: NULLs, distinct values, the range,
//! and frequent values.
//!
//! [`Target::sample_sql`] reads a limited number of rows, and [`sample`]
//! computes the profile from them, so the database aggregates nothing.
//! [`Target::scan_sql`] makes the database read all rows that match, which can
//! be expensive. Use it only when the user or the client asks for it.
use crate::{
    chart_data::{ColumnRole, declared_role, parse_finite_f64},
    model::{Column, DatabaseType, PREVIEW_ROWS, Row},
};
use serde::Serialize;
use std::{cmp::Ordering, collections::HashMap};

/// The rows that a sample reads at most.
pub const SAMPLE_ROWS: usize = PREVIEW_ROWS;
const MAX_TOP_VALUES: usize = 5;
/// The longest value in a profile, in characters.
const MAX_VALUE_CHARS: usize = 100;

/// The rows to profile.
pub struct Target<'a> {
    pub database_type: DatabaseType,
    pub schema: &'a str,
    pub relation: &'a str,
    pub columns: &'a [Column],
    /// A condition in SQL for a `WHERE` clause. The caller checks the
    /// complete SQL, because the condition can contain anything.
    pub filter: Option<&'a str>,
}

impl Target<'_> {
    pub fn sample_sql(&self) -> String {
        let columns: Vec<_> = self
            .columns
            .iter()
            .map(|column| self.database_type.quote_identifier(&column.name))
            .collect();
        format!(
            "SELECT {}\n{}\nLIMIT {SAMPLE_ROWS}",
            columns.join(", "),
            self.source()
        )
    }

    /// One row for [`scan`]: the row count, then four values for each column.
    pub fn scan_sql(&self) -> String {
        let mut values = vec!["count(*)".to_owned()];
        for column in self.columns {
            let name = self.database_type.quote_identifier(&column.name);
            let class = Class::of(&column.data_type);
            let when = |supported: bool, sql: String| {
                if supported { sql } else { "NULL".to_owned() }
            };
            values.extend([
                format!("count({name})"),
                when(
                    class != Class::Other,
                    match self.database_type {
                        DatabaseType::Postgres => format!("count(DISTINCT {name})"),
                        DatabaseType::Trino => format!("approx_distinct({name})"),
                        DatabaseType::Kyuubi => format!("approx_count_distinct({name})"),
                    },
                ),
                when(class.ordered(), format!("min({name})")),
                when(class.ordered(), format!("max({name})")),
            ]);
        }
        format!("SELECT {}\n{}", values.join(", "), self.source())
    }

    fn source(&self) -> String {
        let quote = |name| self.database_type.quote_identifier(name);
        let mut sql = format!("FROM {}.{}", quote(self.schema), quote(self.relation));
        if let Some(filter) = self.filter {
            // The line breaks end a comment in the condition.
            sql.push_str(&format!("\nWHERE (\n{filter}\n)"));
        }
        sql
    }
}

/// Whether [`Target::scan_sql`] counts distinct values approximately.
pub fn approximate_distinct(database_type: DatabaseType) -> bool {
    database_type != DatabaseType::Postgres
}

/// What the aggregate functions of all databases accept for a type.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Number,
    /// Text and time, which sort as text: servers send times in ISO format.
    Text,
    /// Equal values, but no `min` in some databases.
    Key,
    Other,
}

impl Class {
    fn of(data_type: &str) -> Self {
        let lower = data_type.trim().to_ascii_lowercase();
        // An array of a type starts with the name of the type.
        if lower.ends_with(']') {
            return Self::Other;
        }
        match declared_role(data_type) {
            Some(ColumnRole::Numeric) => Self::Number,
            Some(ColumnRole::Temporal) => Self::Text,
            _ => match lower.split('(').next().unwrap_or_default().trim() {
                "varchar" | "character varying" | "text" | "string" | "char" | "character"
                | "bpchar" => Self::Text,
                "boolean" | "bool" | "uuid" => Self::Key,
                _ => Self::Other,
            },
        }
    }

    fn ordered(self) -> bool {
        matches!(self, Self::Number | Self::Text)
    }
}

#[derive(Debug, PartialEq, Serialize)]
pub struct ColumnProfile {
    pub name: String,
    pub data_type: String,
    pub nulls: u64,
    /// `None` when the type has no comparison in all databases.
    pub distinct: Option<u64>,
    pub min: Option<String>,
    pub max: Option<String>,
    /// Values that occur more than once, most frequent first. Only a sample
    /// has them.
    pub top_values: Vec<TopValue>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct TopValue {
    pub value: String,
    pub count: u64,
}

/// The profile of `rows`, which have the values of `columns` in this order.
pub fn sample(columns: &[Column], rows: &[Row]) -> Vec<ColumnProfile> {
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let class = Class::of(&column.data_type);
            let mut nulls = 0;
            let mut counts: HashMap<&str, u64> = HashMap::new();
            for row in rows {
                match row.get(index).and_then(Option::as_deref) {
                    Some(value) => *counts.entry(value).or_default() += 1,
                    None => nulls += 1,
                }
            }
            let ordered = || {
                counts.keys().copied().filter(move |value| match class {
                    Class::Number => parse_finite_f64(value).is_some(),
                    _ => class.ordered(),
                })
            };
            let compare = |a: &&str, b: &&str| match class {
                Class::Number => compare_numbers(a, b),
                _ => a.cmp(b),
            };
            let mut top: Vec<_> = counts.iter().filter(|(_, count)| **count > 1).collect();
            top.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            ColumnProfile {
                name: column.name.clone(),
                data_type: column.data_type.clone(),
                nulls,
                distinct: Some(counts.len() as u64),
                min: ordered().min_by(compare).map(cut),
                max: ordered().max_by(compare).map(cut),
                top_values: top
                    .into_iter()
                    .take(MAX_TOP_VALUES)
                    .map(|(value, count)| TopValue {
                        value: cut(value),
                        count: *count,
                    })
                    .collect(),
            }
        })
        .collect()
}

/// The row count and the profile from the row of [`Target::scan_sql`], or
/// `None` when the row has another shape.
pub fn scan(columns: &[Column], row: &Row) -> Option<(u64, Vec<ColumnProfile>)> {
    let (total, values) = row.split_first()?;
    let total: u64 = total.as_deref()?.parse().ok()?;
    if values.len() != columns.len() * 4 {
        return None;
    }
    let profiles = columns
        .iter()
        .zip(values.chunks_exact(4))
        .map(|(column, values)| {
            let present: u64 = values[0].as_deref()?.parse().ok()?;
            Some(ColumnProfile {
                name: column.name.clone(),
                data_type: column.data_type.clone(),
                nulls: total.checked_sub(present)?,
                distinct: values[1].as_deref().and_then(|value| value.parse().ok()),
                min: values[2].as_deref().map(cut),
                max: values[3].as_deref().map(cut),
                top_values: Vec::new(),
            })
        })
        .collect::<Option<_>>()?;
    Some((total, profiles))
}

/// Compares two finite numbers. An `f64` cannot tell apart long numbers that
/// are close, so equal ones compare by their digits.
fn compare_numbers(a: &str, b: &str) -> Ordering {
    fn digits(value: &str) -> (&str, &str) {
        let value = value.trim().trim_start_matches(['-', '+']);
        let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
        (
            whole.trim_start_matches('0'),
            fraction.trim_end_matches('0'),
        )
    }
    let rounded = parse_finite_f64(a).partial_cmp(&parse_finite_f64(b));
    rounded
        .unwrap_or(Ordering::Equal)
        .then_with(|| {
            // An exponent has no digits to compare, and its value is an `f64`.
            if [a, b].iter().any(|value| value.contains(['e', 'E'])) {
                return Ordering::Equal;
            }
            let ((a_whole, a_fraction), (b_whole, b_fraction)) = (digits(a), digits(b));
            let order = a_whole
                .len()
                .cmp(&b_whole.len())
                .then_with(|| a_whole.cmp(b_whole))
                .then_with(|| a_fraction.cmp(b_fraction));
            if a.trim().starts_with('-') {
                order.reverse()
            } else {
                order
            }
        })
        // The same number in two forms must not change the result.
        .then_with(|| a.cmp(b))
}

fn cut(value: &str) -> String {
    match value.char_indices().nth(MAX_VALUE_CHARS) {
        Some((end, _)) => format!("{}…", &value[..end]),
        None => value.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn columns(types: &[(&str, &str)]) -> Vec<Column> {
        types
            .iter()
            .map(|(name, data_type)| Column {
                name: (*name).into(),
                data_type: (*data_type).into(),
            })
            .collect()
    }

    fn row(values: &[Option<&str>]) -> Row {
        values.iter().map(|value| value.map(Into::into)).collect()
    }

    #[test]
    fn the_sql_quotes_names_and_scans_only_on_request() {
        let columns = columns(&[("a\"b", "int"), ("tags", "text[]"), ("ok", "boolean")]);
        let mut target = Target {
            database_type: DatabaseType::Postgres,
            schema: "s",
            relation: "t`x",
            columns: &columns,
            filter: None,
        };
        assert_eq!(
            target.sample_sql(),
            "SELECT \"a\"\"b\", \"tags\", \"ok\"\nFROM \"s\".\"t`x\"\nLIMIT 1000"
        );
        target.filter = Some("ok -- only");
        assert!(
            target
                .sample_sql()
                .contains("WHERE (\nok -- only\n)\nLIMIT")
        );
        assert_eq!(
            target.scan_sql(),
            "SELECT count(*), count(\"a\"\"b\"), count(DISTINCT \"a\"\"b\"), min(\"a\"\"b\"), max(\"a\"\"b\"), \
             count(\"tags\"), NULL, NULL, NULL, \
             count(\"ok\"), count(DISTINCT \"ok\"), NULL, NULL\n\
             FROM \"s\".\"t`x\"\nWHERE (\nok -- only\n)"
        );
        target.database_type = DatabaseType::Kyuubi;
        assert!(target.scan_sql().contains("approx_count_distinct(`ok`)"));
        assert!(target.scan_sql().contains("FROM `s`.`t``x`"));
    }

    #[test]
    fn a_sample_compares_numbers_as_numbers_and_ranks_values() {
        let columns = columns(&[
            ("n", "decimal(10,2)"),
            ("day", "date"),
            ("tags", "array<int>"),
        ]);
        let rows = [
            row(&[Some("9"), Some("2026-02-01"), Some("[1]")]),
            row(&[Some("10"), Some("2026-01-31"), Some("[1]")]),
            row(&[Some("10"), None, Some("[2]")]),
            row(&[Some("NaN"), None, None]),
        ];
        let [n, day, tags] = &sample(&columns, &rows)[..] else {
            panic!("three columns")
        };
        assert_eq!(
            (n.min.as_deref(), n.max.as_deref()),
            (Some("9"), Some("10"))
        );
        assert_eq!((n.nulls, n.distinct), (0, Some(3)));
        assert_eq!(
            n.top_values,
            [TopValue {
                value: "10".into(),
                count: 2
            }]
        );
        assert_eq!(day.min.as_deref(), Some("2026-01-31"));
        assert_eq!((day.nulls, day.top_values.len()), (2, 0));
        assert_eq!((&tags.min, tags.distinct), (&None, Some(2)));
        assert_eq!(sample(&columns, &[])[0].distinct, Some(0));
    }

    #[test]
    fn long_numbers_compare_by_all_their_digits() {
        for ascending in [
            ["9007199254740992", "9007199254740993"],
            ["-9007199254740993", "-9007199254740992"],
            ["0.12345678901234567890", "0.12345678901234567891"],
            ["99999999999999999999.9", "100000000000000000000"],
            ["-2", "1"],
            ["2e3", "1e10"],
        ] {
            assert_eq!(
                compare_numbers(ascending[0], ascending[1]),
                Ordering::Less,
                "{ascending:?}"
            );
            assert_eq!(
                compare_numbers(ascending[1], ascending[0]),
                Ordering::Greater,
                "{ascending:?}"
            );
        }
    }

    #[test]
    fn a_scan_reads_its_row_by_position() {
        let columns = columns(&[("n", "bigint"), ("doc", "json")]);
        let long = "é".repeat(MAX_VALUE_CHARS + 1);
        let values = [
            Some("5"),
            Some("4"),
            Some("3"),
            Some("1"),
            Some(long.as_str()),
            Some("5"),
            None,
            None,
            None,
        ];
        let (total, profiles) = scan(&columns, &row(&values)).unwrap();
        assert_eq!(total, 5);
        assert_eq!((profiles[0].nulls, profiles[0].distinct), (1, Some(3)));
        let max = profiles[0].max.as_ref().unwrap();
        assert_eq!(max.chars().count(), MAX_VALUE_CHARS + 1);
        assert!(max.ends_with('…'));
        assert_eq!((profiles[1].nulls, profiles[1].distinct), (0, None));
        assert!(scan(&columns, &row(&values[..8])).is_none());
        assert!(scan(&columns, &row(&[Some("x"); 9])).is_none());
    }
}
