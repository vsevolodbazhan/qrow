//! Suggestions of schemas, tables, views, CTEs, columns, SQL keywords, and
//! built-in functions for the SQL editor.
//!
//! The suggestions come from the SQL statement around the cursor and the cached
//! metadata of a connection. Nothing here sends SQL. [`request`] reads the SQL
//! around the cursor, and [`complete`] matches the request against a
//! [`Catalog`].

use crate::catalog::{Catalog, CatalogColumn, Relation, RelationKind, Schema};
use crate::model::{CatalogSettings, DatabaseType};
use crate::sql::{KeywordCase, Kind, name_part, tokens_for};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;

mod definition;
mod dialect;
mod scope;
mod statements;
pub use definition::{Choice, Definition, LocalKind, Target, definitions};
pub use scope::{
    Clause, ClauseContext, ColumnOrigin, OuterSource, Projection, ScopeSource, SourceRef,
    VirtualKind, VirtualRelation,
};
pub use statements::Statements;

/// The most suggestions that one request gives.
pub const MAX_ITEMS: usize = 200;

/// A relation that a statement names, with its alias.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub schema: Option<String>,
    pub name: String,
    pub alias: Option<String>,
}

impl Source {
    /// The name that qualifies the columns of the source in SQL.
    pub fn qualifier(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

/// Where the cursor is in the statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// After FROM, JOIN, and other words that a table name follows.
    Relation,
    /// After `name.`. `relation` tells whether a table name can follow the
    /// qualifier, as in `FROM avia.`.
    Qualified { parts: Vec<String>, relation: bool },
    /// Elsewhere in a statement.
    Column,
}

/// What the user asks for at the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The text that a suggestion replaces: the name at the cursor.
    pub replace: Range<usize>,
    /// The part of the name before the cursor, without quotes.
    pub prefix: String,
    /// The start of the dotted name at the cursor, with its qualifier.
    pub start: usize,
    pub place: Place,
    /// Whether a column name can start at the cursor: after SELECT, WHERE,
    /// AND, a comma, a comparison, and other words that an expression
    /// follows.
    pub column_start: bool,
    /// Whether Tab indents at the cursor instead of showing names: only
    /// blanks precede the cursor on its line, or a name starts at the
    /// cursor with nothing typed before it.
    pub indents: bool,
    /// The named relations of the query block at the cursor.
    pub sources: Vec<Source>,
    /// Derived subqueries in the `FROM`/`JOIN` clause of the query block at
    /// the cursor.
    pub subqueries: Vec<VirtualRelation>,
    /// Order of `sources` and `subqueries` in the active query block.
    pub scope_order: Vec<ScopeSource>,
    /// Named relations from enclosing query blocks (for correlated subqueries),
    /// with the CTEs visible where each relation was declared.
    pub outer_sources: Vec<OuterSource>,
    /// Derived subqueries from enclosing query blocks (for correlated
    /// subqueries).
    pub outer_subqueries: Vec<VirtualRelation>,
    /// All CTE definitions parsed in the statement.
    pub ctes: Vec<VirtualRelation>,
    /// Indices into `ctes` visible at the cursor.
    pub visible_ctes: Vec<usize>,
    /// Clause context at the cursor for keyword and function suggestions.
    pub context: ClauseContext,
}

/// Words after which a table name follows.
const RELATION_WORDS: [&str; 5] = ["FROM", "JOIN", "INTO", "UPDATE", "TABLE"];

/// Words after which an expression, often a column name, follows.
const COLUMN_WORDS: [&str; 19] = [
    "SELECT", "WHERE", "AND", "OR", "ON", "BY", "HAVING", "SET", "WHEN", "THEN", "ELSE", "NOT",
    "DISTINCT", "QUALIFY", "CASE", "BETWEEN", "LIKE", "ILIKE", "RLIKE",
];

/// Signs after which an expression follows.
const COLUMN_SIGNS: [&str; 15] = [
    ",", "(", "=", "<>", "!=", "<", ">", "<=", ">=", "+", "-", "*", "/", "%", "|",
];

/// Words that end the table list of a FROM clause.
const CLAUSE_WORDS: [&str; 14] = [
    "WHERE",
    "GROUP",
    "ORDER",
    "HAVING",
    "LIMIT",
    "UNION",
    "EXCEPT",
    "INTERSECT",
    "WINDOW",
    "QUALIFY",
    "SELECT",
    "SET",
    "VALUES",
    "OFFSET",
];

/// Words that cannot be an alias after a table name.
const NOT_ALIAS: [&str; 16] = [
    "ON",
    "USING",
    "JOIN",
    "LEFT",
    "RIGHT",
    "INNER",
    "OUTER",
    "FULL",
    "CROSS",
    "NATURAL",
    "LATERAL",
    "TABLESAMPLE",
    "AS",
    "WITH",
    "FOR",
    "SEMI",
];

/// Reserved words that a name without quotes cannot be.
const RESERVED: [&str; 78] = [
    "ALL",
    "AND",
    "ANY",
    "ARRAY",
    "AS",
    "ASC",
    "BETWEEN",
    "BOTH",
    "BY",
    "CASE",
    "CAST",
    "CHECK",
    "COLLATE",
    "COLUMN",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DISTINCT",
    "DROP",
    "ELSE",
    "END",
    "EXCEPT",
    "EXISTS",
    "FALSE",
    "FETCH",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "GRANT",
    "GROUP",
    "HAVING",
    "IN",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTERVAL",
    "INTO",
    "IS",
    "JOIN",
    "LATERAL",
    "LEADING",
    "LEFT",
    "LIKE",
    "LIMIT",
    "NATURAL",
    "NOT",
    "NULL",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "PRIMARY",
    "REFERENCES",
    "RIGHT",
    "SELECT",
    "SESSION_USER",
    "SOME",
    "TABLE",
    "THEN",
    "TO",
    "TRAILING",
    "TRUE",
    "UNION",
    "UNIQUE",
    "USER",
    "USING",
    "WHEN",
    "WHERE",
    "WITH",
];

/// Reserved words of one dialect that [`RESERVED`] does not have.
fn reserved_in(database_type: DatabaseType) -> &'static [&'static str] {
    match database_type {
        DatabaseType::Postgres => &[
            "ANALYSE",
            "ANALYZE",
            "ASYMMETRIC",
            "AUTHORIZATION",
            "BINARY",
            "COLLATION",
            "CONCURRENTLY",
            "CURRENT_CATALOG",
            "CURRENT_ROLE",
            "CURRENT_SCHEMA",
            "DEFERRABLE",
            "DO",
            "FREEZE",
            "ILIKE",
            "INITIALLY",
            "ISNULL",
            "LOCALTIME",
            "LOCALTIMESTAMP",
            "NOTNULL",
            "ONLY",
            "OVERLAPS",
            "PLACING",
            "RETURNING",
            "SIMILAR",
            "SYMMETRIC",
            "SYSTEM_USER",
            "TABLESAMPLE",
            "VARIADIC",
            "VERBOSE",
            "WINDOW",
        ],
        DatabaseType::Trino => &[
            "ALTER",
            "AUTO",
            "CUBE",
            "CURRENT_CATALOG",
            "CURRENT_PATH",
            "CURRENT_ROLE",
            "CURRENT_SCHEMA",
            "DEALLOCATE",
            "DESCRIBE",
            "ESCAPE",
            "EXECUTE",
            "EXTRACT",
            "GROUPING",
            "JSON_ARRAY",
            "JSON_EXISTS",
            "JSON_OBJECT",
            "JSON_QUERY",
            "JSON_SERIALIZE",
            "JSON_TABLE",
            "JSON_VALUE",
            "LISTAGG",
            "LOCALTIME",
            "LOCALTIMESTAMP",
            "NORMALIZE",
            "OVERLAPS",
            "PREPARE",
            "RECURSIVE",
            "ROLLUP",
            "SKIP",
            "TRIM",
            "UESCAPE",
            "UNNEST",
            "VALUES",
        ],
        // Spark SQL with ANSI reserved keywords.
        DatabaseType::Kyuubi => &[
            "AUTHORIZATION",
            "ESCAPE",
            "FILTER",
            "ONLY",
            "OVERLAPS",
            "PERCENTILE_CONT",
            "PERCENTILE_DISC",
            "TIME",
            "UNKNOWN",
            "WITHIN",
        ],
    }
}

fn is_word(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.eq_ignore_ascii_case(word))
}

/// Binary search over a sorted slice of ASCII-uppercase keywords.
fn is_sorted_word(text: &str, words: &[&str]) -> bool {
    if !text.is_ascii() {
        return false;
    }
    words
        .binary_search_by(|word| {
            let mut a = word.bytes();
            let mut b = text.bytes().map(|byte| byte.to_ascii_uppercase());
            loop {
                match (a.next(), b.next()) {
                    (Some(x), Some(y)) if x == y => {}
                    (Some(x), Some(y)) => return x.cmp(&y),
                    (None, None) => return std::cmp::Ordering::Equal,
                    (None, Some(_)) => return std::cmp::Ordering::Less,
                    (Some(_), None) => return std::cmp::Ordering::Greater,
                }
            }
        })
        .is_ok()
}

/// A token of the statement, with its range in the whole SQL text.
struct Token<'a> {
    range: Range<usize>,
    kind: Kind,
    text: &'a str,
}

impl Token<'_> {
    fn is_blank(&self) -> bool {
        self.kind == Kind::Comment || (self.kind == Kind::Plain && self.text.trim().is_empty())
    }

    fn is(&self, words: &[&str]) -> bool {
        self.kind == Kind::Plain && is_word(self.text, words)
    }
}

/// The request at byte `offset` of `sql`, or `None` when the cursor is in a
/// comment or a string. To read many requests of an editor text that
/// changes, keep a [`Statements`] instead.
pub fn request(sql: &str, offset: usize, database_type: DatabaseType) -> Option<Request> {
    Statements::new(database_type).request(sql, offset)
}

/// What the name at byte `offset` of `sql` refers to, or `None` when the
/// cursor is not on a name that resolves. `catalog` is the cached metadata
/// of the connection, and `default_schema` the schema of names without a
/// schema. To read many definitions of an editor text that changes, keep a
/// [`Statements`] instead.
pub fn definition(
    sql: &str,
    offset: usize,
    database_type: DatabaseType,
    catalog: Option<&Catalog>,
    default_schema: &str,
) -> Option<Definition> {
    Statements::new(database_type).definition(sql, offset, catalog, default_schema)
}

/// The request at `offset` in `statement`, the statement at the cursor.
fn request_in(
    sql: &str,
    offset: usize,
    database_type: DatabaseType,
    statement: Range<usize>,
) -> Option<Request> {
    let tokens: Vec<Token> = tokens_for(&sql[statement.clone()], database_type)
        .into_iter()
        .map(|(range, kind)| {
            let range = range.start + statement.start..range.end + statement.start;
            Token {
                text: &sql[range.clone()],
                range,
                kind,
            }
        })
        .collect();
    // The token that ends at or contains the cursor.
    let at = tokens
        .iter()
        .position(|token| token.range.start < offset && offset <= token.range.end);
    let mut replace = offset..offset;
    let mut prefix = String::new();
    let mut before = tokens.partition_point(|token| token.range.end <= offset);
    if let Some(index) = at {
        let token = &tokens[index];
        match token.kind {
            Kind::Comment => {
                // A block comment ends before the cursor when it is closed.
                if !(token.text.starts_with("/*")
                    && token.text.ends_with("*/")
                    && offset == token.range.end)
                {
                    return None;
                }
            }
            Kind::String => {
                if offset < token.range.end || !closed(token.text) {
                    return None;
                }
            }
            Kind::Identifier => {
                // Inside the quotes or right after the closing quote, the
                // quoted name is the name at the cursor.
                let quote = token.text.chars().next()?;
                let end = if offset == token.range.end && closed(token.text) {
                    offset - quote.len_utf8()
                } else {
                    offset
                };
                let typed = &sql[token.range.start + quote.len_utf8()..end];
                prefix = typed.replace(&format!("{quote}{quote}"), &quote.to_string());
                replace = token.range.clone();
                before = index;
            }
            Kind::Plain if name_part(token.text, token.kind, database_type).is_some() => {
                prefix = sql[token.range.start..offset].to_owned();
                replace = token.range.clone();
                before = index;
            }
            _ => {}
        }
    }
    // The qualifier: `a.` or `a.b.` before the name.
    let mut parts = Vec::new();
    let mut index = before;
    while index >= 2
        && tokens[index - 1].kind == Kind::Plain
        && tokens[index - 1].text == "."
        && let Some(part) = name_part(
            tokens[index - 2].text,
            tokens[index - 2].kind,
            database_type,
        )
    {
        parts.insert(0, part);
        index -= 2;
    }
    let start = if parts.is_empty() {
        replace.start
    } else {
        tokens[index].range.start
    };
    let previous = tokens[..index].iter().rev().find(|token| !token.is_blank());
    let in_from = clause_is_from(&tokens[..index]);
    let relation = previous.is_some_and(|token| {
        token.is(&RELATION_WORDS) || (token.kind == Kind::Plain && token.text == "," && in_from)
    });
    let column_start = parts.is_empty()
        && !relation
        && previous.is_some_and(|token| {
            token.is(&COLUMN_WORDS)
                || (token.kind == Kind::Plain && COLUMN_SIGNS.contains(&token.text))
        });
    let line = &sql[sql[..offset].rfind('\n').map_or(0, |at| at + 1)..offset];
    let name_follows = replace.is_empty()
        && tokens.iter().any(|token| {
            token.range.start == offset
                && name_part(token.text, token.kind, database_type).is_some()
        });
    let indents = line.trim().is_empty() || name_follows;
    let place = if !parts.is_empty() {
        Place::Qualified { parts, relation }
    } else if relation {
        Place::Relation
    } else {
        Place::Column
    };
    let analysis = scope::analyze(&tokens, offset, database_type);
    let context = scope::clause_context(&tokens, index, relation, database_type);
    Some(Request {
        replace,
        prefix,
        start,
        place,
        column_start,
        indents,
        sources: analysis.sources,
        subqueries: analysis.subqueries,
        scope_order: analysis.scope_order,
        outer_sources: analysis.outer_sources,
        outer_subqueries: analysis.outer_subqueries,
        ctes: analysis.ctes,
        visible_ctes: analysis.visible_ctes,
        context,
    })
}

/// Whether a quoted token has its closing quote.
fn closed(text: &str) -> bool {
    let Some(quote) = text.chars().next() else {
        return false;
    };
    let inner = &text[quote.len_utf8()..];
    // Pairs of quotes inside the token are escaped quotes.
    let trailing = inner.chars().rev().take_while(|c| *c == quote).count();
    text.len() > quote.len_utf8() && trailing % 2 == 1
}

/// Whether the last clause before the end of `tokens` is a FROM clause, at
/// the depth of parentheses of the end.
fn clause_is_from(tokens: &[Token]) -> bool {
    let mut depth = 0usize;
    for token in tokens.iter().rev() {
        if token.kind != Kind::Plain {
            continue;
        }
        match token.text {
            ")" => depth += 1,
            "(" if depth == 0 => return false,
            "(" => depth -= 1,
            _ if depth > 0 => {}
            text if is_word(text, &["FROM", "JOIN"]) => return true,
            text if is_word(text, &CLAUSE_WORDS) || is_word(text, &["ON", "USING"]) => {
                return false;
            }
            _ => {}
        }
    }
    false
}

/// The kind of a suggestion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Schema,
    Table,
    View,
    Cte,
    Column,
    Function,
    Keyword,
}

/// One suggestion.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub kind: ItemKind,
    /// The name, as the list shows it.
    pub name: String,
    /// The alias or table before the name, for a column whose name more than
    /// one relation of the statement has. The list shows it before the name.
    pub qualifier: Option<String>,
    /// The text that replaces [`Request::replace`].
    pub insert: String,
    /// The byte offsets in `name` of the characters that match the prefix.
    pub matches: Vec<usize>,
    /// The relation of a column, for a statement with more than one relation.
    pub source: Option<String>,
    /// The kind of a schema or relation, or the type of a column.
    pub detail: String,
    /// The schema and the relation of a relation or a column.
    pub relation: Option<(String, String)>,
    pub comment: Option<String>,
    /// A schema that Qrow read and that has no tables or views.
    pub empty: bool,
}

/// Metadata that a request needs.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Need {
    Schemas,
    Relations(String),
    Columns(String, String),
}

/// The suggestions for a request, and what is missing or old.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Completion {
    pub items: Vec<Item>,
    /// Metadata that Qrow has not read.
    pub missing: Vec<Need>,
    /// The last error of each missing read that failed.
    pub errors: Vec<(Need, String)>,
    /// The schemas of the suggestions whose metadata is older than the
    /// refresh period.
    pub stale: Vec<String>,
    /// The schema after `schema.` when Qrow read it and it has no tables or
    /// views. The list shows the schema in place of names.
    pub empty_schema: Option<String>,
}

/// The suggestions for `request` from `catalog`. `default_schema` is the
/// schema of names without a schema. `keyword_case` sets the letter case of
/// SQL keyword and built-in function suggestions.
pub fn complete(
    catalog: Option<&Catalog>,
    request: &Request,
    default_schema: &str,
    settings: &CatalogSettings,
    now: u64,
    database_type: DatabaseType,
    keyword_case: KeywordCase,
) -> Completion {
    let fetched_catalog = catalog.filter(|catalog| catalog.fetched_at.is_some());
    let wanted: Vec<char> = request.prefix.chars().map(lower).collect();
    let wanted_ascii = wanted
        .iter()
        .all(char::is_ascii)
        .then(|| wanted.iter().map(|&c| c as u8).collect());
    let mut builder = Builder {
        catalog_raw: catalog,
        catalog: fetched_catalog,
        request,
        settings,
        now,
        database_type,
        keyword_case,
        wanted,
        wanted_ascii,
        candidates: Vec::new(),
        bound: None,
        found: 0,
        completion: Completion::default(),
        cte_cache: HashMap::new(),
    };
    match &request.place {
        Place::Relation => {
            builder.visible_ctes();
            if let Some(catalog) = builder.catalog {
                for (name, node) in &catalog.schemas {
                    if builder
                        .bound
                        .is_some_and(|bound| (0, 1, 0, builder.found) > bound)
                    {
                        break;
                    }
                    let empty = node
                        .relations
                        .as_ref()
                        .is_some_and(|relations| relations.is_empty());
                    builder.push(1, 0, Candidate::Schema(name, empty));
                }
                builder.relations(default_schema);
            } else {
                builder.need_schemas();
            }
        }
        Place::Qualified { parts, relation } => builder.qualified(parts, *relation, default_schema),
        Place::Column => {
            let expr_start =
                matches!(request.context, ClauseContext::Expression { .. }) && request.column_start;
            if expr_start {
                builder.statement_columns(default_schema);
            }
            if !request.prefix.is_empty() {
                if dialect::suggests_functions(request.context, request.column_start) {
                    builder.push_functions();
                }
                builder.push_keywords();
            }
        }
    }
    builder.finish()
}

impl Completion {
    fn need(&mut self, need: Need, error: Option<String>) {
        if self.missing.contains(&need) {
            return;
        }
        if let Some(error) = error {
            self.errors.push((need.clone(), error));
        }
        self.missing.push(need);
    }
}

/// The rank of a match: the match tier, the group, the order in the group,
/// and then the order in which the builder found it. The last part keeps
/// the order of the relations of the statement for columns of the same
/// rank. No two matches have the same rank.
type Rank = (u8, u8, usize, usize);

/// A column resolved from a CTE or derived subquery.
#[derive(Clone, Debug)]
struct ResolvedColumn {
    name: String,
    data_type: String,
    relation: Option<(String, String)>,
    comment: Option<String>,
}

/// A name that can become a suggestion, with the metadata that the
/// suggestion needs. The builder makes [`Item`]s only for the best matches.
enum Candidate<'a> {
    /// A CTE visible in the current scope.
    Cte(&'a str),
    /// A schema, and whether Qrow read it without tables or views.
    Schema(&'a str, bool),
    Relation {
        schema: &'a str,
        name: &'a str,
        relation: &'a Relation,
    },
    Column {
        schema: &'a str,
        relation: &'a str,
        column: &'a CatalogColumn,
        qualify: Option<Qualify<'a>>,
    },
    VirtualColumn {
        column: ResolvedColumn,
        qualify: Option<Qualify<'a>>,
    },
    Function(&'static str),
    Keyword {
        word: &'static str,
        detail: &'static str,
    },
}

impl Candidate<'_> {
    /// The name that the prefix matches.
    fn name(&self) -> &str {
        match self {
            Self::Cte(name) | Self::Schema(name, _) | Self::Relation { name, .. } => name,
            Self::Column { column, .. } => &column.name,
            Self::VirtualColumn { column, .. } => &column.name,
            Self::Function(word) | Self::Keyword { word, .. } => word,
        }
    }

    fn item(&self, prefix: &str, database_type: DatabaseType, keyword_case: KeywordCase) -> Item {
        match self {
            Self::Cte(name) => {
                let matches = fuzzy(name, prefix)
                    .map(|(_, matches)| matches)
                    .unwrap_or_default();
                Item {
                    kind: ItemKind::Cte,
                    name: (*name).to_owned(),
                    qualifier: None,
                    insert: sql_name(name, database_type),
                    matches,
                    source: None,
                    detail: "cte".into(),
                    relation: None,
                    comment: None,
                    empty: false,
                }
            }
            Self::Schema(name, empty) => {
                let matches = fuzzy(name, prefix)
                    .map(|(_, matches)| matches)
                    .unwrap_or_default();
                Item {
                    kind: ItemKind::Schema,
                    name: (*name).to_owned(),
                    qualifier: None,
                    insert: sql_name(name, database_type),
                    matches,
                    source: None,
                    detail: if *empty { "empty schema" } else { "schema" }.into(),
                    relation: None,
                    comment: None,
                    empty: *empty,
                }
            }
            Self::Relation {
                schema,
                name,
                relation,
            } => {
                let matches = fuzzy(name, prefix)
                    .map(|(_, matches)| matches)
                    .unwrap_or_default();
                let (kind, detail) = match relation.kind {
                    RelationKind::Table => (ItemKind::Table, "table"),
                    RelationKind::View => (ItemKind::View, "view"),
                };
                Item {
                    kind,
                    name: (*name).to_owned(),
                    qualifier: None,
                    insert: sql_name(name, database_type),
                    matches,
                    source: None,
                    detail: detail.into(),
                    relation: Some(((*schema).to_owned(), (*name).to_owned())),
                    comment: relation.comment.clone(),
                    empty: false,
                }
            }
            Self::Column {
                schema,
                relation,
                column,
                qualify,
            } => {
                let matches = fuzzy(&column.name, prefix)
                    .map(|(_, matches)| matches)
                    .unwrap_or_default();
                let (qualifier, source, insert) =
                    format_column_qualify(&column.name, *qualify, database_type);
                Item {
                    kind: ItemKind::Column,
                    name: column.name.clone(),
                    qualifier,
                    insert,
                    matches,
                    source,
                    detail: column.data_type.to_lowercase(),
                    relation: Some(((*schema).to_owned(), (*relation).to_owned())),
                    comment: column.comment.clone(),
                    empty: false,
                }
            }
            Self::VirtualColumn { column, qualify } => {
                let matches = fuzzy(&column.name, prefix)
                    .map(|(_, matches)| matches)
                    .unwrap_or_default();
                let (qualifier, source, insert) =
                    format_column_qualify(&column.name, *qualify, database_type);
                let detail = if column.data_type.is_empty() {
                    "column".into()
                } else {
                    column.data_type.to_lowercase()
                };
                Item {
                    kind: ItemKind::Column,
                    name: column.name.clone(),
                    qualifier,
                    insert,
                    matches,
                    source,
                    detail,
                    relation: column.relation.clone(),
                    comment: column.comment.clone(),
                    empty: false,
                }
            }
            Self::Function(word) => {
                let formatted = dialect::format_case(word, keyword_case);
                let matches = fuzzy(&formatted, prefix)
                    .map(|(_, matches)| matches)
                    .unwrap_or_default();
                Item {
                    kind: ItemKind::Function,
                    name: formatted.clone(),
                    qualifier: None,
                    insert: formatted,
                    matches,
                    source: None,
                    detail: "function".into(),
                    relation: None,
                    comment: None,
                    empty: false,
                }
            }
            Self::Keyword { word, detail } => {
                let formatted = dialect::format_case(word, keyword_case);
                let matches = fuzzy(&formatted, prefix)
                    .map(|(_, matches)| matches)
                    .unwrap_or_default();
                Item {
                    kind: ItemKind::Keyword,
                    name: formatted.clone(),
                    qualifier: None,
                    insert: formatted,
                    matches,
                    source: None,
                    detail: (*detail).into(),
                    relation: None,
                    comment: None,
                    empty: false,
                }
            }
        }
    }
}

fn format_column_qualify(
    column: &str,
    qualify: Option<Qualify<'_>>,
    database_type: DatabaseType,
) -> (Option<String>, Option<String>, String) {
    match qualify {
        Some(Qualify::Prefix(qualifier)) => {
            let insert = format!(
                "{}.{}",
                sql_name(qualifier, database_type),
                sql_name(column, database_type)
            );
            (Some(qualifier.to_owned()), None, insert)
        }
        Some(Qualify::Tag(tag)) => (None, Some(tag.to_owned()), sql_name(column, database_type)),
        None => (None, None, sql_name(column, database_type)),
    }
}

fn same_ident(a: &str, b: &str, database_type: DatabaseType) -> bool {
    if database_type == DatabaseType::Postgres {
        a == b
    } else {
        a.eq_ignore_ascii_case(b)
    }
}

/// One resolved source in a statement's column scope: either a catalog relation
/// or a virtual relation (CTE / derived subquery) with its resolved columns.
enum ResolvedSource<'a> {
    Catalog {
        qualifier: &'a str,
        schema_name: &'a String,
        schema_fetched: Option<u64>,
        name: &'a String,
        relation: &'a Relation,
    },
    Virtual {
        qualifier: &'a str,
        columns: Vec<ResolvedColumn>,
    },
}

struct Builder<'a> {
    catalog_raw: Option<&'a Catalog>,
    catalog: Option<&'a Catalog>,
    request: &'a Request,
    settings: &'a CatalogSettings,
    now: u64,
    database_type: DatabaseType,
    keyword_case: KeywordCase,
    /// The characters of the prefix, as [`fuzzy`] compares them.
    wanted: Vec<char>,
    /// Lowercase ASCII bytes of the prefix when it is pure ASCII.
    wanted_ascii: Option<Vec<u8>>,
    /// The best matches so far, with their ranks. [`Builder::trim`] keeps
    /// the list short.
    candidates: Vec<(Rank, Candidate<'a>)>,
    /// The rank of the last kept match after the last trim. A match with a
    /// higher rank cannot be in the list.
    bound: Option<Rank>,
    /// The names that the builder looked at.
    found: usize,
    completion: Completion,
    /// Memoized resolved columns per `(cte_id, record_needs)` so chained CTEs
    /// resolve in linear time rather than re-expanding predecessors per column.
    cte_cache: HashMap<(usize, bool), Vec<ResolvedColumn>>,
}

impl<'a> Builder<'a> {
    fn need_schemas(&mut self) {
        self.completion.need(
            Need::Schemas,
            self.catalog_raw.and_then(|c| c.error.clone()),
        );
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
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
            })
            .map(|(key, schema)| (key, schema.as_ref()))
    }

    fn relation(
        &mut self,
        schema: &str,
        name: &str,
        record_needs: bool,
    ) -> Option<(&'a String, &'a Schema, &'a String, &'a Relation)> {
        if self.catalog.is_none() {
            if record_needs {
                self.need_schemas();
            }
            return None;
        }
        let (schema_name, node) = self.schema(schema)?;
        let Some(relations) = &node.relations else {
            if record_needs {
                self.completion
                    .need(Need::Relations(schema_name.clone()), node.error.clone());
            }
            return None;
        };
        relations
            .get_key_value(name)
            .or_else(|| {
                relations
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
            })
            .map(|(key, relation)| (schema_name, node, key, relation.as_ref()))
    }

    fn mark_stale(&mut self, schema: &str, fetched_at: Option<u64>) {
        if crate::assistant::catalog::stale(fetched_at, self.settings, self.now)
            && !self.completion.stale.iter().any(|known| known == schema)
        {
            self.completion.stale.push(schema.to_owned());
        }
    }

    /// Keeps `candidate` when its name matches the prefix and its rank can
    /// be in the list.
    fn push(&mut self, group: u8, order: usize, candidate: Candidate<'a>) {
        self.push_with_max_tier(group, order, 2, candidate);
    }

    fn push_with_max_tier(
        &mut self,
        group: u8,
        order: usize,
        limit_tier: u8,
        candidate: Candidate<'a>,
    ) {
        let found = self.found;
        self.found += 1;
        // The best tier is 0, so a match cannot rank before this.
        let max_tier = match self.bound {
            None => limit_tier,
            Some(bound) => {
                if (0, group, order, found) > bound {
                    return;
                }
                let by_bound = if (2, group, order, found) <= bound {
                    2
                } else if (1, group, order, found) <= bound {
                    1
                } else {
                    0
                };
                by_bound.min(limit_tier)
            }
        };
        let Some(tier) = tier_for(
            candidate.name(),
            &self.wanted,
            self.wanted_ascii.as_deref(),
            max_tier,
        ) else {
            return;
        };
        let rank = (tier, group, order, found);
        if self.bound.is_some_and(|bound| rank > bound) {
            return;
        }
        self.candidates.push((rank, candidate));
        if self.candidates.len() >= 2 * MAX_ITEMS {
            self.trim();
        }
    }

    /// Keeps only the `MAX_ITEMS` best matches.
    fn trim(&mut self) {
        self.candidates
            .select_nth_unstable_by_key(MAX_ITEMS - 1, |(rank, _)| *rank);
        self.candidates.truncate(MAX_ITEMS);
        self.bound = self.candidates.iter().map(|(rank, _)| *rank).max();
    }

    /// Visible CTEs in `Place::Relation` (group 0, before schemas and tables).
    fn visible_ctes(&mut self) {
        let mut seen: Vec<&'a str> = Vec::new();
        for (order, &cte_id) in self.request.visible_ctes.iter().enumerate() {
            let Some(cte) = self.request.ctes.get(cte_id) else {
                continue;
            };
            if seen
                .iter()
                .any(|known| same_ident(known, &cte.name, self.database_type))
            {
                continue;
            }
            seen.push(&cte.name);
            self.push(0, order, Candidate::Cte(&cte.name));
        }
    }

    /// Dialect built-in functions matching the prefix (group 3, tier 0 only).
    fn push_functions(&mut self) {
        let funcs = dialect::functions(self.database_type);
        let Some(wanted_ascii) = self.wanted_ascii.as_deref() else {
            return;
        };
        let Ok(prefix) = std::str::from_utf8(wanted_ascii) else {
            return;
        };
        let start = funcs.partition_point(|f| *f < prefix);
        let end = funcs[start..].partition_point(|f| f.starts_with(prefix)) + start;
        for (offset, &func) in funcs[start..end].iter().enumerate() {
            if self
                .bound
                .is_some_and(|bound| (0, 3, offset, self.found) > bound)
            {
                break;
            }
            self.push_with_max_tier(3, offset, 0, Candidate::Function(func));
        }
    }

    /// Context-appropriate SQL keywords or cast types matching the prefix
    /// (group 4, tier 0 only).
    fn push_keywords(&mut self) {
        let (common, extra, detail) = dialect::keywords(
            self.request.context,
            self.request.column_start,
            self.database_type,
        );
        for (order, &word) in common.iter().chain(extra.iter()).enumerate() {
            if self
                .bound
                .is_some_and(|bound| (0, 4, order, self.found) > bound)
            {
                break;
            }
            self.push_with_max_tier(4, order, 0, Candidate::Keyword { word, detail });
        }
    }

    /// Finds the innermost visible CTE matching `name`.
    fn find_cte(&self, visible_ctes: &[usize], name: &str) -> Option<usize> {
        visible_ctes.iter().rev().copied().find(|&id| {
            self.request
                .ctes
                .get(id)
                .is_some_and(|cte| same_ident(&cte.name, name, self.database_type))
        })
    }

    /// Resolves a CTE by index with per-request memoization and cycle protection.
    /// Returns `(columns, hit_cycle)`.
    fn resolve_cte(
        &mut self,
        cte_id: usize,
        default_schema: &str,
        visiting_ctes: &mut Vec<usize>,
        record_needs: bool,
    ) -> (Vec<ResolvedColumn>, bool) {
        if visiting_ctes.contains(&cte_id) {
            return (Vec::new(), true);
        }
        if let Some(cached) = self.cte_cache.get(&(cte_id, record_needs)).or_else(|| {
            (!record_needs)
                .then(|| self.cte_cache.get(&(cte_id, true)))
                .flatten()
        }) {
            return (cached.clone(), false);
        }
        let Some(cte) = self.request.ctes.get(cte_id) else {
            return (Vec::new(), false);
        };
        visiting_ctes.push(cte_id);
        let (cols, hit_cycle) =
            self.resolve_virtual(cte, default_schema, visiting_ctes, record_needs);
        visiting_ctes.pop();
        if !hit_cycle {
            self.cte_cache.insert((cte_id, record_needs), cols.clone());
        }
        (cols, hit_cycle)
    }

    /// Resolves the projected columns of a CTE or derived subquery.
    /// Returns `(columns, hit_cycle)`.
    fn resolve_virtual(
        &mut self,
        vrel: &VirtualRelation,
        default_schema: &str,
        visiting_ctes: &mut Vec<usize>,
        record_needs: bool,
    ) -> (Vec<ResolvedColumn>, bool) {
        let mut raw: Vec<Option<ResolvedColumn>> = Vec::new();
        let mut hit_cycle = false;
        // Cache each source's columns once for `origin` lookups across all
        // projected columns of this virtual relation.
        let mut origin_cache: Vec<Option<Vec<ResolvedColumn>>> = vec![None; vrel.sources.len()];
        for projection in &vrel.projections {
            match projection {
                Projection::All => {
                    for source in &vrel.sources {
                        let (cols, cycle) = self.resolve_source_ref(
                            source,
                            &vrel.subqueries,
                            &vrel.visible_ctes,
                            default_schema,
                            visiting_ctes,
                            record_needs,
                        );
                        hit_cycle |= cycle;
                        raw.extend(cols.into_iter().map(Some));
                    }
                }
                Projection::QualifiedAll { schema, qualifier } => {
                    for source in &vrel.sources {
                        if !self.source_ref_matches(source, schema.as_deref(), qualifier) {
                            continue;
                        }
                        let (cols, cycle) = self.resolve_source_ref(
                            source,
                            &vrel.subqueries,
                            &vrel.visible_ctes,
                            default_schema,
                            visiting_ctes,
                            record_needs,
                        );
                        hit_cycle |= cycle;
                        raw.extend(cols.into_iter().map(Some));
                        break;
                    }
                }
                Projection::Column { name, origin, .. } => {
                    let meta = origin.as_ref().and_then(|origin| {
                        let (found, cycle) = self.lookup_origin_column(
                            origin,
                            &vrel.sources,
                            &vrel.subqueries,
                            &vrel.visible_ctes,
                            default_schema,
                            visiting_ctes,
                            &mut origin_cache,
                        );
                        hit_cycle |= cycle;
                        found
                    });
                    let (data_type, relation, comment) = match meta {
                        Some(found) => (found.data_type, found.relation, found.comment),
                        None => (String::new(), None, None),
                    };
                    raw.push(Some(ResolvedColumn {
                        name: name.clone(),
                        data_type,
                        relation,
                        comment,
                    }));
                }
                Projection::Unnamed => raw.push(None),
            }
        }
        let combined: Vec<ResolvedColumn> = if let Some(explicit) = &vrel.explicit_columns {
            let mut out = Vec::with_capacity(explicit.len().max(raw.len()));
            for (i, name) in explicit.iter().enumerate() {
                match raw.get(i).and_then(Option::as_ref) {
                    Some(found) => out.push(ResolvedColumn {
                        name: name.clone(),
                        data_type: found.data_type.clone(),
                        relation: found.relation.clone(),
                        comment: found.comment.clone(),
                    }),
                    None => out.push(ResolvedColumn {
                        name: name.clone(),
                        data_type: String::new(),
                        relation: None,
                        comment: None,
                    }),
                }
            }
            // Retain any projected columns beyond a shorter explicit CTE
            // column list (permitted by PostgreSQL).
            if raw.len() > explicit.len() {
                out.extend(raw.into_iter().skip(explicit.len()).flatten());
            }
            out
        } else {
            raw.into_iter().flatten().collect()
        };
        let mut deduped: Vec<ResolvedColumn> = Vec::with_capacity(combined.len());
        for col in combined {
            if !deduped
                .iter()
                .any(|known| same_ident(&known.name, &col.name, self.database_type))
            {
                deduped.push(col);
            }
        }
        (deduped, hit_cycle)
    }

    fn source_ref_matches(
        &self,
        source: &SourceRef,
        schema: Option<&str>,
        qualifier: &str,
    ) -> bool {
        match source {
            SourceRef::Subquery { alias, .. } => {
                schema.is_none() && same_ident(alias, qualifier, self.database_type)
            }
            SourceRef::Named(src) => {
                let schema_ok = match (schema, src.schema.as_deref()) {
                    (Some(a), Some(b)) => same_ident(a, b, self.database_type),
                    (Some(_), None) => false,
                    (None, _) => true,
                };
                schema_ok
                    && (same_ident(src.qualifier(), qualifier, self.database_type)
                        || same_ident(&src.name, qualifier, self.database_type))
            }
        }
    }

    fn resolve_source_ref(
        &mut self,
        source: &SourceRef,
        subqueries: &[VirtualRelation],
        visible_ctes: &[usize],
        default_schema: &str,
        visiting_ctes: &mut Vec<usize>,
        record_needs: bool,
    ) -> (Vec<ResolvedColumn>, bool) {
        match source {
            SourceRef::Subquery { subquery, .. } => {
                let Some(sub) = subqueries.get(*subquery) else {
                    return (Vec::new(), false);
                };
                self.resolve_virtual(sub, default_schema, visiting_ctes, record_needs)
            }
            SourceRef::Named(src) => {
                if src.schema.is_none()
                    && let Some(cte_id) = self.find_cte(visible_ctes, &src.name)
                {
                    return self.resolve_cte(cte_id, default_schema, visiting_ctes, record_needs);
                }
                let schema = src.schema.as_deref().unwrap_or(default_schema);
                let Some((schema_name, schema_node, name, relation)) =
                    self.relation(schema, &src.name, record_needs)
                else {
                    return (Vec::new(), false);
                };
                let Some(columns) = &relation.columns else {
                    if record_needs {
                        self.completion.need(
                            Need::Columns(schema_name.clone(), name.clone()),
                            relation.error.clone(),
                        );
                    }
                    return (Vec::new(), false);
                };
                self.mark_stale(schema_name, schema_node.fetched_at.min(relation.fetched_at));
                (
                    columns
                        .iter()
                        .map(|col| ResolvedColumn {
                            name: col.name.clone(),
                            data_type: col.data_type.clone(),
                            relation: Some((schema_name.clone(), name.clone())),
                            comment: col.comment.clone(),
                        })
                        .collect(),
                    false,
                )
            }
        }
    }

    /// Best-effort lookup of a projected column's origin type/comment/relation
    /// from its `FROM`/`JOIN` sources without triggering catalog fetches.
    #[allow(clippy::too_many_arguments)]
    fn lookup_origin_column(
        &mut self,
        origin: &ColumnOrigin,
        sources: &[SourceRef],
        subqueries: &[VirtualRelation],
        visible_ctes: &[usize],
        default_schema: &str,
        visiting_ctes: &mut Vec<usize>,
        origin_cache: &mut [Option<Vec<ResolvedColumn>>],
    ) -> (Option<ResolvedColumn>, bool) {
        let mut hit_cycle = false;
        for (idx, source) in sources.iter().enumerate() {
            if let Some(qualifier) = origin.qualifier.as_deref()
                && !self.source_ref_matches(source, None, qualifier)
            {
                continue;
            }
            if origin_cache[idx].is_none() {
                let (cols, cycle) = self.resolve_source_ref(
                    source,
                    subqueries,
                    visible_ctes,
                    default_schema,
                    visiting_ctes,
                    false,
                );
                hit_cycle |= cycle;
                origin_cache[idx] = Some(cols);
            }
            if let Some(cols) = origin_cache[idx].as_ref()
                && let Some(found) = cols
                    .iter()
                    .find(|col| same_ident(&col.name, &origin.column, self.database_type))
            {
                return (Some(found.clone()), hit_cycle);
            }
        }
        (None, hit_cycle)
    }

    fn push_virtual_columns(
        &mut self,
        columns: Vec<ResolvedColumn>,
        qualify: impl Fn(&str) -> Option<Qualify<'a>>,
    ) {
        for (order, column) in columns.into_iter().enumerate() {
            if self
                .bound
                .is_some_and(|bound| (0, 2, order, self.found) > bound)
            {
                break;
            }
            let qualify = qualify(&column.name);
            self.push(2, order, Candidate::VirtualColumn { column, qualify });
        }
    }

    /// The tables and views of `schema`, skipping unqualified names shadowed by
    /// a visible CTE when in `Place::Relation`.
    fn relations(&mut self, schema: &str) {
        let Some((schema_name, node)) = self.schema(schema) else {
            return;
        };
        let check_ctes =
            self.request.place == Place::Relation && !self.request.visible_ctes.is_empty();
        self.relations_in_filtered(schema_name, node, check_ctes);
    }

    fn relations_in(&mut self, schema_name: &'a String, node: &'a Schema) {
        self.relations_in_filtered(schema_name, node, false);
    }

    fn relations_in_filtered(
        &mut self,
        schema_name: &'a String,
        node: &'a Schema,
        skip_shadowed_ctes: bool,
    ) {
        let Some(relations) = &node.relations else {
            self.completion
                .need(Need::Relations(schema_name.clone()), node.error.clone());
            return;
        };
        self.mark_stale(schema_name, node.fetched_at);
        for (order, (name, relation)) in relations.iter().enumerate() {
            if skip_shadowed_ctes && self.find_cte(&self.request.visible_ctes, name).is_some() {
                continue;
            }
            if self
                .bound
                .is_some_and(|bound| (0, 2, order, self.found) > bound)
            {
                break;
            }
            self.push(
                2,
                order,
                Candidate::Relation {
                    schema: schema_name,
                    name,
                    relation,
                },
            );
        }
    }

    /// Resolves a qualified single-part alias/source in active `sources` +
    /// `subqueries`. Returns `true` if a matching source was found (and handled).
    fn qualified_from_active(
        &mut self,
        last: &str,
        sources: &'a [Source],
        subqueries: &'a [VirtualRelation],
        visible_ctes: &[usize],
        default_schema: &str,
    ) -> bool {
        if let Some(sub) = subqueries
            .iter()
            .find(|sub| same_ident(&sub.name, last, self.database_type))
        {
            let mut visiting = Vec::new();
            let (cols, _) = self.resolve_virtual(sub, default_schema, &mut visiting, true);
            self.push_virtual_columns(cols, |_| None);
            return true;
        }
        if let Some(source) = sources
            .iter()
            .find(|source| same_ident(source.qualifier(), last, self.database_type))
        {
            return self.emit_qualified_named(source, visible_ctes, default_schema);
        }
        false
    }

    /// Resolves a qualified single-part alias/source in correlated outer
    /// scopes, preserving each outer source's defining `visible_ctes`.
    fn qualified_from_outer(
        &mut self,
        last: &str,
        outer_sources: &'a [OuterSource],
        outer_subqueries: &'a [VirtualRelation],
        default_schema: &str,
    ) -> bool {
        if let Some(sub) = outer_subqueries
            .iter()
            .find(|sub| same_ident(&sub.name, last, self.database_type))
        {
            let mut visiting = Vec::new();
            let (cols, _) = self.resolve_virtual(sub, default_schema, &mut visiting, true);
            self.push_virtual_columns(cols, |_| None);
            return true;
        }
        if let Some(outer) = outer_sources
            .iter()
            .find(|outer| same_ident(outer.source.qualifier(), last, self.database_type))
        {
            return self.emit_qualified_named(&outer.source, &outer.visible_ctes, default_schema);
        }
        false
    }

    fn emit_qualified_named(
        &mut self,
        source: &Source,
        visible_ctes: &[usize],
        default_schema: &str,
    ) -> bool {
        if source.schema.is_none()
            && let Some(cte_id) = self.find_cte(visible_ctes, &source.name)
        {
            let mut visiting = Vec::new();
            let (cols, _) = self.resolve_cte(cte_id, default_schema, &mut visiting, true);
            self.push_virtual_columns(cols, |_| None);
            return true;
        }
        let schema = source.schema.as_deref().unwrap_or(default_schema);
        self.columns(schema, &source.name, None);
        true
    }

    fn qualified(&mut self, parts: &[String], relation_place: bool, default_schema: &str) {
        let request = self.request;
        let last = parts.last().map(String::as_str).unwrap_or_default();
        if !relation_place && parts.len() == 1 {
            if self.qualified_from_active(
                last,
                &request.sources,
                &request.subqueries,
                &request.visible_ctes,
                default_schema,
            ) {
                return;
            }
            if self.qualified_from_outer(
                last,
                &request.outer_sources,
                &request.outer_subqueries,
                default_schema,
            ) {
                return;
            }
            if let Some(cte_id) = self.find_cte(&request.visible_ctes, last) {
                let mut visiting = Vec::new();
                let (cols, _) = self.resolve_cte(cte_id, default_schema, &mut visiting, true);
                self.push_virtual_columns(cols, |_| None);
                return;
            }
        }
        if self.catalog.is_none() {
            self.need_schemas();
            return;
        }
        if parts.len() >= 2 {
            let schema = &parts[parts.len() - 2];
            if let Some((schema_name, schema_node, name, relation)) =
                self.relation(schema, last, true)
            {
                self.columns_for_relation(
                    schema_name,
                    schema_node.fetched_at,
                    name,
                    relation,
                    |_| None,
                );
                return;
            }
        }
        if let Some((schema_name, node)) = self.schema(last) {
            if node
                .relations
                .as_ref()
                .is_some_and(|relations| relations.is_empty())
            {
                self.completion.empty_schema = Some(schema_name.clone());
            }
            self.relations_in(schema_name, node);
        } else if !relation_place
            && parts.len() == 1
            && let Some((schema_name, schema_node, name, relation)) =
                self.relation(default_schema, last, true)
        {
            self.columns_for_relation(schema_name, schema_node.fetched_at, name, relation, |_| {
                None
            });
        }
    }

    fn resolve_statement_named(
        &mut self,
        source: &'a Source,
        visible_ctes: &[usize],
        default_schema: &str,
        resolved: &mut Vec<ResolvedSource<'a>>,
        seen_catalog: &mut Vec<(&'a String, &'a String, &'a str)>,
        seen_virtual: &mut Vec<&'a str>,
    ) {
        if source.schema.is_none()
            && let Some(cte_id) = self.find_cte(visible_ctes, &source.name)
        {
            let qualifier = source.qualifier();
            if seen_virtual
                .iter()
                .any(|known| same_ident(known, qualifier, self.database_type))
            {
                return;
            }
            seen_virtual.push(qualifier);
            let mut visiting = Vec::new();
            let (columns, _) = self.resolve_cte(cte_id, default_schema, &mut visiting, true);
            resolved.push(ResolvedSource::Virtual { qualifier, columns });
            return;
        }
        let schema = source.schema.as_deref().unwrap_or(default_schema);
        let Some((schema_name, schema_node, name, relation)) =
            self.relation(schema, &source.name, true)
        else {
            return;
        };
        // A subquery can name the same relation with the same
        // qualifier. Its columns show once. Postgres names are already
        // folded, and keep the case of their quotes.
        let key = (schema_name, name, source.qualifier());
        let postgres = self.database_type == DatabaseType::Postgres;
        if seen_catalog.iter().any(|known| {
            known.0 == key.0
                && known.1 == key.1
                && if postgres {
                    known.2 == key.2
                } else {
                    known.2.eq_ignore_ascii_case(key.2)
                }
        }) {
            return;
        }
        seen_catalog.push(key);
        resolved.push(ResolvedSource::Catalog {
            qualifier: source.qualifier(),
            schema_name,
            schema_fetched: schema_node.fetched_at,
            name,
            relation,
        });
    }

    fn resolve_statement_subquery(
        &mut self,
        sub: &'a VirtualRelation,
        default_schema: &str,
        resolved: &mut Vec<ResolvedSource<'a>>,
        seen_virtual: &mut Vec<&'a str>,
    ) {
        let qualifier = sub.name.as_str();
        if seen_virtual
            .iter()
            .any(|known| same_ident(known, qualifier, self.database_type))
        {
            return;
        }
        seen_virtual.push(qualifier);
        let mut visiting = Vec::new();
        let (columns, _) = self.resolve_virtual(sub, default_schema, &mut visiting, true);
        resolved.push(ResolvedSource::Virtual { qualifier, columns });
    }

    /// The columns of the relations, CTEs, and derived subqueries of the
    /// active query block (plus outer sources for correlated subqueries).
    fn statement_columns(&mut self, default_schema: &str) {
        let request = self.request;
        let mut resolved: Vec<ResolvedSource<'a>> = Vec::new();
        let mut seen_catalog: Vec<(&'a String, &'a String, &'a str)> = Vec::new();
        let mut seen_virtual: Vec<&'a str> = Vec::new();

        if request.scope_order.is_empty() {
            for source in &request.sources {
                self.resolve_statement_named(
                    source,
                    &request.visible_ctes,
                    default_schema,
                    &mut resolved,
                    &mut seen_catalog,
                    &mut seen_virtual,
                );
            }
            for sub in &request.subqueries {
                self.resolve_statement_subquery(
                    sub,
                    default_schema,
                    &mut resolved,
                    &mut seen_virtual,
                );
            }
        } else {
            for &entry in &request.scope_order {
                match entry {
                    ScopeSource::Named(i) => {
                        if let Some(source) = request.sources.get(i) {
                            self.resolve_statement_named(
                                source,
                                &request.visible_ctes,
                                default_schema,
                                &mut resolved,
                                &mut seen_catalog,
                                &mut seen_virtual,
                            );
                        }
                    }
                    ScopeSource::Subquery(i) => {
                        if let Some(sub) = request.subqueries.get(i) {
                            self.resolve_statement_subquery(
                                sub,
                                default_schema,
                                &mut resolved,
                                &mut seen_virtual,
                            );
                        }
                    }
                }
            }
        }
        // Include outer sources from correlated enclosing queries, each using
        // its own defining CTE scope.
        for outer in &request.outer_sources {
            self.resolve_statement_named(
                &outer.source,
                &outer.visible_ctes,
                default_schema,
                &mut resolved,
                &mut seen_catalog,
                &mut seen_virtual,
            );
        }
        for sub in &request.outer_subqueries {
            self.resolve_statement_subquery(sub, default_schema, &mut resolved, &mut seen_virtual);
        }

        // For each column name, without regard to ASCII letter case: the
        // first source that has it, and whether another source has it too.
        let mut owners: HashMap<NoCase<'_>, (usize, bool)> = HashMap::new();
        if resolved.len() > 1 {
            let filter_wanted = !self.wanted.is_empty();
            for (index, source) in resolved.iter().enumerate() {
                match source {
                    ResolvedSource::Catalog { relation, .. } => {
                        let Some(columns) = relation.columns.as_deref() else {
                            continue;
                        };
                        for column in columns {
                            if filter_wanted
                                && tier_for(
                                    &column.name,
                                    &self.wanted,
                                    self.wanted_ascii.as_deref(),
                                    2,
                                )
                                .is_none()
                            {
                                continue;
                            }
                            owners
                                .entry(NoCase(&column.name))
                                .and_modify(|(first, shared)| *shared |= *first != index)
                                .or_insert((index, false));
                        }
                    }
                    ResolvedSource::Virtual { columns, .. } => {
                        for column in columns {
                            if filter_wanted
                                && tier_for(
                                    &column.name,
                                    &self.wanted,
                                    self.wanted_ascii.as_deref(),
                                    2,
                                )
                                .is_none()
                            {
                                continue;
                            }
                            owners
                                .entry(NoCase(&column.name))
                                .and_modify(|(first, shared)| *shared |= *first != index)
                                .or_insert((index, false));
                        }
                    }
                }
            }
        }
        let several = resolved.len() > 1;
        // Collect owned keys into an O(1) lookup set to release borrow of
        // `resolved` before consuming `Virtual { columns }`.
        let shared_names: HashSet<String> = owners
            .into_iter()
            .filter_map(|(name, (_, is_shared))| is_shared.then(|| name.0.to_ascii_lowercase()))
            .collect();
        let is_shared = |column: &str| {
            if shared_names.is_empty() {
                false
            } else if column.bytes().all(|b| !b.is_ascii_uppercase()) {
                shared_names.contains(column)
            } else {
                shared_names.contains(&column.to_ascii_lowercase())
            }
        };
        for source in resolved {
            match source {
                ResolvedSource::Catalog {
                    qualifier,
                    schema_name,
                    schema_fetched,
                    name,
                    relation,
                } => {
                    self.columns_for_relation(
                        schema_name,
                        schema_fetched,
                        name,
                        relation,
                        |column| {
                            if is_shared(column) {
                                Some(Qualify::Prefix(qualifier))
                            } else if several {
                                Some(Qualify::Tag(qualifier))
                            } else {
                                None
                            }
                        },
                    );
                }
                ResolvedSource::Virtual { qualifier, columns } => {
                    self.push_virtual_columns(columns, |column| {
                        if is_shared(column) {
                            Some(Qualify::Prefix(qualifier))
                        } else if several {
                            Some(Qualify::Tag(qualifier))
                        } else {
                            None
                        }
                    });
                }
            }
        }
    }

    fn columns(&mut self, schema: &str, relation: &str, qualifier: Option<Qualify<'a>>) {
        let Some((schema_name, schema_node, name, node)) = self.relation(schema, relation, true)
        else {
            return;
        };
        self.columns_for_relation(schema_name, schema_node.fetched_at, name, node, |_| {
            qualifier
        });
    }

    fn columns_for_relation(
        &mut self,
        schema_name: &'a String,
        schema_fetched: Option<u64>,
        name: &'a String,
        node: &'a Relation,
        qualify: impl Fn(&str) -> Option<Qualify<'a>>,
    ) {
        let Some(columns) = &node.columns else {
            self.completion.need(
                Need::Columns(schema_name.clone(), name.clone()),
                node.error.clone(),
            );
            return;
        };
        self.mark_stale(schema_name, schema_fetched.min(node.fetched_at));
        for (order, column) in columns.iter().enumerate() {
            if self
                .bound
                .is_some_and(|bound| (0, 2, order, self.found) > bound)
            {
                break;
            }
            self.push(
                2,
                order,
                Candidate::Column {
                    schema: schema_name,
                    relation: name,
                    column,
                    qualify: qualify(&column.name),
                },
            );
        }
    }

    fn finish(mut self) -> Completion {
        self.candidates.sort_unstable_by_key(|(rank, _)| *rank);
        self.candidates.truncate(MAX_ITEMS);
        // "Empty" can be old: a stale empty schema in the list gets the
        // stale footer. Only the kept schemas are checked. They come first,
        // in catalog order, as schemas are found before names.
        let mut empty: Vec<(usize, &'a str)> = self
            .candidates
            .iter()
            .filter_map(|(rank, candidate)| match *candidate {
                Candidate::Schema(name, true) => Some((rank.3, name)),
                _ => None,
            })
            .collect();
        if !empty.is_empty()
            && let Some(catalog) = self.catalog
        {
            empty.sort_unstable();
            let later = std::mem::take(&mut self.completion.stale);
            for (_, name) in empty {
                if let Some(node) = catalog.schemas.get(name) {
                    self.mark_stale(name, node.fetched_at);
                }
            }
            for schema in later {
                if !self.completion.stale.contains(&schema) {
                    self.completion.stale.push(schema);
                }
            }
        }
        let prefix = &self.request.prefix;
        let database_type = self.database_type;
        let keyword_case = self.keyword_case;
        self.completion.items = self
            .candidates
            .iter()
            .map(|(_, candidate)| candidate.item(prefix, database_type, keyword_case))
            .collect();
        // A stale schema matters only when the list shows names from it,
        // or shows that it is empty.
        let items = &self.completion.items;
        let empty_schema = self.completion.empty_schema.as_deref();
        self.completion.stale.retain(|schema| {
            empty_schema == Some(schema.as_str())
                || items.iter().any(|item| {
                    item.relation.as_ref().is_some_and(|(of, _)| of == schema)
                        || (item.empty && item.name == *schema)
                })
        });
        self.completion
    }
}

#[derive(Clone, Copy)]
enum Qualify<'a> {
    /// Insert and show the column as `qualifier.column`.
    Prefix(&'a str),
    /// Show the source as a tag.
    Tag(&'a str),
}

/// A name that equals another name without regard to ASCII letter case, as
/// [`str::eq_ignore_ascii_case`] compares them.
struct NoCase<'a>(&'a str);

impl PartialEq for NoCase<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(other.0)
    }
}

impl Eq for NoCase<'_> {}

impl Hash for NoCase<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let mut buffer = [0u8; 32];
        for chunk in self.0.as_bytes().chunks(buffer.len()) {
            for (to, from) in buffer.iter_mut().zip(chunk) {
                *to = from.to_ascii_lowercase();
            }
            state.write(&buffer[..chunk.len()]);
        }
        state.write_u8(0xff);
    }
}

/// A character as [`fuzzy`] compares it: the first character of its
/// lowercase form.
fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

#[cfg(test)]
fn tier(name: &str, wanted: &[char]) -> Option<u8> {
    let wanted_ascii = wanted
        .iter()
        .all(char::is_ascii)
        .then(|| wanted.iter().map(|&c| c as u8).collect::<Vec<u8>>());
    tier_for(name, wanted, wanted_ascii.as_deref(), 2)
}

/// The tier that [`fuzzy`] gives `name` for the characters `wanted` of a
/// prefix, without the offsets of the matched characters. Stops searching once
/// no tier `<= max_tier` can match. Does not allocate for names of up to 64
/// characters.
fn tier_for(name: &str, wanted: &[char], wanted_ascii: Option<&[u8]>, max_tier: u8) -> Option<u8> {
    if wanted.is_empty() {
        return Some(0);
    }
    if name.is_ascii() {
        let wanted_bytes = wanted_ascii?;
        return tier_ascii(name.as_bytes(), wanted_bytes, max_tier);
    }
    let mut chars = ['\0'; 64];
    let mut count = 0;
    for c in name.chars() {
        let Some(slot) = chars.get_mut(count) else {
            let long: Vec<char> = name.chars().map(lower).collect();
            return tier_of(long.len(), |index| long[index], wanted, max_tier);
        };
        *slot = lower(c);
        count += 1;
    }
    tier_of(count, |index| chars[index], wanted, max_tier)
}

fn tier_ascii(bytes: &[u8], wanted: &[u8], max_tier: u8) -> Option<u8> {
    let wlen = wanted.len();
    if bytes.len() < wlen {
        return None;
    }
    if bytes[..wlen]
        .iter()
        .zip(wanted)
        .all(|(&b, &w)| b.to_ascii_lowercase() == w)
    {
        return Some(0);
    }
    if max_tier == 0 {
        return None;
    }
    let first = wanted[0];
    let last_start = bytes.len() - wlen;
    if last_start >= 1 {
        let tail = &wanted[1..];
        for start in 1..=last_start {
            if bytes[start].to_ascii_lowercase() == first
                && bytes[start + 1..start + wlen]
                    .iter()
                    .zip(tail)
                    .all(|(&b, &w)| b.to_ascii_lowercase() == w)
            {
                return Some(1);
            }
        }
    }
    if max_tier == 1 || bytes[0].to_ascii_lowercase() != first {
        return None;
    }
    let mut next = 1;
    for &b in &bytes[1..] {
        if b.to_ascii_lowercase() == wanted[next] {
            next += 1;
            if next == wlen {
                return Some(2);
            }
        }
    }
    None
}

/// [`tier_for`] of the `len` characters that `at` gives.
fn tier_of(len: usize, at: impl Fn(usize) -> char, wanted: &[char], max_tier: u8) -> Option<u8> {
    if len < wanted.len() {
        return None;
    }
    let starts_at = |start: usize| {
        wanted
            .iter()
            .enumerate()
            .all(|(index, want)| at(start + index) == *want)
    };
    if starts_at(0) {
        return Some(0);
    }
    if max_tier == 0 {
        return None;
    }
    let last_start = len - wanted.len();
    if last_start >= 1 && (1..=last_start).any(starts_at) {
        return Some(1);
    }
    if max_tier == 1 || at(0) != wanted[0] {
        return None;
    }
    let mut next = 1;
    for index in 1..len {
        if at(index) == wanted[next] {
            next += 1;
            if next == wanted.len() {
                return Some(2);
            }
        }
    }
    None
}

/// How `name` matches `prefix`, without regard to letter case: 0 for a
/// prefix, 1 for a part of the name, 2 for characters in order. Returns the
/// byte offsets of the matched characters in `name`.
pub fn fuzzy(name: &str, prefix: &str) -> Option<(u8, Vec<usize>)> {
    if prefix.is_empty() {
        return Some((0, Vec::new()));
    }
    let chars: Vec<(usize, char)> = name.char_indices().map(|(i, c)| (i, lower(c))).collect();
    let wanted: Vec<char> = prefix.chars().map(lower).collect();
    let contiguous = |start: usize| {
        wanted.len() <= chars.len() - start
            && wanted
                .iter()
                .zip(&chars[start..])
                .all(|(want, (_, c))| want == c)
    };
    if contiguous(0) {
        return Some((0, chars[..wanted.len()].iter().map(|(i, _)| *i).collect()));
    }
    if let Some(start) = (1..chars.len()).find(|start| contiguous(*start)) {
        return Some((
            1,
            chars[start..start + wanted.len()]
                .iter()
                .map(|(i, _)| *i)
                .collect(),
        ));
    }
    // Characters in order. The first character must start the name, so a
    // match stays close to what the user typed.
    if chars.first().map(|(_, c)| *c) != wanted.first().copied() {
        return None;
    }
    let mut matches = Vec::with_capacity(wanted.len());
    let mut want = wanted.iter().peekable();
    for (i, c) in &chars {
        if want.peek() == Some(&c) {
            matches.push(*i);
            want.next();
        }
    }
    want.peek().is_none().then_some((2, matches))
}

/// `name` for SQL: without quotes when it can be, else quoted in the dialect.
pub fn sql_name(name: &str, database_type: DatabaseType) -> String {
    let plain = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !is_sorted_word(name, &RESERVED)
        && !is_sorted_word(name, reserved_in(database_type))
        // Postgres and Trino fold names without quotes to lowercase.
        && (database_type == DatabaseType::Kyuubi || !name.chars().any(|c| c.is_ascii_uppercase()));
    if plain {
        name.to_owned()
    } else {
        database_type.quote_identifier(name)
    }
}

#[cfg(test)]
#[test]
fn reserved_tables_are_strictly_sorted() {
    assert!(RESERVED.windows(2).all(|pair| pair[0] < pair[1]));
    for db in [
        DatabaseType::Kyuubi,
        DatabaseType::Postgres,
        DatabaseType::Trino,
    ] {
        let extra = reserved_in(db);
        assert!(extra.windows(2).all(|pair| pair[0] < pair[1]), "{db:?}");
    }
}

#[cfg(test)]
mod tests;
