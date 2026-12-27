//! The statement check of read-only connections.
//!
//! The check reads tokens, not a parse tree, so it allows only statements
//! whose first keyword is on a short list of reading statements. It then
//! rejects the keywords that let such a statement change data, for example a
//! `DELETE` in a common table expression. A statement that the check cannot
//! confirm is blocked. Functions with side effects stay outside the check;
//! the Postgres session setting of the connection covers most of them.
use super::{Kind, tokens_for};
use crate::model::DatabaseType;

/// Pure reading statements allowed for assistant auto-run in
/// `AutoRunReadOnly` mode. Transaction control and session-mutating commands
/// (`COMMIT`, `ROLLBACK`, `BEGIN`, `SET`, `RESET`, `USE`, etc.) are excluded.
const AUTO_RUN_ALLOWED_FIRST: &[&str] = &[
    "SELECT", "WITH", "VALUES", "TABLE", "FROM", "SHOW", "DESCRIBE", "DESC", "EXPLAIN",
];

/// Statements that only read data, or that change only session state.
const ALLOWED_FIRST: &[&str] = &[
    "SELECT",
    "WITH",
    "VALUES",
    "TABLE",
    "FROM",
    "SHOW",
    "DESCRIBE",
    "DESC",
    "EXPLAIN",
    "USE",
    "SET",
    "RESET",
    "BEGIN",
    "START",
    "COMMIT",
    "ROLLBACK",
    "END",
    "ABORT",
    "SAVEPOINT",
    "RELEASE",
];

/// Statements that show metadata. Their names can contain other keywords,
/// for example `SHOW CREATE TABLE`.
const METADATA_FIRST: &[&str] = &["SHOW", "DESCRIBE", "DESC", "USE"];

/// Metadata statements allowed for assistant auto-run (`USE` is excluded
/// because it mutates session state).
const AUTO_RUN_METADATA_FIRST: &[&str] = &["SHOW", "DESCRIBE", "DESC"];

/// Statements that are a query. In all dialects, only [`NESTED_WRITE_KEYWORDS`]
/// can make them write.
const QUERY_FIRST: &[&str] = &["SELECT", "WITH", "VALUES", "TABLE", "FROM"];

/// Keywords that can change data or settings inside a query, for example in a
/// common table expression or in `FOR UPDATE`. The other write keywords only
/// start a statement, so in a query they are names or functions, for example
/// `SELECT 1 AS copy` or `truncate(x)`.
const NESTED_WRITE_KEYWORDS: &[&str] =
    &["INSERT", "UPDATE", "DELETE", "MERGE", "INTO", "SET_CONFIG"];

/// Keywords that let an allowed statement change data, schema, or settings.
/// A statement that is not a query can contain them, for example the Spark
/// script `BEGIN DROP TABLE t; END`.
const WRITE_KEYWORDS: &[&str] = &[
    "INSERT",
    "UPDATE",
    "DELETE",
    "MERGE",
    "UPSERT",
    "INTO",
    "CREATE",
    "DROP",
    "ALTER",
    "TRUNCATE",
    "RENAME",
    "GRANT",
    "REVOKE",
    "COPY",
    "CALL",
    "EXECUTE",
    "SET_CONFIG",
];

/// Words between `EXPLAIN` and the statement that it explains.
const EXPLAIN_OPTIONS: &[&str] = &[
    "ANALYZE",
    "ANALYSE",
    "VERBOSE",
    "EXTENDED",
    "CODEGEN",
    "COST",
    "FORMATTED",
    "LOGICAL",
];

/// Postgres settings that keep the session read-only, or that keep the
/// strings of the server the same as the strings that this check reads.
pub(crate) const PROTECTED_SETTINGS: &[&str] =
    &["transaction_read_only", "standard_conforming_strings"];

/// Functions that change settings. A quoted name also calls them.
const WRITE_FUNCTIONS: &[&str] = &["set_config"];

const TURN_OFF: &str = "Turn off Read-only in Connection Settings to run it.";

/// Returns an error when a statement of `sql` can change data on a
/// read-only connection.
pub fn check(sql: &str, database_type: DatabaseType) -> anyhow::Result<()> {
    check_with(sql, database_type, Rules::Connection)
}

/// Stricter check used for assistant `AutoRunReadOnly` mode on potentially
/// writable connections. Rejects transaction control (`BEGIN`, `COMMIT`,
/// `ROLLBACK`, `SAVEPOINT`, etc.), session mutations (`SET`, `RESET`, `USE`),
/// and `EXPLAIN ANALYZE` in addition to write statements.
///
/// Functions with side effects called from `SELECT` cannot be proven safe by
/// token inspection alone; database-enforced read-only guarantees require a
/// read-only connection.
pub fn check_auto_run(sql: &str, database_type: DatabaseType) -> anyhow::Result<()> {
    check_with(sql, database_type, Rules::AutoRun)
}

/// The rules of [`check_auto_run`] for a statement that runs alone in a new
/// read-only session. The session sets `standard_conforming_strings`, so
/// backslashes in Postgres strings are safe. The error is the reason, without
/// advice about the settings of the connection.
pub fn check_new_session(sql: &str, database_type: DatabaseType) -> Result<(), String> {
    check_with(sql, database_type, Rules::NewSession).map_err(|error| {
        let error = error.to_string();
        error
            .strip_suffix(TURN_OFF)
            .unwrap_or(&error)
            .trim_end()
            .to_owned()
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rules {
    Connection,
    AutoRun,
    NewSession,
}

fn check_with(sql: &str, database_type: DatabaseType, rules: Rules) -> anyhow::Result<()> {
    let strict_auto_run = rules != Rules::Connection;
    // Spark replaces `${name}` before it reads the SQL, also in strings
    // and comments, so the text that this check reads is not the SQL that
    // runs.
    anyhow::ensure!(
        database_type != DatabaseType::Kyuubi || !sql.contains("${"),
        "The connection is read-only. Qrow cannot check SQL with ${{...}} substitution. {TURN_OFF}"
    );
    let mut statement: Vec<(&str, Kind)> = vec![];
    let mut previous: Option<(std::ops::Range<usize>, Kind)> = None;
    let mut after_string = false;
    for (range, kind) in tokens_for(sql, database_type) {
        let text = &sql[range.clone()];
        anyhow::ensure!(
            !ambiguous(sql, previous.as_ref(), (&range, kind), database_type),
            "The connection is read-only. Qrow cannot confirm where a string or comment of this statement ends. {TURN_OFF}"
        );
        // Postgres joins strings on separate lines, also with comments between
        // them, and reads all of them with the escape rules of the first. In
        // `E'' \n '\''`, the backslash escapes the quote, but not in this lexer.
        anyhow::ensure!(
            !(after_string
                && database_type == DatabaseType::Postgres
                && kind == Kind::String
                && text.starts_with('\'')
                && text.contains('\\')),
            "The connection is read-only. Qrow cannot confirm where a string that continues on another line ends. Write it as one string. {TURN_OFF}"
        );
        if kind != Kind::Comment && !(kind == Kind::Plain && text.trim().is_empty()) {
            after_string = kind == Kind::String;
        }
        if rules == Rules::AutoRun
            && database_type == DatabaseType::Postgres
            && kind == Kind::String
            && text.starts_with('\'')
            && text.contains('\\')
        {
            let escaped_prefix = previous.as_ref().is_some_and(|(prev_range, prev_kind)| {
                prev_range.end == range.start
                    && *prev_kind == Kind::Plain
                    && sql[prev_range.clone()].eq_ignore_ascii_case("e")
            });
            if !escaped_prefix {
                anyhow::bail!(
                    "Backslashes inside non-E Postgres string literals require approval because standard_conforming_strings may be off."
                );
            }
        }
        previous = Some((range, kind));
        match kind {
            Kind::Separator => {
                check_statement(&statement, database_type, strict_auto_run)?;
                statement.clear();
            }
            Kind::Comment => {}
            Kind::Plain if text.trim().is_empty() => {}
            _ => statement.push((text, kind)),
        }
    }
    check_statement(&statement, database_type, strict_auto_run)
}

/// Returns whether the server can split a token at another place than the
/// lexer of Qrow. A prefix can change the escape rules of a string, for
/// example Spark `r'\'` and `X'..'`, and a name can contain `$` in Postgres,
/// so a string right after a name is ambiguous. DATE uses ordinary
/// string rules. The lexer handles Postgres `E'..'` explicitly. Trino does
/// not nest comments.
fn ambiguous(
    sql: &str,
    previous: Option<&(std::ops::Range<usize>, Kind)>,
    (range, kind): (&std::ops::Range<usize>, Kind),
    database_type: DatabaseType,
) -> bool {
    let text = &sql[range.clone()];
    if kind == Kind::Comment {
        // The servers also end a line comment at a carriage return. A
        // comment before CR LF ends with the CR, which hides nothing.
        return text.starts_with("--") && text.trim_end_matches('\r').contains('\r')
            || database_type == DatabaseType::Trino
                && text.starts_with("/*")
                && text[2..].contains("/*");
    }
    let Some((previous_range, previous_kind)) = previous else {
        return false;
    };
    let prefix = &sql[previous_range.clone()];
    kind == Kind::String
        && previous_range.end == range.start
        && matches!(previous_kind, Kind::Plain | Kind::Number)
        && prefix
            .chars()
            .last()
            // Postgres names can contain any character that is not ASCII,
            // for example U+0301.
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || !c.is_ascii())
        && !(text.starts_with('\'')
            // The Postgres lexer treats the final E in DATE as an escape prefix.
            && (prefix.eq_ignore_ascii_case("date") && !text.contains('\\')
                || database_type == DatabaseType::Postgres && prefix.eq_ignore_ascii_case("e")))
}

fn is_word(text: &str, kind: Kind) -> bool {
    kind == Kind::Plain
        && text
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
}

/// The text of a quoted name without its quotes, or `None` when the name
/// has no closing quote.
fn quoted_name(text: &str) -> Option<&str> {
    let quote = text.chars().next()?;
    text.strip_prefix(quote)?.strip_suffix(quote)
}

/// The statement after `EXPLAIN` and its options, for example
/// `(ANALYZE, FORMAT JSON)` or `ANALYZE VERBOSE`.
fn explained<'a, 'b>(mut tokens: &'b [(&'a str, Kind)]) -> &'b [(&'a str, Kind)] {
    loop {
        match tokens.first() {
            Some(&("(", _)) => {
                let mut depth = 0usize;
                let end = tokens
                    .iter()
                    .position(|&(text, _)| {
                        match text {
                            "(" => depth += 1,
                            ")" => depth = depth.saturating_sub(1),
                            _ => {}
                        }
                        depth == 0
                    })
                    .map_or(tokens.len(), |end| end + 1);
                tokens = &tokens[end..];
            }
            Some(&(text, kind))
                if is_word(text, kind)
                    && EXPLAIN_OPTIONS.contains(&text.to_ascii_uppercase().as_str()) =>
            {
                tokens = &tokens[1..];
            }
            _ => return tokens,
        }
    }
}

fn check_statement(
    tokens: &[(&str, Kind)],
    database_type: DatabaseType,
    strict_auto_run: bool,
) -> anyhow::Result<()> {
    let Some(first) = tokens.iter().position(|&(text, _)| text != "(") else {
        return Ok(());
    };
    let words: Vec<String> = tokens
        .iter()
        .filter(|&&(text, kind)| is_word(text, kind))
        .map(|(text, _)| text.to_ascii_uppercase())
        .collect();
    let (text, kind) = tokens[first];
    if !is_word(text, kind) {
        anyhow::bail!(
            "The connection is read-only. Qrow cannot confirm that this statement only reads data. {TURN_OFF}"
        );
    }
    let keyword = text.to_ascii_uppercase();
    let allowed_first = if strict_auto_run {
        AUTO_RUN_ALLOWED_FIRST
    } else {
        ALLOWED_FIRST
    };
    let starts_transaction =
        keyword != "START" || words.get(1).is_some_and(|word| word == "TRANSACTION");
    if !allowed_first.contains(&keyword.as_str()) || !starts_transaction {
        anyhow::bail!(
            "The connection is read-only. Qrow cannot confirm that {keyword} only reads data. {TURN_OFF}"
        );
    }
    if strict_auto_run
        && database_type == DatabaseType::Kyuubi
        && tokens.windows(2).any(|pair| {
            let (text, kind) = pair[0];
            let followed_by_call = pair[1].0 == "(";
            if !followed_by_call {
                return false;
            }
            let name = if is_word(text, kind) {
                Some(text)
            } else if matches!(kind, Kind::Identifier | Kind::String) {
                quoted_name(text)
            } else {
                None
            };
            name.is_some_and(|name| {
                name.eq_ignore_ascii_case("REFLECT")
                    || name.eq_ignore_ascii_case("TRY_REFLECT")
                    || name.eq_ignore_ascii_case("JAVA_METHOD")
                    || name.eq_ignore_ascii_case("IDENTIFIER")
            })
        })
    {
        anyhow::bail!(
            "Spark reflection and dynamic IDENTIFIER calls can run code that Qrow cannot check."
        );
    }
    let metadata_first = if strict_auto_run {
        AUTO_RUN_METADATA_FIRST
    } else {
        METADATA_FIRST
    };
    if metadata_first.contains(&keyword.as_str()) {
        return Ok(());
    }
    let mut query = QUERY_FIRST.contains(&keyword.as_str());
    // `EXPLAIN ANALYZE` runs the statement that it explains.
    if keyword == "EXPLAIN" {
        let rest = &tokens[first + 1..];
        let body = explained(rest);
        query = body
            .iter()
            .find(|&&(text, _)| text != "(")
            .is_some_and(|&(text, kind)| {
                is_word(text, kind) && QUERY_FIRST.contains(&text.to_ascii_uppercase().as_str())
            });
        if strict_auto_run {
            let option_len = rest.len().saturating_sub(body.len());
            let runs_statement = rest[..option_len].iter().any(|&(word, kind)| {
                let name = if is_word(word, kind) {
                    Some(word)
                } else if matches!(kind, Kind::Identifier | Kind::String) {
                    quoted_name(word)
                } else {
                    None
                };
                name.is_some_and(|name| {
                    name.eq_ignore_ascii_case("ANALYZE") || name.eq_ignore_ascii_case("ANALYSE")
                })
            });
            anyhow::ensure!(
                !runs_statement,
                "EXPLAIN ANALYZE runs its statement. Use EXPLAIN without ANALYZE."
            );
        }
        check_statement(body, database_type, strict_auto_run)?;
    }
    // Escapes can spell any name, for example `U&"set\005fconfig"`.
    anyhow::ensure!(
        !tokens.iter().any(|&(text, kind)| {
            kind == Kind::Identifier && text.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("u&"))
        }),
        "The connection is read-only. Qrow cannot confirm what a name with Unicode escapes means. {TURN_OFF}"
    );
    // A quoted name calls the same function, for example
    // `pg_catalog."set_config"(…)`. Quoted keywords are only names.
    if tokens.iter().any(|&(text, kind)| {
        kind == Kind::Identifier
            && quoted_name(text).is_some_and(|name| {
                WRITE_FUNCTIONS
                    .iter()
                    .any(|function| name.eq_ignore_ascii_case(function))
            })
    }) {
        anyhow::bail!(
            "The connection is read-only, and SET_CONFIG can change data or settings. {TURN_OFF}"
        );
    }
    // A string cannot name a setting: `set_config` is a write keyword.
    let changes_setting = tokens.iter().any(|&(text, kind)| {
        matches!(kind, Kind::Plain | Kind::Identifier) && {
            let text = text.to_ascii_lowercase();
            PROTECTED_SETTINGS
                .iter()
                .any(|setting| text.contains(setting))
        }
    }) || words
        .windows(2)
        .any(|pair| pair[0] == "READ" && pair[1] == "WRITE")
        || (database_type == DatabaseType::Postgres
            && keyword == "RESET"
            && words.get(1).is_some_and(|word| word == "ALL"));
    anyhow::ensure!(
        !changes_setting,
        "The connection is read-only. SQL cannot turn off its read-only setting."
    );
    let write_keywords = if query {
        NESTED_WRITE_KEYWORDS
    } else {
        WRITE_KEYWORDS
    };
    if let Some(word) = words
        .iter()
        .find(|word| write_keywords.contains(&word.as_str()))
    {
        anyhow::bail!(
            "The connection is read-only, and {word} can change data or settings. {TURN_OFF}"
        );
    }
    if database_type == DatabaseType::Kyuubi
        && tokens.windows(2).any(|pair| {
            is_word(pair[0].0, pair[0].1)
                && pair[0].0.eq_ignore_ascii_case("USING")
                && pair[1].1 == Kind::String
        })
        && words
            .iter()
            .any(|w| matches!(w.as_str(), "TRANSFORM" | "MAP" | "REDUCE"))
    {
        anyhow::bail!(
            "The connection is read-only, and Spark script TRANSFORM/MAP/REDUCE USING can run external commands. {TURN_OFF}"
        );
    }
    if strict_auto_run
        && (words
            .windows(2)
            .any(|pair| pair[0] == "FOR" && pair[1] == "SHARE")
            || words
                .windows(3)
                .any(|triple| triple[0] == "FOR" && triple[1] == "KEY" && triple[2] == "SHARE"))
    {
        anyhow::bail!("FOR SHARE and FOR KEY SHARE lock rows. Remove the locking clause.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(sql: &str, database_type: DatabaseType) -> bool {
        check(sql, database_type).is_ok()
    }

    #[test]
    fn reading_statements_are_allowed_in_each_dialect() {
        for database_type in [
            DatabaseType::Kyuubi,
            DatabaseType::Postgres,
            DatabaseType::Trino,
        ] {
            for sql in [
                "SELECT 1",
                "  -- note\n select * from t where a = 'delete'",
                "(SELECT 1) UNION (SELECT 2)",
                "WITH x AS (SELECT 1) SELECT * FROM x",
                "VALUES (1), (2)",
                "SHOW TABLES",
                "SHOW CREATE TABLE t",
                "DESCRIBE t",
                "desc t",
                "EXPLAIN SELECT * FROM t",
                "EXPLAIN ANALYZE VERBOSE SELECT 1",
                "EXPLAIN (ANALYZE, FORMAT JSON) WITH x AS (SELECT 1) SELECT * FROM x",
                "EXPLAIN EXTENDED SELECT 1",
                "EXPLAIN (SELECT 1)",
                "USE analytics",
                "SET search_path = public",
                "RESET search_path",
                "SELECT 1; SELECT 2;",
                "",
                "-- only a comment",
                "SELECT created, updated_at FROM t",
                "SELECT \"update\", \"Delete\" FROM t",
            ] {
                assert!(allowed(sql, database_type), "{database_type:?}: {sql}");
            }
        }
    }

    #[test]
    fn words_that_only_start_a_statement_are_names_in_a_query() {
        for database_type in [
            DatabaseType::Kyuubi,
            DatabaseType::Postgres,
            DatabaseType::Trino,
        ] {
            for sql in [
                "SELECT count(*) copy FROM t",
                "WITH call AS (SELECT 1 AS drop) SELECT call.drop FROM call",
                "SELECT truncate(1.5), t.create, t.grant FROM t",
                "EXPLAIN SELECT 1 AS copy",
            ] {
                assert!(allowed(sql, database_type), "{database_type:?}: {sql}");
                assert!(check_auto_run(sql, database_type).is_ok(), "{sql}");
            }
            for sql in [
                "BEGIN DROP TABLE t; END",
                "BEGIN TRUNCATE TABLE t",
                "EXPLAIN (DROP TABLE t)",
                "EXPLAIN DROP TABLE t",
                "SELECT 1 AS copy; DROP TABLE t",
                "WITH d AS (SELECT 1 AS copy) INSERT INTO t SELECT * FROM d",
                "WITH d AS (SELECT 1) DELETE FROM t",
                "WITH d AS (SELECT 1) UPDATE t SET a = 1",
                "WITH d AS (SELECT 1) MERGE INTO t USING d ON true",
            ] {
                assert!(!allowed(sql, database_type), "{database_type:?}: {sql}");
                assert!(check_auto_run(sql, database_type).is_err(), "{sql}");
            }
        }
    }

    #[test]
    fn a_new_session_allows_backslashes_and_keeps_the_other_rules() {
        let postgres = DatabaseType::Postgres;
        for sql in [
            r"SELECT * FROM t WHERE a LIKE 'x\_y%'",
            r"SELECT '\x00'::bytea",
            r"SELECT split_part(a, '\', 1) FROM t",
        ] {
            assert!(check_auto_run(sql, postgres).is_err(), "{sql}");
            assert_eq!(check_new_session(sql, postgres), Ok(()), "{sql}");
        }
        for sql in [
            // With standard strings, the first string ends before the comma.
            r"SELECT 'x\', set_config('a', 'b', false)",
            r"SELECT 'x\'; DROP TABLE t",
            r"SELECT name'\', 1",
            "COMMIT",
            "SET standard_conforming_strings = off",
            "SELECT 1 FOR SHARE",
        ] {
            assert!(check_new_session(sql, postgres).is_err(), "{sql}");
        }
    }

    #[test]
    fn a_continued_postgres_string_cannot_hide_a_call() {
        let postgres = DatabaseType::Postgres;
        for sql in [
            "SELECT E''\n'\\' || ', set_config($$a$$, $$b$$, false) --'",
            "SELECT E'' -- note\n'\\' || ', set_config($$a$$, $$b$$, false) --'",
            "SELECT E''\n''\n'\\' || ', set_config($$a$$, $$b$$, false) --'",
            "SELECT e'x'\r'\\' || ', set_config($$a$$, $$b$$, false) --'",
        ] {
            assert!(!allowed(sql, postgres), "{sql}");
            assert!(check_auto_run(sql, postgres).is_err(), "{sql}");
            assert!(check_new_session(sql, postgres).is_err(), "{sql}");
        }
        for sql in [
            "SELECT 'a'\n'b'",
            "SELECT E'\\n', 'x\\y'",
            "SELECT 'x\\y' || 'z\\'",
        ] {
            assert!(allowed(sql, postgres), "{sql}");
            assert_eq!(check_new_session(sql, postgres), Ok(()), "{sql}");
        }
    }

    #[test]
    fn a_new_session_gives_the_reason_without_settings_advice() {
        for (sql, reason) in [
            (
                "drop table t",
                "The connection is read-only. Qrow cannot confirm that DROP only reads data.",
            ),
            (
                "WITH d AS (delete from t) SELECT 1",
                "The connection is read-only, and DELETE can change data or settings.",
            ),
            (
                "EXPLAIN ANALYZE SELECT 1",
                "EXPLAIN ANALYZE runs its statement. Use EXPLAIN without ANALYZE.",
            ),
        ] {
            assert_eq!(
                check_new_session(sql, DatabaseType::Postgres),
                Err(reason.into())
            );
        }
    }

    #[test]
    fn compact_date_literals_keep_statement_boundaries() {
        for dialect in [
            DatabaseType::Kyuubi,
            DatabaseType::Postgres,
            DatabaseType::Trino,
        ] {
            let sql = "SELECT as_of FROM costs WHERE as_of >= date'2026-11-01' ORDER BY as_of;";
            assert!(allowed(sql, dialect));
            assert!(check_auto_run("SELECT DaTe'2026-11-01'", dialect).is_ok());
            assert!(!allowed(&format!("{sql} DELETE FROM costs"), dialect));
            assert!(!allowed(
                r"SELECT date'2026-11-01\'; DELETE FROM costs; -- '",
                dialect
            ));
            assert!(!allowed("SELECT otherdate'2026-11-01'", dialect));
        }
    }

    #[test]
    fn transaction_control_is_allowed_without_read_write() {
        let postgres = DatabaseType::Postgres;
        for sql in [
            "BEGIN",
            "START TRANSACTION",
            "START TRANSACTION ISOLATION LEVEL SERIALIZABLE",
            "COMMIT",
            "ROLLBACK",
            "END",
            "SAVEPOINT a",
            "RELEASE a",
        ] {
            assert!(allowed(sql, postgres), "{sql}");
        }
        for sql in [
            "BEGIN READ WRITE",
            "START TRANSACTION ISOLATION LEVEL SERIALIZABLE, READ /* x */ WRITE",
            "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
            "SET TRANSACTION READ WRITE",
            "START something",
        ] {
            assert!(!allowed(sql, postgres), "{sql}");
        }
    }

    #[test]
    fn statements_that_write_are_blocked() {
        for database_type in [
            DatabaseType::Kyuubi,
            DatabaseType::Postgres,
            DatabaseType::Trino,
        ] {
            for sql in [
                "INSERT INTO t VALUES (1)",
                "update t set a = 1",
                "DELETE FROM t",
                "MERGE INTO t USING s ON true WHEN MATCHED THEN DELETE",
                "CREATE TABLE t (a int)",
                "DROP TABLE t",
                "ALTER TABLE t ADD COLUMN b int",
                "TRUNCATE t",
                "GRANT SELECT ON t TO r",
                "VACUUM t",
                "ANALYZE t",
                "CALL p()",
                "COPY t FROM '/tmp/x'",
                "REFRESH MATERIALIZED VIEW v",
                "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
                "SELECT * INTO new_table FROM t",
                "SELECT * FROM t FOR UPDATE",
                "EXPLAIN ANALYZE DELETE FROM t",
                "EXPLAIN (ANALYZE) INSERT INTO t VALUES (1)",
                "EXPLAIN ANALYZE REFRESH MATERIALIZED VIEW c.s.mv",
                "EXPLAIN (TYPE IO) VACUUM t",
                "EXPLAIN ANALYZE VERBOSE OPTIMIZE t",
                "FROM s INSERT OVERWRITE TABLE t SELECT *",
                "SELECT 1; DELETE FROM t",
                "\"quoted\" stuff",
                "(DELETE FROM t)",
            ] {
                assert!(!allowed(sql, database_type), "{database_type:?}: {sql}");
            }
        }
    }

    #[test]
    fn sql_cannot_turn_off_the_postgres_setting() {
        let postgres = DatabaseType::Postgres;
        for sql in [
            "SET default_transaction_read_only = off",
            "SET LOCAL transaction_read_only TO off",
            "RESET default_transaction_read_only",
            "RESET ALL",
            "SELECT set_config('search_path', 'x', false)",
            "SELECT pg_catalog.set_config('default_transaction_read_only', 'off', false)",
            "SET \"default_transaction_read_only\" = off",
            "SELECT pg_catalog.\"set_config\"('default_transaction_read_only', 'off', false)",
            "SELECT \"SET_CONFIG\"('x', 'y', false)",
            "SELECT U&\"set\\005fconfig\"('default_transaction_read_only', 'off', false)",
            "SET U&\"default\\005ftransaction_read_only\" = off",
        ] {
            assert!(!allowed(sql, postgres), "{sql}");
        }
        assert!(allowed("RESET ALL", DatabaseType::Kyuubi));
        assert!(allowed("SHOW default_transaction_read_only", postgres));
        assert!(allowed(
            "SELECT current_setting('default_transaction_read_only')",
            postgres
        ));
    }

    #[test]
    fn sql_that_the_server_can_split_differently_is_blocked() {
        let postgres = DatabaseType::Postgres;
        for (sql, database_type) in [
            ("SELECT * FROM t WHERE a = '${x}'", DatabaseType::Kyuubi),
            ("WITH x AS (SELECT 1) ${command}", DatabaseType::Kyuubi),
            (
                "SELECT name'\\', set_config($$default_transaction_read_only$$, $$off$$, false), name'x'",
                postgres,
            ),
            (
                "SELECT 1 AS a$x$, set_config($q$x$q$, $q$y$q$, false) AS b$x$",
                postgres,
            ),
            ("SELECT r'\\', 1 FROM t --'", DatabaseType::Kyuubi),
            ("SELECT X'0f'", DatabaseType::Trino),
            (
                "EXPLAIN ANALYZE /* /* */ INSERT INTO t VALUES (1) /* */",
                DatabaseType::Trino,
            ),
            ("SET standard_conforming_strings = off", postgres),
            (
                "EXPLAIN ANALYZE -- note\rINSERT INTO t VALUES (1)",
                DatabaseType::Trino,
            ),
            ("SELECT 1 -- x\r, set_config('a', 'b', false)", postgres),
            (
                "SELECT 1 AS a\u{301}$q$, set_config('x', 'y', false) AS b\u{301}$q$",
                postgres,
            ),
            ("SELECT 1 AS \u{301}'x'", postgres),
        ] {
            assert!(!allowed(sql, database_type), "{database_type:?}: {sql}");
        }
        for (sql, database_type) in [
            ("SELECT E'it\\'s', 'a''b'", postgres),
            ("SELECT * FROM t WHERE a = 'b' AND c = $1", postgres),
            ("SELECT $$x$$, $tag$y$tag$", postgres),
            ("SELECT 1 /* outer /* inner */ still */", postgres),
            ("SELECT 1 /* a */ /* b */", DatabaseType::Trino),
            ("SELECT 'x' || 'y', 1", DatabaseType::Kyuubi),
            ("SELECT '$5'", DatabaseType::Kyuubi),
            ("SHOW standard_conforming_strings", postgres),
            ("SELECT 1 -- note\r\nFROM t", postgres),
        ] {
            assert!(allowed(sql, database_type), "{database_type:?}: {sql}");
        }
    }

    #[test]
    fn unfinished_sql_does_not_panic() {
        for database_type in [
            DatabaseType::Kyuubi,
            DatabaseType::Postgres,
            DatabaseType::Trino,
        ] {
            for sql in [
                "SELECT \"é",
                "SELECT `é",
                "SELECT 'é",
                "SELECT U&\"é",
                "EXPLAIN (",
                "(",
            ] {
                let _ = check(sql, database_type);
            }
        }
        assert!(allowed("SELECT \"é", DatabaseType::Postgres));
    }

    #[test]
    fn the_message_names_the_keyword() {
        let error = check("drop table t", DatabaseType::Trino).unwrap_err();
        assert_eq!(
            error.to_string(),
            "The connection is read-only. Qrow cannot confirm that DROP only reads data. \
             Turn off Read-only in Connection Settings to run it."
        );
        let error =
            check("WITH d AS (delete from t) SELECT 1", DatabaseType::Postgres).unwrap_err();
        assert_eq!(
            error.to_string(),
            "The connection is read-only, and DELETE can change data or settings. \
             Turn off Read-only in Connection Settings to run it."
        );
    }

    #[test]
    fn auto_run_check_rejects_transaction_session_and_explain_analyze() {
        for database_type in [
            DatabaseType::Kyuubi,
            DatabaseType::Postgres,
            DatabaseType::Trino,
        ] {
            for sql in [
                "SELECT 1",
                "WITH x AS (SELECT 1) SELECT * FROM x",
                "VALUES (1)",
                "SHOW TABLES",
                "DESCRIBE t",
                "EXPLAIN SELECT 1",
                "EXPLAIN (FORMAT JSON) SELECT 1",
            ] {
                assert!(
                    check_auto_run(sql, database_type).is_ok(),
                    "{database_type:?} should allow auto-run: {sql}"
                );
            }
            for sql in [
                "COMMIT",
                "ROLLBACK",
                "BEGIN",
                "START TRANSACTION",
                "END",
                "ABORT",
                "SAVEPOINT a",
                "RELEASE a",
                "SET search_path = public",
                "RESET search_path",
                "USE analytics",
                "EXPLAIN ANALYZE SELECT 1",
                "EXPLAIN (ANALYZE, FORMAT JSON) SELECT 1",
                "EXPLAIN ANALYSE SELECT 1",
                "DELETE FROM t",
                "INSERT INTO t VALUES (1)",
                "SELECT 1; COMMIT;",
                "SELECT * FROM t FOR SHARE",
                "SELECT * FROM t FOR KEY SHARE",
                "EXPLAIN (\"analyze\" true) SELECT 1",
                "EXPLAIN (\"ANALYSE\") SELECT 1",
            ] {
                assert!(
                    check_auto_run(sql, database_type).is_err(),
                    "{database_type:?} should reject auto-run: {sql}"
                );
            }
        }
        // F1: Postgres backslash inside non-E string literal (standard_conforming_strings=off risk).
        assert!(
            check_auto_run(
                "SELECT 'x\\' -- '; DROP TABLE t; --'",
                DatabaseType::Postgres
            )
            .is_err()
        );
        assert!(check_auto_run("SELECT E'it\\'s'", DatabaseType::Postgres).is_ok());
        // F2: Spark TRANSFORM / MAP / REDUCE USING and reflect/java_method.
        for sql in [
            "SELECT TRANSFORM(a) USING 'sh -c id' AS (b) FROM t",
            "FROM t MAP a USING 'cat'",
            "FROM t REDUCE a USING 'cat'",
        ] {
            assert!(check(sql, DatabaseType::Kyuubi).is_err(), "{sql}");
            assert!(check_auto_run(sql, DatabaseType::Kyuubi).is_err(), "{sql}");
        }
        for sql in [
            "SELECT reflect('java.lang.Runtime', 'getRuntime')",
            "SELECT `reflect`('java.lang.Runtime', 'getRuntime')",
            "SELECT \"reflect\"('java.lang.Runtime', 'getRuntime')",
            "SELECT try_reflect('java.lang.Runtime', 'getRuntime')",
            "SELECT java_method('java.lang.Runtime', 'getRuntime')",
            "SELECT IDENTIFIER('ref' || 'lect')('java.lang.Runtime', 'getRuntime')",
            "DESCRIBE IDENTIFIER('my_table')",
        ] {
            assert!(check_auto_run(sql, DatabaseType::Kyuubi).is_err(), "{sql}");
        }
        // JOIN ... USING (including with map()), array TRANSFORM(), and identifier aliases stay allowed.
        for sql in [
            "SELECT * FROM a JOIN b USING (id)",
            "SELECT map('id', id) FROM a JOIN b USING (id)",
            "SELECT TRANSFORM(arr, x -> x + 1) FROM t",
            "SELECT 1 AS `identifier`, 'reflect' AS label",
        ] {
            assert!(check(sql, DatabaseType::Kyuubi).is_ok(), "{sql}");
            assert!(check_auto_run(sql, DatabaseType::Kyuubi).is_ok(), "{sql}");
        }
    }
}
