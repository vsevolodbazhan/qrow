//! Go to Definition on names of the SQL editor.

use super::super::*;
use super::{KYUUBI, NOW, catalog};
use std::collections::BTreeMap;

/// The definition at the `|` in `sql`, with the default schema `avia`, and
/// the SQL without the mark.
fn at(sql: &str, database_type: DatabaseType) -> (String, Option<Definition>) {
    let offset = sql.find('|').expect("a cursor mark");
    let text = sql.replacen('|', "", 1);
    let catalog = catalog(NOW);
    let found = definition(&text, offset, database_type, Some(&catalog), "avia");
    (text, found)
}

/// The targets at the `|` in `sql`.
fn targets(sql: &str) -> Vec<Target> {
    at(sql, KYUUBI)
        .1
        .map(|found| {
            found
                .choices
                .into_iter()
                .map(|choice| choice.target)
                .collect()
        })
        .unwrap_or_default()
}

fn schema(schema: &str) -> Target {
    Target::Schema {
        schema: schema.into(),
        cached: true,
    }
}

fn relation(schema: &str, relation: &str, cached: bool) -> Target {
    Target::Relation {
        schema: schema.into(),
        relation: relation.into(),
        cached,
    }
}

fn column(relation: &str, column: &str, cached: bool) -> Target {
    Target::Column {
        schema: "avia".into(),
        relation: relation.into(),
        column: column.into(),
        cached,
    }
}

/// The range of the `nth` (from 0) whole-word `needle` in `text`.
fn word(text: &str, needle: &str, nth: usize) -> Range<usize> {
    let mut found = text.match_indices(needle).filter(|(start, _)| {
        let before = text[..*start].chars().next_back();
        let after = text[start + needle.len()..].chars().next();
        let boundary = |c: Option<char>| !c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        boundary(before) && boundary(after)
    });
    let (start, _) = found.nth(nth).expect("the word");
    start..start + needle.len()
}

fn local(kind: LocalKind, name: &str, owner: Option<&str>, range: Range<usize>) -> Target {
    Target::Local {
        kind,
        name: name.into(),
        owner: owner.map(Into::into),
        range,
    }
}

#[test]
fn each_part_of_a_dotted_name_has_its_own_definition() {
    let sql = "SELECT avia.bookings.amount FROM avia.bookings";
    assert_eq!(
        targets("SELECT av|ia.bookings.amount FROM avia.bookings"),
        [schema("avia")]
    );
    assert_eq!(
        targets("SELECT avia.book|ings.amount FROM avia.bookings"),
        [relation("avia", "bookings", true)]
    );
    assert_eq!(
        targets("SELECT avia.bookings.am|ount FROM avia.bookings"),
        [column("bookings", "amount", true)]
    );
    // The origin is the part at the cursor.
    let (text, found) = at("SELECT avia.book|ings.amount FROM avia.bookings", KYUUBI);
    let found = found.unwrap();
    assert_eq!(text, sql);
    assert_eq!(found.origin, word(sql, "bookings", 0));
    assert_eq!(found.name, "bookings");
}

#[test]
fn a_relation_after_from_and_its_schema() {
    assert_eq!(targets("SELECT * FROM av|ia.bookings"), [schema("avia")]);
    assert_eq!(
        targets("SELECT * FROM avia.book|ings"),
        [relation("avia", "bookings", true)]
    );
    // The default schema, and the end of the name.
    assert_eq!(
        targets("SELECT * FROM bookings|"),
        [relation("avia", "bookings", true)]
    );
    assert_eq!(
        targets("SELECT * FROM avia.bookings b JOIN finance.pay|ments p ON true"),
        [Target::Relation {
            schema: "finance".into(),
            relation: "payments".into(),
            cached: true,
        }]
    );
    // A table that the catalog does not have keeps its name.
    assert_eq!(
        targets("SELECT * FROM avia.unkn|own"),
        [relation("avia", "unknown", false)]
    );
}

#[test]
fn an_alias_and_its_column() {
    assert_eq!(
        targets("SELECT b.sta|tus FROM avia.bookings b"),
        [column("bookings", "status", true)]
    );
    assert_eq!(
        targets("SELECT |b.status FROM avia.bookings b"),
        [relation("avia", "bookings", true)]
    );
    // A table name without an alias qualifies its columns too.
    assert_eq!(
        targets("SELECT bookings.amo|unt FROM bookings"),
        [column("bookings", "amount", true)]
    );
    // A column that the table does not have has no definition.
    assert_eq!(targets("SELECT b.miss|ing FROM avia.bookings b"), []);
}

#[test]
fn an_unqualified_column_has_each_source_that_has_it() {
    let sql = "SELECT sta|tus FROM avia.bookings b JOIN avia.flight_events e ON true";
    let (_, found) = at(sql, KYUUBI);
    let found = found.unwrap();
    assert_eq!(
        found.choices,
        [
            Choice {
                via: Some("b".into()),
                target: column("bookings", "status", true),
            },
            Choice {
                via: Some("e".into()),
                target: column("flight_events", "status", true),
            },
        ]
    );
    assert_eq!(
        targets("SELECT amo|unt FROM avia.bookings b JOIN avia.flight_events e ON true"),
        [column("bookings", "amount", true)]
    );
    assert_eq!(
        targets(
            "SELECT * FROM avia.bookings b JOIN avia.flight_events e ON e.booking_id = b.booking_id WHERE station|_code = 'BKK'"
        ),
        [column("flight_events", "station_code", true)]
    );
}

#[test]
fn a_column_of_the_only_table_without_cached_columns_names_its_table() {
    assert_eq!(
        targets("SELECT ru|le FROM avia.fare_rules"),
        [column("fare_rules", "rule", false)]
    );
    assert_eq!(
        targets("SELECT f.ru|le FROM avia.fare_rules f"),
        [column("fare_rules", "rule", false)]
    );
}

#[test]
fn a_cte_name_and_its_columns_go_to_their_declaration() {
    let sql = "WITH recent AS (SELECT booking_id, amount AS total FROM avia.bookings) \
               SELECT r.total, r.booking_id FROM recent r";
    let cte = |text: &str| local(LocalKind::Cte, "recent", None, word(text, "recent", 0));
    let mark = |needle: &str, nth: usize| {
        let at = word(sql, needle, nth).start + 1;
        format!("{}|{}", &sql[..at], &sql[at..])
    };
    assert_eq!(targets(&mark("recent", 1)), [cte(sql)]);
    assert_eq!(targets(&mark("r", 1)), [cte(sql)]);
    assert_eq!(
        targets(&mark("total", 1)),
        [local(
            LocalKind::Column,
            "total",
            Some("recent"),
            word(sql, "total", 0)
        )]
    );
    assert_eq!(
        targets(&mark("booking_id", 1)),
        [local(
            LocalKind::Column,
            "booking_id",
            Some("recent"),
            word(sql, "booking_id", 0)
        )]
    );
    // A column in the CTE body is a column of the table there.
    assert_eq!(
        targets(&mark("amount", 0)),
        [column("bookings", "amount", true)]
    );
    // The declaration itself, and an alias after AS, have no definition.
    assert_eq!(targets(&mark("recent", 0)), []);
    assert_eq!(targets(&mark("total", 0)), []);
    // An alias in FROM has no definition.
    assert_eq!(targets(&mark("r", 2)), []);
}

#[test]
fn a_cte_column_through_a_star_is_the_column_of_its_table() {
    assert_eq!(
        targets("WITH all_b AS (SELECT * FROM avia.bookings) SELECT sta|tus FROM all_b"),
        [column("bookings", "status", true)]
    );
    assert_eq!(
        targets("WITH a AS (SELECT b.* FROM avia.bookings b) SELECT a.amo|unt FROM a"),
        [column("bookings", "amount", true)]
    );
}

#[test]
fn an_explicit_cte_column_list_declares_the_columns() {
    let sql = "WITH c (x, y) AS (SELECT 1, 2) SELECT y FROM c";
    let at = sql.rfind('y').unwrap();
    let marked = format!("{}|{}", &sql[..at], &sql[at..]);
    assert_eq!(
        targets(&marked),
        [local(LocalKind::Column, "y", Some("c"), word(sql, "y", 0))]
    );
}

#[test]
fn a_subquery_alias_and_its_columns() {
    let sql = "SELECT s.x FROM (SELECT amount AS x FROM avia.bookings) s";
    assert_eq!(
        targets("SELECT |s.x FROM (SELECT amount AS x FROM avia.bookings) s"),
        [local(LocalKind::Subquery, "s", None, word(sql, "s", 1))]
    );
    assert_eq!(
        targets("SELECT s.|x FROM (SELECT amount AS x FROM avia.bookings) s"),
        [local(LocalKind::Column, "x", Some("s"), word(sql, "x", 1))]
    );
}

#[test]
fn a_correlated_subquery_sees_the_columns_of_the_outer_query() {
    assert_eq!(
        targets(
            "SELECT * FROM avia.bookings b WHERE EXISTS \
             (SELECT 1 FROM avia.flights f WHERE f.id = b.amo|unt)"
        ),
        [column("bookings", "amount", true)]
    );
}

#[test]
fn functions_keywords_and_recursive_ctes_have_no_definition() {
    assert_eq!(targets("SELECT cou|nt(status) FROM avia.bookings"), []);
    assert_eq!(targets("SEL|ECT status FROM avia.bookings"), []);
    assert_eq!(targets("SELECT status FR|OM avia.bookings"), []);
    assert_eq!(targets("SELECT 'sta|tus' FROM avia.bookings"), []);
    assert_eq!(targets("SELECT 1 -- sta|tus"), []);
    assert_eq!(
        targets("WITH RECURSIVE r AS (SELECT * FROM r) SELECT z|z FROM r"),
        []
    );
}

#[test]
fn quoted_names_and_postgres_letter_case() {
    assert_eq!(
        targets("SELECT * FROM avia.`Mixed |Case`"),
        [relation("avia", "Mixed Case", true)]
    );
    let (_, found) = at(
        "SELECT B.STA|TUS FROM AVIA.BOOKINGS B",
        DatabaseType::Postgres,
    );
    assert_eq!(
        found.unwrap().choices[0].target,
        column("bookings", "status", true)
    );
}

#[test]
fn the_statement_at_the_cursor_is_the_scope() {
    assert_eq!(
        targets("SELECT * FROM avia.flights; SELECT sta|tus FROM avia.bookings"),
        [column("bookings", "status", true)]
    );
}

#[test]
fn blanks_and_comments_around_a_dot_keep_one_dotted_name() {
    assert_eq!(
        targets("SELECT b . sta|tus FROM avia.bookings b JOIN avia.flight_events e ON true"),
        [column("bookings", "status", true)]
    );
    assert_eq!(
        targets("SELECT b /* x */.sta|tus FROM avia.bookings b JOIN avia.flight_events e ON true"),
        [column("bookings", "status", true)]
    );
}

#[test]
fn an_explicit_cte_column_list_hides_the_names_of_the_body() {
    assert_eq!(
        targets("WITH c (x) AS (SELECT amount FROM avia.bookings) SELECT c.amo|unt FROM c"),
        []
    );
    // Postgres keeps the names of the columns after a shorter list.
    let sql = "WITH c (x) AS (SELECT amount, status FROM avia.bookings) SELECT c.status FROM c";
    let at = sql.rfind("status").unwrap() + 1;
    let (_, found) =
        super::super::definition(sql, at, DatabaseType::Postgres, Some(&catalog(NOW)), "avia")
            .map_or((String::new(), None), |found| (String::new(), Some(found)));
    assert_eq!(
        found.unwrap().choices[0].target,
        local(
            LocalKind::Column,
            "status",
            Some("c"),
            word(sql, "status", 0)
        )
    );
}

#[test]
fn postgres_compares_quoted_names_exactly() {
    let (_, found) = at(
        "SELECT b.\"STA|TUS\" FROM avia.bookings b",
        DatabaseType::Postgres,
    );
    assert_eq!(found, None);
}

#[test]
fn a_correlated_column_belongs_to_the_nearest_query_that_has_it() {
    assert_eq!(
        targets(
            "SELECT * FROM avia.bookings b WHERE EXISTS (SELECT 1 FROM avia.flight_events e \
             WHERE EXISTS (SELECT 1 WHERE sta|tus = 'x'))"
        ),
        [column("flight_events", "status", true)]
    );
}

#[test]
fn an_insert_target_with_a_column_list_is_a_relation() {
    assert_eq!(
        targets("INSERT INTO avia.book|ings (booking_id) VALUES (1)"),
        [relation("avia", "bookings", true)]
    );
}

#[test]
fn a_derived_table_of_a_nearer_query_wins_over_a_farther_table() {
    let sql = "WITH b AS (SELECT 1 AS status) SELECT * FROM b WHERE EXISTS \
               (SELECT * FROM (SELECT 2 AS status) s WHERE EXISTS (SELECT status))";
    let at = sql.rfind("status").unwrap() + 1;
    let marked = format!("{}|{}", &sql[..at], &sql[at..]);
    assert_eq!(
        targets(&marked),
        [local(
            LocalKind::Column,
            "status",
            Some("s"),
            word(sql, "status", 1)
        )]
    );
}

#[test]
fn the_qualifier_of_a_star_is_its_table_and_schema() {
    assert_eq!(
        targets("SELECT |b.* FROM avia.bookings b"),
        [relation("avia", "bookings", true)]
    );
    assert_eq!(
        targets("SELECT avia.book|ings.* FROM avia.bookings"),
        [relation("avia", "bookings", true)]
    );
    assert_eq!(
        targets("SELECT av|ia.bookings.* FROM avia.bookings"),
        [schema("avia")]
    );
}

#[test]
fn an_alias_without_as_is_not_a_reference() {
    assert_eq!(targets("SELECT amount sta|tus FROM avia.bookings"), []);
    assert_eq!(targets("SELECT count(*) sta|tus FROM avia.bookings"), []);
    assert_eq!(targets("SELECT 1 sta|tus FROM avia.bookings"), []);
    // Words that an expression follows keep the column.
    assert_eq!(
        targets("SELECT DISTINCT sta|tus FROM avia.bookings"),
        [column("bookings", "status", true)]
    );
    assert_eq!(
        targets("SELECT * FROM avia.bookings ORDER BY sta|tus"),
        [column("bookings", "status", true)]
    );
}

#[test]
fn a_nearer_table_alias_shadows_a_farther_derived_table() {
    assert_eq!(
        targets(
            "SELECT * FROM (SELECT 1 AS status) x WHERE EXISTS (SELECT 1 FROM avia.bookings x \
             WHERE EXISTS (SELECT x.sta|tus))"
        ),
        [column("bookings", "status", true)]
    );
}

#[test]
fn from_in_an_expression_is_not_a_from_clause() {
    assert_eq!(
        targets("SELECT * FROM avia.bookings WHERE amount IS DISTINCT FROM booking|_id"),
        [column("bookings", "booking_id", true)]
    );
    assert_eq!(
        targets("SELECT EXTRACT(YEAR FROM amo|unt) FROM avia.bookings"),
        [column("bookings", "amount", true)]
    );
    // A subquery in FROM still names a table.
    assert_eq!(
        targets("SELECT * FROM (SELECT * FROM avia.book|ings) b"),
        [relation("avia", "bookings", true)]
    );
}

#[test]
fn a_table_without_cached_columns_keeps_the_column_out_of_outer_queries() {
    assert_eq!(
        targets("SELECT * FROM avia.bookings WHERE EXISTS (SELECT sta|tus FROM avia.fare_rules)"),
        [column("fare_rules", "status", false)]
    );
}

#[test]
fn a_qualified_star_follows_the_alias_and_the_schema() {
    assert_eq!(
        targets(
            "WITH c AS (SELECT bookings.* FROM avia.bookings b JOIN avia.flight_events bookings \
             ON true) SELECT c.station|_code FROM c"
        ),
        [column("flight_events", "station_code", true)]
    );
    assert_eq!(
        targets(
            "WITH c AS (SELECT bookings.* FROM avia.bookings b JOIN avia.flight_events bookings \
             ON true) SELECT c.amo|unt FROM c"
        ),
        []
    );
    assert_eq!(
        targets("WITH c AS (SELECT avia.bookings.* FROM avia.bookings) SELECT c.amo|unt FROM c"),
        [column("bookings", "amount", true)]
    );
}

#[test]
fn an_enclosing_table_without_cached_columns_stops_the_search() {
    assert_eq!(
        targets(
            "SELECT * FROM avia.bookings WHERE EXISTS (SELECT 1 FROM avia.fare_rules \
             WHERE EXISTS (SELECT sta|tus))"
        ),
        []
    );
}

#[test]
fn every_name_with_a_definition_in_the_text() {
    let sql = "SELECT b.status, count(*) AS n FROM avia.bookings b; SELECT 1";
    let catalog = catalog(NOW);
    let origins: Vec<&str> = definitions(sql, KYUUBI, Some(&catalog), "avia")
        .iter()
        .map(|definition| &sql[definition.origin.clone()])
        .collect();
    // Not the function, the alias after AS, or the alias in FROM.
    assert_eq!(origins, ["b", "status", "avia", "bookings"]);
}

#[test]
fn typed_literals_and_cast_types_have_no_definition() {
    // A table without cached columns would otherwise treat any bare word as one
    // of its columns.
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE pdate = da|te'2026-12-05'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE pdate = DA|TE '2026-12-05'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE pdate = da|te /* c */ '2026-12-05'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE ts = time|stamp'2026-12-05 00:00:00'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE ts = TIME|STAMP WITH TIME ZONE '2026-12-05'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE ts = TIMESTAMP WITH TI|ME ZONE '2026-12-05'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE ts = TIMESTAMP WITH TIME ZO|NE '2026-12-05'"),
        []
    );
    assert_eq!(
        targets(
            "SELECT * FROM avia.fare_rules WHERE ts = TIME|STAMP WITHOUT TIME ZONE '2026-12-05'"
        ),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE x = DOU|BLE PRECISION '1.5'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE x = CHARA|CTER VARYING 'abc'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE x = CH|AR VARYING 'abc'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE x = CHAR VAR|YING 'abc'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE x = NCH|AR VARYING 'abc'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE x = NATI|ONAL CHAR 'abc'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE x = NATIONAL CH|AR 'abc'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE x = NATI|ONAL CHARACTER VARYING 'abc'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE x = NATIONAL CHARA|CTER VARYING 'abc'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE x = NATIONAL CHARACTER VAR|YING 'abc'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE x = B|IT VARYING '0101'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE raw = |X'deadbeef' AND pat = r'abc'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE raw = X'deadbeef' AND pat = |r'abc'"),
        []
    );
    // Schema-qualified typed literals and `::` casts.
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE pdate = pg|_catalog.date '2026-12-05'"),
        []
    );
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE pdate = pg_catalog.da|te '2026-12-05'"),
        []
    );
    assert_eq!(targets("SELECT pdate::da|te FROM avia.fare_rules"), []);
    assert_eq!(
        targets("SELECT pdate::pg|_catalog.date FROM avia.fare_rules"),
        []
    );
    assert_eq!(
        targets("SELECT pdate::pg_catalog.da|te FROM avia.fare_rules"),
        []
    );
    assert_eq!(
        targets("SELECT CAST(ts AS TIMESTAMP WITH TI|ME ZONE) FROM avia.fare_rules"),
        []
    );
    // Interval field qualifiers (`YEAR TO MONTH`, `DAY(2) TO SECOND`).
    assert_eq!(
        targets("SELECT INTERVAL '1-2' YE|AR TO MONTH FROM avia.fare_rules"),
        []
    );
    assert_eq!(
        targets("SELECT INTERVAL '1-2' YEAR TO MON|TH FROM avia.fare_rules"),
        []
    );
    assert_eq!(
        targets("SELECT INTERVAL '1 02:03:04' DAY(2) TO SEC|OND FROM avia.fare_rules"),
        []
    );
    assert_eq!(
        targets("SELECT CAST(x AS INTERVAL YE|AR TO MONTH) FROM avia.fare_rules"),
        []
    );
    assert_eq!(
        targets("SELECT CAST(x AS INTERVAL YEAR TO MON|TH) FROM avia.fare_rules"),
        []
    );
    assert_eq!(
        targets("SELECT CAST(x AS INTERVAL YE|AR) FROM avia.fare_rules"),
        []
    );
    assert_eq!(targets("SELECT x::interval ye|ar FROM avia.fare_rules"), []);
    // Real columns after `SIMILAR TO` or inside `INTERVAL col DAY` still resolve.
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE name SIMILAR TO mon|th"),
        [column("fare_rules", "month", false)]
    );
    assert_eq!(
        targets("SELECT INTERVAL d|ay DAY FROM avia.fare_rules"),
        [column("fare_rules", "day", false)]
    );
    // Postgres dollar-quoted typed literals and `E'...'` (both standalone and
    // after simple, schema-qualified, and multiword types).
    assert_eq!(
        at(
            "SELECT * FROM avia.fare_rules WHERE pdate = da|te $$2026-12-05$$",
            DatabaseType::Postgres,
        )
        .1,
        None
    );
    assert_eq!(
        at(
            "SELECT * FROM avia.fare_rules WHERE raw = |E'hello\\n'",
            DatabaseType::Postgres,
        )
        .1,
        None
    );
    assert_eq!(
        at(
            "SELECT * FROM avia.fare_rules WHERE pdate = DA|TE E'2026-12-05'",
            DatabaseType::Postgres,
        )
        .1,
        None
    );
    assert_eq!(
        at(
            "SELECT * FROM avia.fare_rules WHERE pdate = pg|_catalog.date E'2026-12-05'",
            DatabaseType::Postgres,
        )
        .1,
        None
    );
    assert_eq!(
        at(
            "SELECT * FROM avia.fare_rules WHERE pdate = pg_catalog.da|te E'2026-12-05'",
            DatabaseType::Postgres,
        )
        .1,
        None
    );
    assert_eq!(
        at(
            "SELECT * FROM avia.fare_rules WHERE ts = TIME|STAMP WITH TIME ZONE E'2026-12-05'",
            DatabaseType::Postgres,
        )
        .1,
        None
    );
    assert_eq!(
        at(
            "SELECT * FROM avia.fare_rules WHERE x = NATI|ONAL CHARACTER VARYING E'abc'",
            DatabaseType::Postgres,
        )
        .1,
        None
    );
    // Real columns around typed literals and casts still resolve.
    assert_eq!(
        targets("SELECT * FROM avia.fare_rules WHERE pda|te = date'2026-12-05'"),
        [column("fare_rules", "pdate", false)]
    );
    assert_eq!(
        targets("SELECT pda|te::date FROM avia.fare_rules"),
        [column("fare_rules", "pdate", false)]
    );
    // Even when the table has a column literally named `date`, the literal's
    // `date` is skipped while the column reference still resolves.
    let mut with_date = catalog(NOW);
    with_date.apply_columns(
        "avia",
        Some("fare_rules"),
        BTreeMap::from([(
            "fare_rules".into(),
            vec![
                CatalogColumn {
                    name: "date".into(),
                    data_type: "DATE".into(),
                    comment: None,
                },
                CatalogColumn {
                    name: "pdate".into(),
                    data_type: "DATE".into(),
                    comment: None,
                },
            ],
        )]),
        NOW,
    );
    let sql = "SELECT * FROM avia.fare_rules WHERE date = date'2026-12-05' AND pdate = '2026-12-05'::date";
    let origins: Vec<&str> = definitions(sql, KYUUBI, Some(&with_date), "avia")
        .iter()
        .map(|definition| &sql[definition.origin.clone()])
        .collect();
    assert_eq!(origins, ["avia", "fare_rules", "date", "pdate"]);
}
