//! Go to Definition: what a name at the cursor of the SQL editor refers to.
//!
//! [`super::definition`] reads the dotted name at the cursor, takes the part
//! of the name that the cursor is on, and resolves it with the same scope
//! analysis as the suggestions: to a schema, a table or view, or a column of
//! the cached catalog, or to the place in the SQL where a common table
//! expression, a derived subquery, or one of their columns is declared.

use super::scope::{self, Projection, ScopeAnalysis, SourceRef, VirtualRelation};
use super::{CLAUSE_WORDS, COLUMN_WORDS, RELATION_WORDS, RESERVED, Source, Token, is_sorted_word};
use crate::catalog::{Catalog, Relation, Schema};
use crate::model::DatabaseType;
use crate::sql::{Kind, name_part, tokens_for};
use std::ops::Range;

/// How deep the search for a column follows `*` through nested CTEs and
/// subqueries. A recursive CTE refers to itself, so the search must stop.
const MAX_DEPTH: usize = 16;

/// A place in the SQL text: a CTE, a derived subquery, or one of their
/// columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalKind {
    Cte,
    Subquery,
    Column,
}

/// What a name refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A schema. `cached` tells whether the cached catalog has it.
    Schema { schema: String, cached: bool },
    /// A table or view. `cached` tells whether the cached catalog has it.
    /// Names that the catalog has use the letter case of the catalog.
    Relation {
        schema: String,
        relation: String,
        cached: bool,
    },
    /// A column of a table or view. `cached` tells whether the cached
    /// catalog has the column.
    Column {
        schema: String,
        relation: String,
        column: String,
        cached: bool,
    },
    /// A declaration in the SQL text. `owner` is the CTE or subquery of a
    /// column.
    Local {
        kind: LocalKind,
        name: String,
        owner: Option<String>,
        range: Range<usize>,
    },
}

/// One thing that a name can refer to, with the alias or relation name
/// that the statement gives its source. An unqualified column that more
/// than one source of the statement has gives one choice for each source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub via: Option<String>,
    pub target: Target,
}

/// The definition of the name at the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definition {
    /// The part of the dotted name at the cursor, with its quotes.
    pub origin: Range<usize>,
    /// That part, without quotes.
    pub name: String,
    pub choices: Vec<Choice>,
}

/// One part of a dotted name.
struct Part {
    name: String,
    range: Range<usize>,
}

/// Whether `token` can be a part of a name: an identifier, or a word that is
/// not reserved.
fn name_of(token: &Token<'_>, database_type: DatabaseType) -> Option<String> {
    if !matches!(token.kind, Kind::Plain | Kind::Identifier) {
        return None;
    }
    if token.kind == Kind::Plain && is_sorted_word(token.text, &RESERVED) {
        return None;
    }
    name_part(token.text, token.kind, database_type)
}

/// Whether a name right after `token` is an alias: `token` ends an
/// expression, like a name, a number, a string, or `)`, and is not a word
/// that an expression follows.
fn ends_expression(token: &Token<'_>, database_type: DatabaseType) -> bool {
    if token.is(&COLUMN_WORDS) || token.is(&["INTERVAL", "PARTITION", "RETURNING"]) {
        return false;
    }
    match token.kind {
        Kind::String | Kind::Number => true,
        Kind::Plain => {
            token.text == ")"
                || token.text.starts_with(|c: char| c.is_ascii_digit())
                || name_of(token, database_type).is_some()
        }
        _ => name_of(token, database_type).is_some(),
    }
}

/// Whether the `FROM` at the end of `before` is part of an expression:
/// `IS [NOT] DISTINCT FROM`, or a function call such as
/// `EXTRACT(YEAR FROM day)` or `SUBSTRING(name FROM 2)`.
fn expression_from(before: &[Token<'_>]) -> bool {
    let Some((from, rest)) = before.split_last() else {
        return false;
    };
    if !from.is(&["FROM"]) {
        return false;
    }
    if rest.last().is_some_and(|token| token.is(&["DISTINCT"])) {
        return true;
    }
    // The innermost parenthesis that is open at the `FROM`.
    let mut depth = 0usize;
    for (index, token) in rest.iter().enumerate().rev() {
        if token.kind != Kind::Plain {
            continue;
        }
        match token.text {
            ")" => depth += 1,
            "(" if depth > 0 => depth -= 1,
            "(" => {
                // A subquery starts with SELECT or WITH; a call follows a name.
                let opens_query = rest
                    .get(index + 1)
                    .is_some_and(|first| first.is(&["SELECT", "WITH"]));
                let after_name = index.checked_sub(1).is_some_and(|name| {
                    rest[name].kind == Kind::Plain
                        && rest[name]
                            .text
                            .starts_with(|c: char| c.is_alphabetic() || c == '_')
                        && !rest[name].is(&RESERVED_BEFORE_PAREN)
                });
                return !opens_query && after_name;
            }
            _ => {}
        }
    }
    false
}

/// Whether the last clause before the end of `before` is a FROM clause, at
/// the depth of parentheses of the end, as [`super::clause_is_from`] tells,
/// but without the `FROM` of `IS [NOT] DISTINCT FROM`.
fn clause_is_from(before: &[Token<'_>]) -> bool {
    let mut depth = 0usize;
    for (index, token) in before.iter().enumerate().rev() {
        if token.kind != Kind::Plain {
            continue;
        }
        match token.text {
            ")" => depth += 1,
            "(" if depth == 0 => return false,
            "(" => depth -= 1,
            _ if depth > 0 => {}
            _ if token.is(&["FROM"]) && expression_from(&before[..=index]) => {}
            _ if token.is(&["FROM", "JOIN"]) => return true,
            _ if token.is(&CLAUSE_WORDS) || token.is(&["ON", "USING"]) => return false,
            _ => {}
        }
    }
    false
}

/// Words before a parenthesis that does not start a function call.
const RESERVED_BEFORE_PAREN: [&str; 9] = [
    "FROM", "JOIN", "IN", "EXISTS", "AS", "ON", "WHERE", "AND", "OR",
];

fn is_dot(token: &Token<'_>) -> bool {
    token.kind == Kind::Plain && token.text == "."
}

/// Whether `tokens` starts with a string literal, including a single-letter
/// prefix attached directly to the quote like `E'...'`, `B'...'`, `X'...'`,
/// `N'...'`, or `R'...'`.
fn starts_string_literal(tokens: &[Token<'_>]) -> bool {
    match tokens {
        [first, ..] if first.kind == Kind::String => true,
        [prefix, string, ..]
            if prefix.kind == Kind::Plain
                && string.kind == Kind::String
                && prefix.range.end == string.range.start
                && prefix.is(&["B", "E", "N", "R", "X"]) =>
        {
            true
        }
        _ => false,
    }
}

/// Whether `tokens[first..=last]` is the type or prefix of a literal, like
/// `date'2026-12-05'`, `DATE '2026-12-05'`, `DATE E'2026-12-05'`,
/// `TIMESTAMP WITH TIME ZONE '...'`, `X'ff'`, or `pg_catalog.date '...'`.
fn is_typed_literal(tokens: &[Token<'_>], first: usize, last: usize) -> bool {
    let next = &tokens[last + 1..];
    if starts_string_literal(next) {
        return true;
    }
    if first != last {
        return false;
    }
    let token = &tokens[first];
    let is_string_at = |index: usize| next.get(index..).is_some_and(starts_string_literal);
    let is_word = |index: usize, words: &[&str]| next.get(index).is_some_and(|t| t.is(words));
    (token.is(&["TIMESTAMP", "TIME"])
        && is_word(0, &["WITH", "WITHOUT"])
        && is_word(1, &["TIME"])
        && is_word(2, &["ZONE"])
        && is_string_at(3))
        || (token.is(&["TIME"])
            && first
                .checked_sub(1)
                .is_some_and(|index| tokens[index].is(&["WITH", "WITHOUT"]))
            && is_word(0, &["ZONE"]))
        || (token.is(&["DOUBLE"]) && is_word(0, &["PRECISION"]) && is_string_at(1))
        || (token.is(&["CHAR", "CHARACTER", "NCHAR", "BIT"])
            && is_word(0, &["VARYING"])
            && is_string_at(1))
        || (token.is(&["NATIONAL"])
            && is_word(0, &["CHAR", "CHARACTER"])
            && (is_string_at(1) || (is_word(1, &["VARYING"]) && is_string_at(2))))
}

/// Units of an SQL `INTERVAL` qualifier, like `YEAR TO MONTH` or `DAY TO SECOND`.
const INTERVAL_UNITS: [&str; 6] = ["YEAR", "MONTH", "DAY", "HOUR", "MINUTE", "SECOND"];

/// Whether `tokens[first..=last]` is a unit of an SQL `INTERVAL` qualifier,
/// like `MONTH` in `INTERVAL '1-2' YEAR TO MONTH`, `SECOND` in
/// `INTERVAL '1 02:03:04' DAY(2) TO SECOND`, or `YEAR` in
/// `CAST(x AS INTERVAL YEAR)` / `CAST(x AS INTERVAL YEAR TO MONTH)` /
/// `x::interval year`.
fn is_interval_qualifier(tokens: &[Token<'_>], first: usize, last: usize) -> bool {
    if first != last || !tokens[first].is(&INTERVAL_UNITS) {
        return false;
    }
    let next = &tokens[last + 1..];
    if let Some(interval) = first.checked_sub(1)
        && tokens[interval].is(&["INTERVAL"])
        && ((next.first().is_some_and(|token| token.is(&["TO"]))
            && next.get(1).is_some_and(|token| token.is(&INTERVAL_UNITS)))
            || interval
                .checked_sub(1)
                .is_some_and(|index| tokens[index].is(&["AS"]))
            || after_cast_operator(tokens, interval))
    {
        return true;
    }
    let Some(to) = first.checked_sub(1) else {
        return false;
    };
    if !tokens[to].is(&["TO"]) {
        return false;
    }
    let Some(before_to) = to.checked_sub(1) else {
        return false;
    };
    if tokens[before_to].is(&INTERVAL_UNITS) {
        return true;
    }
    // `DAY(2) TO SECOND`: step back across balanced parentheses to the unit.
    if tokens[before_to].kind == Kind::Plain && tokens[before_to].text == ")" {
        let mut depth = 0usize;
        for index in (0..=before_to).rev() {
            if tokens[index].kind != Kind::Plain {
                continue;
            }
            match tokens[index].text {
                ")" => depth += 1,
                "(" => {
                    depth -= 1;
                    if depth == 0 {
                        return index
                            .checked_sub(1)
                            .is_some_and(|unit| tokens[unit].is(&INTERVAL_UNITS));
                    }
                }
                _ => {}
            }
        }
    }
    false
}

/// Whether `tokens[first..]` follows `::`, as the type of a cast like
/// `pdate::date` or `'2026-12-05'::pg_catalog.date`.
fn after_cast_operator(tokens: &[Token<'_>], first: usize) -> bool {
    first >= 2
        && tokens[first - 1].kind == Kind::Plain
        && tokens[first - 1].text == ":"
        && tokens[first - 2].kind == Kind::Plain
        && tokens[first - 2].text == ":"
        && tokens[first - 2].range.end == tokens[first - 1].range.start
}

/// The definition at byte `offset` of `sql`, in the statement `statement`.
pub(super) fn definition_in(
    sql: &str,
    offset: usize,
    database_type: DatabaseType,
    statement: Range<usize>,
    catalog: Option<&Catalog>,
    default_schema: &str,
) -> Option<Definition> {
    let tokens = significant_tokens(sql, database_type, statement);
    definition_at(&tokens, offset, database_type, catalog, default_schema)
}

/// The tokens of `statement` in `sql`, without blanks and comments, so that
/// `b . status` is one dotted name.
fn significant_tokens<'a>(
    sql: &'a str,
    database_type: DatabaseType,
    statement: Range<usize>,
) -> Vec<Token<'a>> {
    tokens_for(&sql[statement.clone()], database_type)
        .into_iter()
        .map(|(range, kind)| {
            let range = range.start + statement.start..range.end + statement.start;
            Token {
                text: &sql[range.clone()],
                range,
                kind,
            }
        })
        .filter(|token| !token.is_blank())
        .collect()
}

/// The longest statement, in tokens, whose names [`definitions`] resolves.
/// Each name analyzes its whole statement.
const MAX_STATEMENT_TOKENS: usize = 2_000;

/// The definition of each name in `sql` that has one, in text order.
pub fn definitions(
    sql: &str,
    database_type: DatabaseType,
    catalog: Option<&Catalog>,
    default_schema: &str,
) -> Vec<Definition> {
    let mut found = Vec::new();
    for statement in crate::sql::statement_ranges_for(sql, database_type) {
        let tokens = significant_tokens(sql, database_type, statement);
        if tokens.len() > MAX_STATEMENT_TOKENS {
            continue;
        }
        for token in &tokens {
            if name_of(token, database_type).is_none() {
                continue;
            }
            if let Some(definition) = definition_at(
                &tokens,
                token.range.start,
                database_type,
                catalog,
                default_schema,
            ) && definition.origin == token.range
            {
                found.push(definition);
            }
        }
    }
    found
}

/// The definition at `offset` among the significant `tokens` of a statement.
fn definition_at(
    tokens: &[Token<'_>],
    offset: usize,
    database_type: DatabaseType,
    catalog: Option<&Catalog>,
    default_schema: &str,
) -> Option<Definition> {
    // The name that has the cursor, or else the name that ends at it.
    let at = tokens
        .iter()
        .position(|token| {
            token.range.start <= offset
                && offset < token.range.end
                && name_of(token, database_type).is_some()
        })
        .or_else(|| {
            tokens.iter().position(|token| {
                token.range.end == offset && name_of(token, database_type).is_some()
            })
        })?;
    // The whole dotted name around it.
    let mut first = at;
    while first >= 2
        && is_dot(&tokens[first - 1])
        && name_of(&tokens[first - 2], database_type).is_some()
    {
        first -= 2;
    }
    let mut last = at;
    while last + 2 < tokens.len()
        && is_dot(&tokens[last + 1])
        && name_of(&tokens[last + 2], database_type).is_some()
    {
        last += 2;
    }
    let mut parts: Vec<Part> = (first..=last)
        .step_by(2)
        .map(|index| Part {
            name: name_of(&tokens[index], database_type).unwrap_or_default(),
            range: tokens[index].range.clone(),
        })
        .collect();
    // `b.*` and `schema.table.*`: the parts before the star qualify it.
    if tokens.get(last + 1).is_some_and(is_dot)
        && tokens
            .get(last + 2)
            .is_some_and(|token| token.kind == Kind::Plain && token.text == "*")
    {
        parts.push(Part {
            name: String::new(),
            range: tokens[last + 2].range.clone(),
        });
    }
    let segment = (at - first) / 2;
    let previous = first.checked_sub(1).map(|index| &tokens[index]);
    // A function call, like `count(` or `schema.function(`, but not the
    // column list after `INSERT INTO table`.
    if tokens
        .get(last + 1)
        .is_some_and(|token| token.kind == Kind::Plain && token.text == "(")
        && !previous.is_some_and(|token| token.is(&["INTO"]))
    {
        return None;
    }
    // A typed or prefixed literal, like `date'2026-12-05'`, `DATE '2026-12-05'`,
    // `TIMESTAMP WITH TIME ZONE '...'`, `X'ff'`, or `pg_catalog.date '...'`,
    // an `INTERVAL` field qualifier like `YEAR TO MONTH`, or the type of a
    // `::` cast like `pdate::date`.
    if is_typed_literal(tokens, first, last)
        || is_interval_qualifier(tokens, first, last)
        || after_cast_operator(tokens, first)
    {
        return None;
    }
    let in_from = clause_is_from(&tokens[..first]);
    let relation = previous.is_some_and(|token| {
        (token.is(&RELATION_WORDS) && !expression_from(&tokens[..first]))
            || (token.kind == Kind::Plain && token.text == "," && in_from)
    });
    // An alias after a table in FROM, like `b` in `FROM bookings b`, or
    // after AS, like `total` in `SELECT sum(amount) AS total`, or after an
    // expression, like `total` in `SELECT amount total`.
    if !relation
        && (in_from
            || previous.is_some_and(|token| token.is(&["AS"]))
            || (parts.len() == 1
                && previous.is_some_and(|token| ends_expression(token, database_type))))
    {
        return None;
    }
    let analysis = scope::analyze(tokens, offset, database_type);
    let resolver = Resolver {
        catalog: catalog.filter(|catalog| catalog.fetched_at.is_some()),
        analysis: &analysis,
        database_type,
        default_schema,
    };
    let origin = parts[segment].range.clone();
    // A declaration is its own definition.
    if resolver.declares(&origin) {
        return None;
    }
    let choices = if relation {
        resolver.relation_place(&parts, segment)
    } else {
        resolver.column_place(&parts, segment)
    };
    if choices.is_empty() {
        return None;
    }
    Some(Definition {
        origin,
        name: parts[segment].name.clone(),
        choices,
    })
}

struct Resolver<'a> {
    catalog: Option<&'a Catalog>,
    analysis: &'a ScopeAnalysis,
    database_type: DatabaseType,
    default_schema: &'a str,
}

/// The columns of a source, found or not.
enum Found {
    Target(Target),
    /// The source has no such column.
    Missing,
    /// The catalog has not read the columns of the source.
    Unknown {
        schema: String,
        relation: String,
    },
}

impl<'a> Resolver<'a> {
    fn same(&self, a: &str, b: &str) -> bool {
        super::same_ident(a, b, self.database_type)
    }

    /// Whether `range` is the name of a CTE or a name in the explicit
    /// column list of a CTE.
    fn declares(&self, range: &Range<usize>) -> bool {
        self.analysis.ctes.iter().any(|cte| {
            cte.name_range.as_ref() == Some(range) || cte.explicit_ranges.contains(range)
        })
    }

    /// Whether names that differ only in letter case are the same name.
    /// Postgres folds unquoted names when they are read, and then compares
    /// them exactly.
    fn folds(&self) -> bool {
        self.database_type != DatabaseType::Postgres
    }

    fn schema(&self, name: &str) -> Option<(&'a String, &'a Schema)> {
        let catalog = self.catalog?;
        catalog
            .schemas
            .get_key_value(name)
            .or_else(|| {
                catalog
                    .schemas
                    .iter()
                    .find(|(key, _)| self.folds() && key.eq_ignore_ascii_case(name))
            })
            .map(|(key, schema)| (key, schema.as_ref()))
    }

    fn relation(&self, schema: &str, name: &str) -> Option<(&'a String, &'a String, &'a Relation)> {
        let (schema_name, node) = self.schema(schema)?;
        let relations = node.relations.as_ref()?;
        relations
            .get_key_value(name)
            .or_else(|| {
                relations
                    .iter()
                    .find(|(key, _)| self.folds() && key.eq_ignore_ascii_case(name))
            })
            .map(|(key, relation)| (schema_name, key, relation.as_ref()))
    }

    fn schema_target(&self, schema: &str) -> Target {
        match self.schema(schema) {
            Some((name, _)) => Target::Schema {
                schema: name.clone(),
                cached: true,
            },
            None => Target::Schema {
                schema: schema.to_owned(),
                cached: false,
            },
        }
    }

    fn relation_target(&self, schema: Option<&str>, name: &str) -> Target {
        let schema = schema.unwrap_or(self.default_schema);
        match self.relation(schema, name) {
            Some((schema, relation, _)) => Target::Relation {
                schema: schema.clone(),
                relation: relation.clone(),
                cached: true,
            },
            None => Target::Relation {
                schema: self
                    .schema(schema)
                    .map_or_else(|| schema.to_owned(), |(name, _)| name.clone()),
                relation: name.to_owned(),
                cached: false,
            },
        }
    }

    /// The column `column` of the catalog relation `name` in `schema`.
    fn catalog_column(&self, schema: Option<&str>, name: &str, column: &str) -> Found {
        let schema = schema.unwrap_or(self.default_schema);
        let Some((schema_name, relation_name, relation)) = self.relation(schema, name) else {
            return Found::Unknown {
                schema: self
                    .schema(schema)
                    .map_or_else(|| schema.to_owned(), |(name, _)| name.clone()),
                relation: name.to_owned(),
            };
        };
        let Some(columns) = relation.columns.as_deref() else {
            return Found::Unknown {
                schema: schema_name.clone(),
                relation: relation_name.clone(),
            };
        };
        let found = columns
            .iter()
            .find(|candidate| candidate.name == column)
            .or_else(|| {
                columns
                    .iter()
                    .find(|candidate| self.same(&candidate.name, column))
            });
        match found {
            Some(found) => Found::Target(Target::Column {
                schema: schema_name.clone(),
                relation: relation_name.clone(),
                column: found.name.clone(),
                cached: true,
            }),
            None => Found::Missing,
        }
    }

    /// The innermost CTE named `name` in `visible`.
    fn cte(&self, visible: &[usize], name: &str) -> Option<&'a VirtualRelation> {
        visible
            .iter()
            .rev()
            .filter_map(|&id| self.analysis.ctes.get(id))
            .find(|cte| self.same(&cte.name, name))
    }

    fn local(&self, relation: &VirtualRelation, kind: LocalKind) -> Option<Target> {
        Some(Target::Local {
            kind,
            name: relation.name.clone(),
            owner: None,
            range: relation.name_range.clone()?,
        })
    }

    /// A table name after FROM, JOIN, and the other words that a table
    /// name follows.
    fn relation_place(&self, parts: &[Part], segment: usize) -> Vec<Choice> {
        let last = parts.len() - 1;
        let target = if segment == last {
            if parts.len() == 1
                && let Some(cte) = self.cte(&self.analysis.visible_ctes, &parts[0].name)
            {
                self.local(cte, LocalKind::Cte)
            } else {
                let schema = (last >= 1).then(|| parts[last - 1].name.as_str());
                Some(self.relation_target(schema, &parts[last].name))
            }
        } else if segment + 1 == last {
            Some(self.schema_target(&parts[segment].name))
        } else {
            // A catalog of Trino, before the schema.
            None
        };
        target
            .map(|target| Choice { via: None, target })
            .into_iter()
            .collect()
    }

    /// A name in an expression: a column, or the qualifier of a column.
    fn column_place(&self, parts: &[Part], segment: usize) -> Vec<Choice> {
        let last = parts.len() - 1;
        if parts.len() == 1 {
            return self.unqualified_column(&parts[0].name);
        }
        let qualifier = &parts[last - 1].name;
        let schema = (last >= 2).then(|| parts[last - 2].name.as_str());
        let target = if segment == last {
            self.qualified_column(schema, qualifier, &parts[last].name)
        } else if segment + 1 == last {
            self.qualifier(schema, qualifier)
        } else if segment + 2 == last {
            Some(self.schema_target(&parts[segment].name))
        } else {
            None
        };
        target
            .map(|target| Choice {
                via: (segment == last).then(|| qualifier.clone()),
                target,
            })
            .into_iter()
            .collect()
    }

    /// The source of the statement that `qualifier` names: an alias, a table
    /// name, a CTE, or a subquery alias, in the scope at the cursor and then
    /// in the enclosing scopes.
    fn scope_source(&self, qualifier: &str) -> Option<ScopeEntry<'a>> {
        let analysis = self.analysis;
        if let Some(sub) = analysis
            .subqueries
            .iter()
            .find(|sub| self.same(&sub.name, qualifier))
        {
            return Some(ScopeEntry::Subquery(sub));
        }
        if let Some(source) = analysis
            .sources
            .iter()
            .find(|source| self.same(source.qualifier(), qualifier))
        {
            return Some(ScopeEntry::Named(source, &analysis.visible_ctes));
        }
        // In the enclosing queries, the nearest query that names the
        // qualifier wins.
        let sub = analysis
            .outer_subqueries
            .iter()
            .filter(|sub| self.same(&sub.name, qualifier))
            .min_by_key(|sub| sub.outer_level);
        let named = analysis
            .outer_sources
            .iter()
            .filter(|outer| self.same(outer.source.qualifier(), qualifier))
            .min_by_key(|outer| outer.level);
        match (sub, named) {
            (Some(sub), Some(named)) if named.level < sub.outer_level => {
                Some(ScopeEntry::Named(&named.source, &named.visible_ctes))
            }
            (Some(sub), _) => Some(ScopeEntry::Subquery(sub)),
            (None, Some(named)) => Some(ScopeEntry::Named(&named.source, &named.visible_ctes)),
            (None, None) => None,
        }
    }

    /// The qualifier in `qualifier.column`, or the relation in
    /// `schema.relation.column`.
    fn qualifier(&self, schema: Option<&str>, qualifier: &str) -> Option<Target> {
        if schema.is_none() {
            match self.scope_source(qualifier) {
                Some(ScopeEntry::Subquery(sub)) => return self.local(sub, LocalKind::Subquery),
                Some(ScopeEntry::Named(source, visible)) => {
                    if source.schema.is_none()
                        && let Some(cte) = self.cte(visible, &source.name)
                    {
                        return self.local(cte, LocalKind::Cte);
                    }
                    return Some(self.relation_target(source.schema.as_deref(), &source.name));
                }
                None => {}
            }
            if let Some(cte) = self.cte(&self.analysis.visible_ctes, qualifier) {
                return self.local(cte, LocalKind::Cte);
            }
        }
        Some(self.relation_target(schema, qualifier))
    }

    /// The column in `qualifier.column` or `schema.relation.column`.
    fn qualified_column(
        &self,
        schema: Option<&str>,
        qualifier: &str,
        column: &str,
    ) -> Option<Target> {
        if schema.is_none() {
            match self.scope_source(qualifier) {
                Some(ScopeEntry::Subquery(sub)) => {
                    return self.virtual_column(sub, column, 0);
                }
                Some(ScopeEntry::Named(source, visible)) => {
                    return self.found(self.named_column(source, visible, column, 0), column);
                }
                None => {}
            }
            if let Some(cte) = self.cte(&self.analysis.visible_ctes, qualifier) {
                return self.virtual_column(cte, column, 0);
            }
        }
        self.found(self.catalog_column(schema, qualifier, column), column)
    }

    /// A qualified column. A table without cached columns still names the
    /// column, so its table can show its columns.
    fn found(&self, found: Found, column: &str) -> Option<Target> {
        match found {
            Found::Target(target) => Some(target),
            Found::Missing => None,
            Found::Unknown { schema, relation } => Some(Target::Column {
                schema,
                relation,
                column: column.to_owned(),
                cached: false,
            }),
        }
    }

    /// A column without a qualifier: every source of the scope at the
    /// cursor that has it, or else of the enclosing scopes.
    fn unqualified_column(&self, column: &str) -> Vec<Choice> {
        let analysis = self.analysis;
        let mut entries: Vec<ScopeEntry<'a>> = Vec::new();
        if analysis.scope_order.is_empty() {
            entries.extend(
                analysis
                    .sources
                    .iter()
                    .map(|source| ScopeEntry::Named(source, &analysis.visible_ctes)),
            );
            entries.extend(analysis.subqueries.iter().map(ScopeEntry::Subquery));
        } else {
            for entry in &analysis.scope_order {
                match *entry {
                    scope::ScopeSource::Named(index) => {
                        if let Some(source) = analysis.sources.get(index) {
                            entries.push(ScopeEntry::Named(source, &analysis.visible_ctes));
                        }
                    }
                    scope::ScopeSource::Subquery(index) => {
                        if let Some(sub) = analysis.subqueries.get(index) {
                            entries.push(ScopeEntry::Subquery(sub));
                        }
                    }
                }
            }
        }
        let mut choices = self.owners(&entries, column);
        // A table of this query without cached columns can have the column,
        // so the column is not known to come from an enclosing query.
        let unknown_here = self.has_unknown(&entries, column);
        // A correlated subquery can use the columns of the queries around
        // it. The nearest query with the column wins.
        let mut levels: Vec<usize> = analysis
            .outer_sources
            .iter()
            .map(|outer| outer.level)
            .chain(analysis.outer_subqueries.iter().map(|sub| sub.outer_level))
            .collect();
        levels.sort_unstable();
        levels.dedup();
        let mut unknown = unknown_here;
        for level in levels {
            if !choices.is_empty() || unknown {
                break;
            }
            let outer: Vec<ScopeEntry<'a>> = analysis
                .outer_sources
                .iter()
                .filter(|outer| outer.level == level)
                .map(|outer| ScopeEntry::Named(&outer.source, &outer.visible_ctes))
                .chain(
                    analysis
                        .outer_subqueries
                        .iter()
                        .filter(|sub| sub.outer_level == level)
                        .map(ScopeEntry::Subquery),
                )
                .collect();
            choices = self.owners(&outer, column);
            // A table of this query without cached columns can have the
            // column, so the search stops here.
            unknown = self.has_unknown(&outer, column);
        }
        if choices.is_empty()
            && let [ScopeEntry::Named(source, visible)] = entries.as_slice()
            && let Found::Unknown { schema, relation } =
                self.named_column(source, visible, column, 0)
        {
            // The only table of the statement, without cached columns.
            choices.push(Choice {
                via: Some(source.qualifier().to_owned()),
                target: Target::Column {
                    schema,
                    relation,
                    column: column.to_owned(),
                    cached: false,
                },
            });
        }
        choices
    }

    /// Whether a table in `entries` has no cached columns, so it can have
    /// `column`.
    fn has_unknown(&self, entries: &[ScopeEntry<'a>], column: &str) -> bool {
        entries.iter().any(|entry| {
            matches!(entry, ScopeEntry::Named(source, visible)
                if matches!(self.named_column(source, visible, column, 0), Found::Unknown { .. }))
        })
    }

    /// The sources in `entries` that have `column`.
    fn owners(&self, entries: &[ScopeEntry<'a>], column: &str) -> Vec<Choice> {
        let mut choices: Vec<Choice> = Vec::new();
        for entry in entries {
            let (via, target) = match entry {
                ScopeEntry::Subquery(sub) => {
                    (sub.name.clone(), self.virtual_column(sub, column, 0))
                }
                ScopeEntry::Named(source, visible) => (
                    source.qualifier().to_owned(),
                    match self.named_column(source, visible, column, 0) {
                        Found::Target(target) => Some(target),
                        _ => None,
                    },
                ),
            };
            if let Some(target) = target
                && !choices.iter().any(|choice| choice.target == target)
            {
                choices.push(Choice {
                    via: Some(via),
                    target,
                });
            }
        }
        choices
    }

    /// The column `column` of a named source: a CTE that `visible` has, or a
    /// catalog relation.
    fn named_column(
        &self,
        source: &Source,
        visible: &[usize],
        column: &str,
        depth: usize,
    ) -> Found {
        if source.schema.is_none()
            && let Some(cte) = self.cte(visible, &source.name)
        {
            return match self.virtual_column(cte, column, depth + 1) {
                Some(target) => Found::Target(target),
                None => Found::Missing,
            };
        }
        self.catalog_column(source.schema.as_deref(), &source.name, column)
    }

    /// Where the CTE or subquery `relation` declares its column `column`:
    /// its explicit column list, an item of its `SELECT` list, or, through
    /// `*`, the column of one of its sources.
    fn virtual_column(
        &self,
        relation: &VirtualRelation,
        column: &str,
        depth: usize,
    ) -> Option<Target> {
        if depth > MAX_DEPTH {
            return None;
        }
        let local = |range: &Range<usize>, name: &str| Target::Local {
            kind: LocalKind::Column,
            name: name.to_owned(),
            owner: Some(relation.name.clone()),
            range: range.clone(),
        };
        // An explicit column list renames the columns of the body. Postgres
        // keeps the names of the columns after the end of a shorter list.
        let mut skip = 0;
        if let Some(explicit) = &relation.explicit_columns {
            if let Some(index) = explicit.iter().position(|name| self.same(name, column)) {
                return relation
                    .explicit_ranges
                    .get(index)
                    .map(|range| local(range, &explicit[index]));
            }
            skip = explicit.len();
        }
        for (position, projection) in relation.projections.iter().enumerate() {
            // A `*` has an unknown count of columns, so the columns after
            // it cannot be matched with the explicit list.
            if position < skip
                && matches!(
                    projection,
                    Projection::All | Projection::QualifiedAll { .. }
                )
            {
                return None;
            }
            if position < skip {
                continue;
            }
            match projection {
                Projection::Column {
                    name,
                    range: Some(range),
                    ..
                } if self.same(name, column) => return Some(local(range, name)),
                Projection::All => {
                    for source in &relation.sources {
                        if let Some(target) =
                            self.source_ref_column(relation, source, column, depth)
                        {
                            return Some(target);
                        }
                    }
                }
                Projection::QualifiedAll { schema, qualifier } => {
                    let source = relation.sources.iter().find(|source| match source {
                        SourceRef::Subquery { alias, .. } => {
                            schema.is_none() && self.same(alias, qualifier)
                        }
                        // `alias.*` names the alias; `schema.table.*` and
                        // `table.*` name a table without an alias.
                        SourceRef::Named(named) => match schema {
                            Some(schema) => {
                                named.alias.is_none()
                                    && named
                                        .schema
                                        .as_deref()
                                        .is_some_and(|own| self.same(own, schema))
                                    && self.same(&named.name, qualifier)
                            }
                            None => self.same(named.qualifier(), qualifier),
                        },
                    });
                    if let Some(source) = source
                        && let Some(target) =
                            self.source_ref_column(relation, source, column, depth)
                    {
                        return Some(target);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn source_ref_column(
        &self,
        relation: &VirtualRelation,
        source: &SourceRef,
        column: &str,
        depth: usize,
    ) -> Option<Target> {
        match source {
            SourceRef::Subquery { subquery, .. } => {
                let sub = relation.subqueries.get(*subquery)?;
                self.virtual_column(sub, column, depth + 1)
            }
            SourceRef::Named(named) => {
                match self.named_column(named, &relation.visible_ctes, column, depth + 1) {
                    Found::Target(target) => Some(target),
                    _ => None,
                }
            }
        }
    }
}

/// A source in a scope.
enum ScopeEntry<'a> {
    /// A named relation or CTE, with the CTEs visible where it is named.
    Named(&'a Source, &'a [usize]),
    Subquery(&'a VirtualRelation),
}
