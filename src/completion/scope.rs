//! Scope, CTE, subquery, and clause-context analysis for a single SQL
//! statement around the cursor.
//!
//! Everything here works purely on the statement's lexer tokens in linear time
//! (using a precomputed parenthesis match table), handles incomplete or
//! unclosed SQL while the user types, and never touches the database.

use super::{CLAUSE_WORDS, NOT_ALIAS, RESERVED, Source, Token, is_sorted_word, is_word};
use crate::model::DatabaseType;
use crate::sql::{Kind, name_part};
use std::ops::Range;

/// Whether a virtual relation comes from a CTE or a derived subquery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VirtualKind {
    Cte,
    Subquery,
}

/// The origin of a simple column reference projected by a CTE or subquery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnOrigin {
    pub qualifier: Option<String>,
    pub column: String,
}

/// One item in the `SELECT` list of a CTE or derived subquery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Projection {
    /// `SELECT *`
    All,
    /// `SELECT qualifier.*` or `SELECT schema.table.*`
    QualifiedAll {
        schema: Option<String>,
        qualifier: String,
    },
    /// A named column or aliased expression.
    Column {
        name: String,
        origin: Option<ColumnOrigin>,
        /// The name token in the SQL: the alias, or the last part of the
        /// column reference.
        range: Option<Range<usize>>,
    },
    /// An unnamed expression (such as `1` or `a + b`) kept as a positional
    /// slot for explicit CTE column lists (`WITH c (x, y) AS (SELECT 1, col)`).
    Unnamed,
}

/// A source referenced inside a `FROM` or `JOIN` clause.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceRef {
    /// A named table, view, or CTE.
    Named(Source),
    /// A derived subquery `(SELECT ...) [AS] alias`, indexed into the owning
    /// block's `subqueries` list.
    Subquery { subquery: usize, alias: String },
}

/// A CTE or derived subquery defined in the statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualRelation {
    pub name: String,
    pub kind: VirtualKind,
    /// The CTE name or the subquery alias token in the SQL.
    pub name_range: Option<Range<usize>>,
    /// Explicit column names from `WITH cte (a, b) AS (...)`, if present.
    pub explicit_columns: Option<Vec<String>>,
    /// The tokens of `explicit_columns` in the SQL, in the same order.
    pub explicit_ranges: Vec<Range<usize>>,
    /// Projected items from the first branch of the query body.
    pub projections: Vec<Projection>,
    /// Sources in the first branch's `FROM`/`JOIN` clause.
    pub sources: Vec<SourceRef>,
    /// Indices into [`super::Request::ctes`] visible inside this relation.
    pub visible_ctes: Vec<usize>,
    /// Derived subqueries referenced by `sources`.
    pub subqueries: Vec<VirtualRelation>,
    /// For a subquery of an enclosing query block, as
    /// [`OuterSource::level`] gives it. 0 elsewhere.
    pub outer_level: usize,
}

/// One source in the cursor's active scope, preserving `FROM`/`JOIN` order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeSource {
    /// Index into `Request::sources`.
    Named(usize),
    /// Index into `Request::subqueries`.
    Subquery(usize),
}

/// Which SQL clause encloses an expression position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clause {
    Select,
    From,
    On,
    Where,
    GroupBy,
    Having,
    OrderBy,
    Qualify,
    Set,
    Other,
}

/// Context at the cursor for keyword and function suggestions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClauseContext {
    /// Start of a statement, after a set operator (`UNION`, `INTERSECT`,
    /// `EXCEPT`), or at the start of a CTE body `AS (`.
    StatementStart,
    /// Immediately after `WITH` at the start of a CTE clause (`RECURSIVE`).
    AfterWith,
    /// Immediately after a CTE name or its column list (`AS`).
    AfterCteName,
    /// After `FROM`, `JOIN`, `INTO`, `UPDATE`, `TABLE`, or `,` in `FROM`.
    Relation,
    /// In a `FROM`/`JOIN` clause after a relation/alias.
    AfterRelation {
        after_join_modifier: bool,
        after_outer: bool,
    },
    /// Immediately after `GROUP`, `ORDER`, or `PARTITION` (`BY`).
    AfterByKeyword,
    /// Immediately after `IS` or `IS NOT`.
    AfterIs { after_not: bool },
    /// Inside `CAST(... AS |)`, `TRY_CAST(... AS |)`, or after Postgres `::`.
    CastType,
    /// Inside an expression clause (`SELECT`, `WHERE`, `ON`, `HAVING`, etc.).
    Expression {
        clause: Clause,
        /// Whether the cursor is right after an open `(` that can begin a
        /// subquery (e.g. `IN (` or `EXISTS (`), not a function call.
        subquery_start: bool,
    },
}

/// An outer named source visible to a correlated subquery, paired with the
/// CTEs that were visible where the source was declared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OuterSource {
    pub source: Source,
    pub visible_ctes: Vec<usize>,
    /// How many query blocks out the source is: 0 for the block right
    /// around the subquery at the cursor.
    pub level: usize,
}

/// Full scope analysis of one SQL statement at a cursor offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeAnalysis {
    /// Named `FROM`/`JOIN` sources in the cursor's active query block.
    pub sources: Vec<Source>,
    /// Derived subqueries in the cursor's active query block.
    pub subqueries: Vec<VirtualRelation>,
    /// Order of `sources` and `subqueries` in the active query block.
    pub scope_order: Vec<ScopeSource>,
    /// Outer named sources visible to a correlated subquery at the cursor.
    pub outer_sources: Vec<OuterSource>,
    /// Outer derived subqueries visible to a correlated subquery at the cursor.
    pub outer_subqueries: Vec<VirtualRelation>,
    /// All CTE definitions parsed in the statement.
    pub ctes: Vec<VirtualRelation>,
    /// Indices into `ctes` visible at the cursor.
    pub visible_ctes: Vec<usize>,
}

/// Words that end a `SELECT` projection list at depth 0.
const SELECT_END_WORDS: [&str; 14] = [
    "FROM",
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
    "INTO",
    "OFFSET",
    "FETCH",
];

/// Join modifier words that can directly precede `JOIN` or `OUTER JOIN`.
const JOIN_MODIFIERS: [&str; 7] = [
    "LEFT", "RIGHT", "FULL", "INNER", "CROSS", "NATURAL", "OUTER",
];

/// Words that cannot be an implicit projection alias without `AS`.
const NOT_PROJECTION_ALIAS: [&str; 9] = [
    "END", "NULL", "TRUE", "FALSE", "ASC", "DESC", "NULLS", "FIRST", "LAST",
];

/// Words that immediately precede an expression (so the next identifier is part
/// of the expression, not an implicit alias).
const EXPR_PREFIX_WORDS: [&str; 17] = [
    "AND", "OR", "NOT", "IS", "IN", "LIKE", "ILIKE", "RLIKE", "BETWEEN", "CASE", "WHEN", "THEN",
    "ELSE", "OVER", "FILTER", "DISTINCT", "ALL",
];

/// Single-character signs that precede an expression (not an implicit alias).
const EXPR_PREFIX_SIGNS: [&str; 13] = [
    "+", "-", "*", "/", "%", "|", "=", "<", ">", "!", ".", ":", "(",
];

/// Analyzes the SQL statement's CTEs, derived subqueries, and in-scope sources
/// at byte `offset`.
pub fn analyze(tokens: &[Token<'_>], offset: usize, database_type: DatabaseType) -> ScopeAnalysis {
    let significant: Vec<&Token<'_>> = tokens.iter().filter(|token| !token.is_blank()).collect();
    let match_end = matching_parens(&significant);
    let mut analyzer = Analyzer {
        significant: &significant,
        match_end: &match_end,
        offset,
        database_type,
        ctes: Vec::new(),
        active: None,
    };
    let mut visible = Vec::new();
    analyzer.analyze_cursor_block(0, significant.len(), &mut visible, &[], &[]);
    let active = analyzer.active.unwrap_or(ActiveScope {
        sources: Vec::new(),
        subqueries: Vec::new(),
        scope_order: Vec::new(),
        outer_sources: Vec::new(),
        outer_subqueries: Vec::new(),
        visible_ctes: visible,
    });
    ScopeAnalysis {
        sources: active.sources,
        subqueries: active.subqueries,
        scope_order: active.scope_order,
        outer_sources: active.outer_sources,
        outer_subqueries: active.outer_subqueries,
        ctes: analyzer.ctes,
        visible_ctes: active.visible_ctes,
    }
}

/// Computes the clause context at `index` (the token index at the start of the
/// dotted name at the cursor).
pub fn clause_context(
    tokens: &[Token<'_>],
    index: usize,
    relation: bool,
    database_type: DatabaseType,
) -> ClauseContext {
    if relation {
        return ClauseContext::Relation;
    }
    let before: Vec<&Token<'_>> = tokens[..index]
        .iter()
        .filter(|token| !token.is_blank())
        .collect();
    let Some(&previous) = before.last() else {
        return ClauseContext::StatementStart;
    };
    let prev2 = before.len().checked_sub(2).map(|i| before[i]);

    // Postgres `expr::type` cast operator.
    if database_type == DatabaseType::Postgres
        && previous.kind == Kind::Plain
        && previous.text == ":"
        && prev2.is_some_and(|tok| tok.kind == Kind::Plain && tok.text == ":")
    {
        return ClauseContext::CastType;
    }

    // `CAST(expr AS |)` or `TRY_CAST(expr AS |)`.
    if previous.is(&["AS"]) && inside_cast_paren(&before) {
        return ClauseContext::CastType;
    }

    // `WITH |` -> `RECURSIVE`.
    if previous.is(&["WITH"]) && is_cte_with(&before, before.len() - 1) {
        return ClauseContext::AfterWith;
    }

    // `WITH name |` or `WITH name (a, b) |` -> `AS`.
    if is_after_cte_name(&before, database_type) {
        return ClauseContext::AfterCteName;
    }

    // `IS |` or `IS NOT |`.
    if previous.is(&["IS"]) {
        return ClauseContext::AfterIs { after_not: false };
    }
    if previous.is(&["NOT"]) && prev2.is_some_and(|tok| tok.is(&["IS"])) {
        return ClauseContext::AfterIs { after_not: true };
    }

    // `GROUP |`, `ORDER |`, `PARTITION |` -> `BY`.
    if previous.is(&["GROUP", "ORDER", "PARTITION"]) {
        return ClauseContext::AfterByKeyword;
    }

    // After set operators (`UNION`, `UNION ALL`, `INTERSECT`, `EXCEPT`).
    if previous.is(&["UNION", "INTERSECT", "EXCEPT"])
        || (previous.is(&["ALL", "DISTINCT"])
            && prev2.is_some_and(|tok| tok.is(&["UNION", "INTERSECT", "EXCEPT"])))
    {
        return ClauseContext::StatementStart;
    }

    // Immediately after `(`: distinguish CTE body / derived subquery start from
    // expression/function parens.
    if previous.kind == Kind::Plain && previous.text == "(" {
        if prev2.is_none()
            || prev2.is_some_and(|tok| {
                tok.is(&[
                    "AS",
                    "MATERIALIZED",
                    "FROM",
                    "JOIN",
                    "UNION",
                    "INTERSECT",
                    "EXCEPT",
                    "ALL",
                ]) || (tok.kind == Kind::Plain && tok.text == "(")
            })
        {
            return ClauseContext::StatementStart;
        }
        let subquery_start = prev2.is_some_and(|tok| {
            tok.is(&[
                "IN", "EXISTS", "ANY", "SOME", "ALL", "WHERE", "AND", "OR", "NOT", "SELECT",
                "WHEN", "THEN", "ELSE", "ON", "HAVING", "QUALIFY",
            ]) || (tok.kind == Kind::Plain && matches!(tok.text, "=" | "<" | ">" | ","))
        });
        return ClauseContext::Expression {
            clause: current_clause(&before),
            subquery_start,
        };
    }

    // Inside a `FROM`/`JOIN` clause after a table name or alias.
    let clause = current_clause(&before);
    if clause == Clause::From {
        let after_outer = previous.is(&["OUTER", "INNER", "CROSS", "NATURAL"]);
        let after_join_modifier = previous.is(&JOIN_MODIFIERS);
        return ClauseContext::AfterRelation {
            after_join_modifier,
            after_outer,
        };
    }

    ClauseContext::Expression {
        clause,
        subquery_start: false,
    }
}

/// Whether `tokens[..]` ends inside the top-level parentheses of a `CAST(` or
/// `TRY_CAST(` call.
fn inside_cast_paren(before: &[&Token<'_>]) -> bool {
    let mut depth = 0usize;
    for i in (0..before.len()).rev() {
        let tok = before[i];
        if tok.kind != Kind::Plain {
            continue;
        }
        match tok.text {
            ")" => depth += 1,
            "(" if depth == 0 => {
                return i
                    .checked_sub(1)
                    .is_some_and(|prev| before[prev].is(&["CAST", "TRY_CAST"]));
            }
            "(" => depth -= 1,
            _ => {}
        }
    }
    false
}

/// Whether the `WITH` token at `with_idx` begins a CTE clause (as opposed to
/// `WITH TIME ZONE` or `WITH (options)`).
fn is_cte_with(before: &[&Token<'_>], with_idx: usize) -> bool {
    let prev = with_idx.checked_sub(1).map(|i| before[i]);
    match prev {
        None => true,
        Some(tok) => tok.is(&["AS"]) || (tok.kind == Kind::Plain && tok.text == "("),
    }
}

/// Whether `before` ends immediately after a CTE name (or its explicit column
/// list) where `AS` is expected: `WITH cte |`, `WITH RECURSIVE cte |`,
/// `WITH a AS (...), b |`, or `WITH cte (x, y) |`.
fn is_after_cte_name(before: &[&Token<'_>], database_type: DatabaseType) -> bool {
    let mut idx = before.len();
    if idx == 0 {
        return false;
    }
    // Optional explicit column list `(a, b)` right before cursor.
    if before[idx - 1].kind == Kind::Plain && before[idx - 1].text == ")" {
        let mut depth = 1usize;
        let mut pos = idx - 1;
        while pos > 0 && depth > 0 {
            pos -= 1;
            if before[pos].kind == Kind::Plain {
                if before[pos].text == ")" {
                    depth += 1;
                } else if before[pos].text == "(" {
                    depth -= 1;
                }
            }
        }
        if depth != 0 {
            return false;
        }
        idx = pos;
        if idx == 0 {
            return false;
        }
    }
    // Must be an identifier (not a reserved keyword like `RECURSIVE` or `AS`).
    let name_tok = before[idx - 1];
    if name_part(name_tok.text, name_tok.kind, database_type).is_none()
        || (name_tok.kind == Kind::Plain
            && (is_sorted_word(name_tok.text, &RESERVED)
                || name_tok.is(&["RECURSIVE", "MATERIALIZED"])))
    {
        return false;
    }
    idx -= 1;
    if idx == 0 {
        return false;
    }
    let prev = before[idx - 1];
    // `WITH name |` or `WITH RECURSIVE name |`
    if prev.is(&["WITH"]) && is_cte_with(before, idx - 1) {
        return true;
    }
    if prev.is(&["RECURSIVE"])
        && idx >= 2
        && before[idx - 2].is(&["WITH"])
        && is_cte_with(before, idx - 2)
    {
        return true;
    }
    // `WITH a AS (...), b |`: comma directly after `)` of an earlier CTE.
    if prev.kind == Kind::Plain
        && prev.text == ","
        && idx >= 2
        && before[idx - 2].kind == Kind::Plain
        && before[idx - 2].text == ")"
    {
        // Walk back at depth 0 to verify we're inside a `WITH` header before
        // the main query's `SELECT`.
        let mut depth = 0usize;
        for i in (0..idx - 1).rev() {
            let tok = before[i];
            if tok.kind != Kind::Plain {
                continue;
            }
            match tok.text {
                ")" => depth += 1,
                "(" if depth == 0 => return false,
                "(" => depth -= 1,
                _ if depth > 0 => {}
                _ if tok.is(&["WITH"]) => return is_cte_with(before, i),
                _ if tok.is(&["SELECT", "INSERT", "UPDATE", "DELETE", "VALUES"]) => return false,
                _ => {}
            }
        }
    }
    false
}

/// The active SQL clause at the end of `before`, at its parenthesis depth.
fn current_clause(before: &[&Token<'_>]) -> Clause {
    let mut depth = 0usize;
    let mut saw_by = false;
    for tok in before.iter().rev() {
        if tok.kind != Kind::Plain {
            continue;
        }
        match tok.text {
            ")" => depth += 1,
            "(" if depth == 0 => return Clause::Other,
            "(" => depth -= 1,
            _ if depth > 0 => {}
            _ if tok.is(&["BY"]) => saw_by = true,
            _ if tok.is(&["GROUP"]) && saw_by => return Clause::GroupBy,
            _ if tok.is(&["ORDER"]) && saw_by => return Clause::OrderBy,
            _ if tok.is(&["SELECT"]) => return Clause::Select,
            _ if tok.is(&["FROM", "JOIN"]) => return Clause::From,
            _ if tok.is(&["ON", "USING"]) => return Clause::On,
            _ if tok.is(&["WHERE"]) => return Clause::Where,
            _ if tok.is(&["HAVING"]) => return Clause::Having,
            _ if tok.is(&["QUALIFY"]) => return Clause::Qualify,
            _ if tok.is(&["SET"]) => return Clause::Set,
            _ if tok.is(&["GROUP"]) => return Clause::GroupBy,
            _ if tok.is(&["ORDER"]) => return Clause::OrderBy,
            _ if tok.is(&["LIMIT", "OFFSET", "UNION", "EXCEPT", "INTERSECT", "WINDOW"]) => {
                return Clause::Other;
            }
            _ => {}
        }
    }
    Clause::Other
}

/// Precomputes the matching `)` index for every `(` in `significant` in O(n).
fn matching_parens(significant: &[&Token<'_>]) -> Vec<Option<usize>> {
    let mut match_end = vec![None; significant.len()];
    let mut stack = Vec::new();
    for (index, token) in significant.iter().enumerate() {
        if token.kind != Kind::Plain {
            continue;
        }
        if token.text == "(" {
            stack.push(index);
        } else if token.text == ")"
            && let Some(open) = stack.pop()
        {
            match_end[open] = Some(index);
        }
    }
    match_end
}

struct ActiveScope {
    sources: Vec<Source>,
    subqueries: Vec<VirtualRelation>,
    scope_order: Vec<ScopeSource>,
    outer_sources: Vec<OuterSource>,
    outer_subqueries: Vec<VirtualRelation>,
    visible_ctes: Vec<usize>,
}

struct Analyzer<'a> {
    significant: &'a [&'a Token<'a>],
    match_end: &'a [Option<usize>],
    offset: usize,
    database_type: DatabaseType,
    ctes: Vec<VirtualRelation>,
    active: Option<ActiveScope>,
}

impl<'a> Analyzer<'a> {
    fn span_contains_cursor(&self, start: usize, end: usize) -> bool {
        if start >= end {
            return false;
        }
        let first = self.significant[start].range.start;
        let last = self.significant[end - 1].range.end;
        first <= self.offset && self.offset <= last
    }

    fn paren_contains_cursor(&self, open: usize, close: Option<usize>) -> bool {
        let open_end = self.significant[open].range.end;
        if self.offset < open_end {
            return false;
        }
        match close {
            Some(close) => self.offset <= self.significant[close].range.start,
            None => true,
        }
    }

    /// Whether the parenthesized token range `(open+1)..close` begins a query
    /// (`SELECT`, `WITH`, or nested parenthesized query).
    fn is_query_paren(&self, open: usize, end: usize) -> bool {
        let mut pos = open + 1;
        let close = self.match_end[open].unwrap_or(end).min(end);
        while pos < close {
            let tok = self.significant[pos];
            if tok.is(&["SELECT", "WITH"]) {
                return true;
            }
            if tok.kind == Kind::Plain && tok.text == "(" {
                pos += 1;
                continue;
            }
            return false;
        }
        false
    }

    /// Parses a leading `WITH` clause (or `CREATE ... AS WITH` prefix) in
    /// `start..end`, populates `self.ctes`, appends parsed CTE indices to
    /// `visible`, and returns the index where the main query after `WITH`
    /// begins. If the cursor lies inside a CTE body, records `self.active` for
    /// that CTE body.
    fn parse_with_clause(
        &mut self,
        start: usize,
        end: usize,
        visible: &mut Vec<usize>,
        outer_sources: &[OuterSource],
        outer_subqueries: &[VirtualRelation],
        track_cursor: bool,
    ) -> usize {
        let Some(with_pos) = self.find_leading_with(start, end) else {
            return start;
        };
        let mut pos = with_pos + 1;
        let mut recursive = false;
        if pos < end && self.significant[pos].is(&["RECURSIVE"]) {
            recursive = true;
            pos += 1;
        }
        while pos < end {
            let tok = self.significant[pos];
            let Some(name) = name_part(tok.text, tok.kind, self.database_type) else {
                break;
            };
            if tok.kind == Kind::Plain && is_sorted_word(tok.text, &RESERVED) {
                break;
            }
            let name_range = tok.range.clone();
            pos += 1;
            // Optional explicit column list `(col1, col2, ...)`.
            let mut explicit_columns = None;
            let mut explicit_ranges = Vec::new();
            if pos < end
                && self.significant[pos].kind == Kind::Plain
                && self.significant[pos].text == "("
            {
                let open = pos;
                let close = self.match_end[open].unwrap_or(end).min(end);
                // If the user is typing inside `(col1, col2)` without `AS` yet,
                // keep going cleanly.
                let mut cols = Vec::new();
                let mut cpos = open + 1;
                while cpos < close {
                    let ctok = self.significant[cpos];
                    if ctok.kind == Kind::Plain && ctok.text == "," {
                        cpos += 1;
                        continue;
                    }
                    if let Some(col) = name_part(ctok.text, ctok.kind, self.database_type) {
                        cols.push(col);
                        explicit_ranges.push(ctok.range.clone());
                    }
                    cpos += 1;
                }
                if !cols.is_empty() {
                    explicit_columns = Some(cols);
                }
                pos = if self.match_end[open].is_some() {
                    close + 1
                } else {
                    end
                };
            }
            // Expect `AS`.
            if pos >= end || !self.significant[pos].is(&["AS"]) {
                break;
            }
            pos += 1;
            // Optional Postgres `MATERIALIZED` or `NOT MATERIALIZED`.
            if pos < end && self.significant[pos].is(&["NOT"]) {
                if pos + 1 < end && self.significant[pos + 1].is(&["MATERIALIZED"]) {
                    pos += 2;
                }
            } else if pos < end && self.significant[pos].is(&["MATERIALIZED"]) {
                pos += 1;
            }
            // Expect `(`.
            if pos >= end
                || self.significant[pos].kind != Kind::Plain
                || self.significant[pos].text != "("
            {
                break;
            }
            let open = pos;
            let close_opt = self.match_end[open].filter(|&c| c < end);
            let close = close_opt.unwrap_or(end);
            let body_start = open + 1;
            let body_end = close;

            let cte_id = self.ctes.len();
            let mut body_visible = visible.clone();
            if recursive {
                body_visible.push(cte_id);
            }
            // Reserve slot so CTE index stays stable if body defines nested CTEs.
            self.ctes.push(VirtualRelation {
                name: name.clone(),
                kind: VirtualKind::Cte,
                name_range: Some(name_range.clone()),
                explicit_columns: explicit_columns.clone(),
                explicit_ranges: explicit_ranges.clone(),
                projections: Vec::new(),
                sources: Vec::new(),
                visible_ctes: body_visible.clone(),
                subqueries: Vec::new(),
                outer_level: 0,
            });

            if track_cursor && self.active.is_none() && self.paren_contains_cursor(open, close_opt)
            {
                let mut cursor_visible = body_visible.clone();
                self.analyze_cursor_block(
                    body_start,
                    body_end,
                    &mut cursor_visible,
                    outer_sources,
                    outer_subqueries,
                );
            }

            // Always extract the CTE's projection so later CTEs and the main
            // query can complete its columns (and recursive self-references can
            // use the anchor branch).
            let mut extracted = self.extract_virtual_body(
                name,
                VirtualKind::Cte,
                explicit_columns,
                body_start,
                body_end,
                &body_visible,
            );
            extracted.name_range = Some(name_range);
            extracted.explicit_ranges = explicit_ranges;
            self.ctes[cte_id] = extracted;
            visible.push(cte_id);

            pos = match close_opt {
                Some(c) => c + 1,
                None => end,
            };
            if pos < end
                && self.significant[pos].kind == Kind::Plain
                && self.significant[pos].text == ","
            {
                pos += 1;
            } else {
                break;
            }
        }
        pos
    }

    /// Finds a leading `WITH` at `start`, or after `CREATE ... AS` at depth 0
    /// before the first query verb.
    fn find_leading_with(&self, start: usize, end: usize) -> Option<usize> {
        if start >= end {
            return None;
        }
        if self.significant[start].is(&["WITH"]) {
            return self.looks_like_cte_with(start, end).then_some(start);
        }
        // `CREATE [OR REPLACE] [TEMP|TEMPORARY] [TABLE|VIEW] ... AS WITH ...`
        if self.significant[start].is(&["CREATE"]) {
            let mut pos = start + 1;
            while pos < end {
                let tok = self.significant[pos];
                if tok.kind == Kind::Plain && tok.text == "(" {
                    pos = self.match_end[pos].map_or(end, |c| c + 1);
                    continue;
                }
                if tok.is(&["SELECT", "VALUES"]) {
                    return None;
                }
                if tok.is(&["AS"]) && pos + 1 < end && self.significant[pos + 1].is(&["WITH"]) {
                    return self.looks_like_cte_with(pos + 1, end).then_some(pos + 1);
                }
                pos += 1;
            }
        }
        None
    }

    /// Checks that `WITH` at `with_pos` is followed by `[RECURSIVE] <ident>`
    /// (not `WITH (` or `WITH TIME ZONE`).
    fn looks_like_cte_with(&self, with_pos: usize, end: usize) -> bool {
        let mut pos = with_pos + 1;
        if pos < end && self.significant[pos].is(&["RECURSIVE"]) {
            pos += 1;
        }
        let Some(tok) = self.significant.get(pos).filter(|_| pos < end) else {
            return false;
        };
        if tok.kind == Kind::Plain
            && (tok.text == "(" || is_sorted_word(tok.text, &RESERVED) || tok.is(&["TIME"]))
        {
            return false;
        }
        name_part(tok.text, tok.kind, self.database_type).is_some()
    }

    /// Analyzes the query block `start..end` that contains the cursor.
    fn analyze_cursor_block(
        &mut self,
        start: usize,
        end: usize,
        visible: &mut Vec<usize>,
        outer_sources: &[OuterSource],
        outer_subqueries: &[VirtualRelation],
    ) {
        if start >= end {
            self.active = Some(ActiveScope {
                sources: Vec::new(),
                subqueries: Vec::new(),
                scope_order: Vec::new(),
                outer_sources: outer_sources.to_vec(),
                outer_subqueries: outer_subqueries.to_vec(),
                visible_ctes: visible.clone(),
            });
            return;
        }
        // Unwrap outer parentheses `(SELECT ...)`.
        if self.significant[start].kind == Kind::Plain
            && self.significant[start].text == "("
            && self.is_query_paren(start, end)
        {
            let close_opt = self.match_end[start].filter(|&c| c < end);
            let close = close_opt.unwrap_or(end);
            if close + 1 >= end || self.paren_contains_cursor(start, close_opt) {
                self.analyze_cursor_block(
                    start + 1,
                    close,
                    visible,
                    outer_sources,
                    outer_subqueries,
                );
                return;
            }
        }

        let body_start =
            self.parse_with_clause(start, end, visible, outer_sources, outer_subqueries, true);
        if self.active.is_some() {
            return;
        }

        // Split on top-level set operators (`UNION`, `INTERSECT`, `EXCEPT`).
        let branches = self.set_op_branches(body_start, end);
        let branch = self.branch_at_cursor(&branches);
        self.analyze_cursor_branch(branch.0, branch.1, visible, outer_sources, outer_subqueries);
    }

    /// Splits `start..end` on depth-0 `UNION` / `INTERSECT` / `EXCEPT`.
    fn set_op_branches(&self, start: usize, end: usize) -> Vec<(usize, usize)> {
        let mut branches = Vec::new();
        let mut branch_start = start;
        let mut pos = start;
        while pos < end {
            let tok = self.significant[pos];
            if tok.kind == Kind::Plain && tok.text == "(" {
                pos = self.match_end[pos].map_or(end, |c| c + 1);
                continue;
            }
            if tok.is(&["UNION", "INTERSECT", "EXCEPT"]) {
                branches.push((branch_start, pos));
                pos += 1;
                if pos < end && self.significant[pos].is(&["ALL", "DISTINCT"]) {
                    pos += 1;
                }
                branch_start = pos;
                continue;
            }
            pos += 1;
        }
        branches.push((branch_start, end));
        branches
    }

    /// Picks the set-operation branch that contains `self.offset`.
    fn branch_at_cursor(&self, branches: &[(usize, usize)]) -> (usize, usize) {
        if branches.len() == 1 {
            return branches[0];
        }
        for &(b_start, b_end) in branches {
            if self.span_contains_cursor(b_start, b_end) {
                return (b_start, b_end);
            }
        }
        // Cursor is in whitespace after a branch or right after `UNION ALL `.
        // Pick the last branch whose first token starts before or at cursor,
        // or the last empty branch right after a set operator before cursor.
        let mut chosen = branches[0];
        for &(b_start, b_end) in branches {
            if b_start < self.significant.len() {
                if self.significant[b_start].range.start <= self.offset {
                    chosen = (b_start, b_end);
                }
            } else {
                // Empty trailing branch after `UNION ` at end of SQL.
                chosen = (b_start, b_end);
            }
        }
        chosen
    }

    /// Analyzes one `SELECT` / DML branch containing the cursor.
    fn analyze_cursor_branch(
        &mut self,
        start: usize,
        end: usize,
        visible: &[usize],
        outer_sources: &[OuterSource],
        outer_subqueries: &[VirtualRelation],
    ) {
        // Unwrap parenthesized branch `(SELECT ...)`.
        if start < end
            && self.significant[start].kind == Kind::Plain
            && self.significant[start].text == "("
            && self.is_query_paren(start, end)
        {
            let close_opt = self.match_end[start].filter(|&c| c < end);
            let close = close_opt.unwrap_or(end);
            if self.paren_contains_cursor(start, close_opt) {
                let mut inner_visible = visible.to_vec();
                self.analyze_cursor_block(
                    start + 1,
                    close,
                    &mut inner_visible,
                    outer_sources,
                    outer_subqueries,
                );
                return;
            }
        }

        // First collect this branch's FROM/JOIN sources and derived subqueries.
        // If the cursor is inside a derived subquery, descend into it directly.
        let mut sources = Vec::new();
        let mut subqueries = Vec::new();
        let mut scope_order = Vec::new();
        let mut nested_cursor_parens: Vec<(usize, Option<usize>)> = Vec::new();

        self.collect_branch_sources(
            start,
            end,
            visible,
            &mut sources,
            &mut subqueries,
            &mut scope_order,
            true,
            &mut nested_cursor_parens,
            false,
        );
        if self.active.is_some() {
            return;
        }

        // If the cursor is inside a non-FROM parenthesized expression that
        // contains a subquery (e.g. `WHERE EXISTS (SELECT | FROM ...)` or
        // `COALESCE((SELECT | FROM ...), 0)`), descend with this branch's
        // sources added to `outer_sources` for correlated references.
        if !nested_cursor_parens.is_empty() {
            let mut next_outer_sources: Vec<OuterSource> = sources
                .iter()
                .cloned()
                .map(|source| OuterSource {
                    source,
                    visible_ctes: visible.to_vec(),
                    level: 0,
                })
                .collect();
            next_outer_sources.extend(outer_sources.iter().cloned().map(|outer| OuterSource {
                level: outer.level + 1,
                ..outer
            }));
            let mut next_outer_subqueries = subqueries.clone();
            next_outer_subqueries.extend(outer_subqueries.iter().cloned().map(|sub| {
                VirtualRelation {
                    outer_level: sub.outer_level + 1,
                    ..sub
                }
            }));
            for (open, close_opt) in nested_cursor_parens {
                let close = close_opt.unwrap_or(end);
                if self.descend_expression_paren(
                    open,
                    close,
                    visible,
                    &next_outer_sources,
                    &next_outer_subqueries,
                ) {
                    return;
                }
            }
        }

        self.active = Some(ActiveScope {
            sources,
            subqueries,
            scope_order,
            outer_sources: outer_sources.to_vec(),
            outer_subqueries: outer_subqueries.to_vec(),
            visible_ctes: visible.to_vec(),
        });
    }

    /// Walks inside a non-FROM parenthesized range `(open+1)..close` that
    /// contains the cursor, descending into any nested query block `(SELECT ...)`
    /// or `(WITH ...)` that contains the cursor. Returns `true` if a nested
    /// query block claimed the cursor.
    fn descend_expression_paren(
        &mut self,
        open: usize,
        close: usize,
        visible: &[usize],
        outer_sources: &[OuterSource],
        outer_subqueries: &[VirtualRelation],
    ) -> bool {
        if self.is_query_paren(open, close + usize::from(close < self.significant.len())) {
            let mut inner_visible = visible.to_vec();
            self.analyze_cursor_block(
                open + 1,
                close,
                &mut inner_visible,
                outer_sources,
                outer_subqueries,
            );
            return self.active.is_some();
        }
        // Expression parens (e.g. `COALESCE((SELECT | ...), 0)`): scan child
        // parens that contain the cursor.
        let mut pos = open + 1;
        while pos < close {
            let tok = self.significant[pos];
            if tok.kind == Kind::Plain && tok.text == "(" {
                let child_close_opt = self.match_end[pos].filter(|&c| c < close);
                let child_close = child_close_opt.unwrap_or(close);
                if self.paren_contains_cursor(pos, child_close_opt)
                    && self.descend_expression_paren(
                        pos,
                        child_close,
                        visible,
                        outer_sources,
                        outer_subqueries,
                    )
                {
                    return true;
                }
                pos = child_close_opt.map_or(close, |c| c + 1);
                continue;
            }
            pos += 1;
        }
        false
    }

    /// Collects all `FROM`/`JOIN` (and `UPDATE`) sources and derived subqueries
    /// at depth 0 of `start..end`. When `expect_leading_source` is `true`, the
    /// first token at `start` begins a source directly (for parenthesized join
    /// expressions like `FROM (a JOIN b ON ...)`).
    #[allow(clippy::too_many_arguments)]
    fn collect_branch_sources(
        &mut self,
        start: usize,
        end: usize,
        visible: &[usize],
        sources: &mut Vec<Source>,
        subqueries: &mut Vec<VirtualRelation>,
        scope_order: &mut Vec<ScopeSource>,
        track_cursor: bool,
        nested_cursor_parens: &mut Vec<(usize, Option<usize>)>,
        expect_leading_source: bool,
    ) {
        let mut in_from = expect_leading_source;
        let mut leading = expect_leading_source;
        let mut index = start;
        while index < end {
            if leading {
                leading = false;
            } else {
                let token = self.significant[index];

                // Non-FROM parenthesized expressions: skip in O(1), recording if
                // the cursor is inside so correlated subqueries can be visited.
                if token.kind == Kind::Plain && token.text == "(" {
                    let close_opt = self.match_end[index].filter(|&c| c < end);
                    if track_cursor && self.paren_contains_cursor(index, close_opt) {
                        nested_cursor_parens.push((index, close_opt));
                    }
                    index = close_opt.map_or(end, |c| c + 1);
                    continue;
                }

                let starts = token.is(&["FROM", "JOIN", "UPDATE"])
                    || (in_from && token.kind == Kind::Plain && token.text == ",");
                if token.is(&["FROM", "JOIN"]) {
                    in_from = true;
                } else if token.is(&CLAUSE_WORDS)
                    || (token.kind == Kind::Plain && token.text == ")")
                {
                    in_from = false;
                }
                index += 1;
                if !starts {
                    continue;
                }
            }

            // Skip optional `LATERAL` before a derived subquery.
            let lateral = index < end && self.significant[index].is(&["LATERAL"]);
            if lateral {
                index += 1;
            }

            // Derived subquery or parenthesized join in `FROM`/`JOIN`.
            if index < end
                && self.significant[index].kind == Kind::Plain
                && self.significant[index].text == "("
            {
                let open = index;
                let close_opt = self.match_end[open].filter(|&c| c < end);
                let close = close_opt.unwrap_or(end);
                if self.is_query_paren(open, end) {
                    if track_cursor && self.paren_contains_cursor(open, close_opt) {
                        let mut inner_visible = visible.to_vec();
                        let outer_s: Vec<OuterSource> = if lateral {
                            sources
                                .iter()
                                .cloned()
                                .map(|source| OuterSource {
                                    source,
                                    visible_ctes: visible.to_vec(),
                                    level: 0,
                                })
                                .collect()
                        } else {
                            Vec::new()
                        };
                        let outer_q = if lateral {
                            subqueries.as_slice()
                        } else {
                            &[][..]
                        };
                        self.analyze_cursor_block(
                            open + 1,
                            close,
                            &mut inner_visible,
                            &outer_s,
                            outer_q,
                        );
                        return;
                    }
                    index = close_opt.map_or(end, |c| c + 1);
                    let alias = self.parse_optional_alias(&mut index, end);
                    if let Some(alias) = alias {
                        // The alias is the token before `index`.
                        let alias_range = self.significant[index - 1].range.clone();
                        let mut extracted = self.extract_virtual_body(
                            alias,
                            VirtualKind::Subquery,
                            None,
                            open + 1,
                            close,
                            visible,
                        );
                        extracted.name_range = Some(alias_range);
                        let sub_id = subqueries.len();
                        subqueries.push(extracted);
                        scope_order.push(ScopeSource::Subquery(sub_id));
                    }
                    continue;
                }
                // Parenthesized join expression like `FROM (a JOIN b ON ...)`:
                // collect its inner join sources into the same scope.
                self.collect_branch_sources(
                    open + 1,
                    close,
                    visible,
                    sources,
                    subqueries,
                    scope_order,
                    track_cursor,
                    nested_cursor_parens,
                    true,
                );
                if self.active.is_some() {
                    return;
                }
                index = close_opt.map_or(end, |c| c + 1);
                continue;
            }

            // Dotted table/CTE name.
            let mut parts = Vec::new();
            while index < end {
                let tok = self.significant[index];
                let Some(part) = name_part(tok.text, tok.kind, self.database_type)
                    .filter(|_| parts.is_empty() || self.significant[index - 1].text == ".")
                else {
                    break;
                };
                if tok.kind == Kind::Plain && is_sorted_word(tok.text, &RESERVED) {
                    break;
                }
                parts.push(part);
                index += 1;
                if index < end
                    && self.significant[index].kind == Kind::Plain
                    && self.significant[index].text == "."
                {
                    index += 1;
                } else {
                    break;
                }
            }
            let Some(name) = parts.pop() else {
                continue;
            };
            let schema = parts.pop();
            let alias = self.parse_optional_alias(&mut index, end);
            let source_id = sources.len();
            sources.push(Source {
                schema,
                name,
                alias,
            });
            scope_order.push(ScopeSource::Named(source_id));
        }
    }

    /// Parses an optional `[AS] alias` starting at `*index`, advancing `*index`
    /// if an alias is found.
    fn parse_optional_alias(&self, index: &mut usize, end: usize) -> Option<String> {
        let mut pos = *index;
        let has_as = pos < end && self.significant[pos].is(&["AS"]);
        if has_as {
            pos += 1;
        }
        let alias = self
            .significant
            .get(pos)
            .filter(|_| pos < end)
            .filter(|token| {
                !(token.kind == Kind::Plain
                    && (is_word(token.text, &NOT_ALIAS)
                        || is_word(token.text, &CLAUSE_WORDS)
                        || is_sorted_word(token.text, &RESERVED)))
            })
            .and_then(|token| name_part(token.text, token.kind, self.database_type));
        if alias.is_some() {
            *index = pos + 1;
        } else if has_as {
            *index = pos;
        }
        alias
    }

    /// Extracts the projections, sources, and nested subqueries of a CTE or
    /// derived subquery body `start..end`.
    fn extract_virtual_body(
        &mut self,
        name: String,
        kind: VirtualKind,
        explicit_columns: Option<Vec<String>>,
        start: usize,
        end: usize,
        visible: &[usize],
    ) -> VirtualRelation {
        let mut body_visible = visible.to_vec();
        let (branch_start, branch_end) = self.first_branch(start, end, &mut body_visible);
        let mut named_sources = Vec::new();
        let mut subqueries = Vec::new();
        let mut scope_order = Vec::new();
        let mut unused_parens = Vec::new();
        self.collect_branch_sources(
            branch_start,
            branch_end,
            &body_visible,
            &mut named_sources,
            &mut subqueries,
            &mut scope_order,
            false,
            &mut unused_parens,
            false,
        );
        let sources: Vec<SourceRef> = scope_order
            .into_iter()
            .map(|entry| match entry {
                ScopeSource::Named(i) => SourceRef::Named(named_sources[i].clone()),
                ScopeSource::Subquery(i) => SourceRef::Subquery {
                    subquery: i,
                    alias: subqueries[i].name.clone(),
                },
            })
            .collect();
        let projections = self.extract_projections(branch_start, branch_end);
        VirtualRelation {
            name,
            kind,
            name_range: None,
            explicit_columns,
            explicit_ranges: Vec::new(),
            projections,
            sources,
            visible_ctes: body_visible,
            subqueries,
            outer_level: 0,
        }
    }

    /// Finds the first `SELECT` branch of a query body (unwrapping nested
    /// `WITH` clauses and leading parentheses, and stopping at the first
    /// depth-0 `UNION`/`INTERSECT`/`EXCEPT`).
    fn first_branch(
        &mut self,
        mut start: usize,
        mut end: usize,
        visible: &mut Vec<usize>,
    ) -> (usize, usize) {
        loop {
            if start >= end {
                return (start, end);
            }
            if self.significant[start].kind == Kind::Plain
                && self.significant[start].text == "("
                && self.is_query_paren(start, end)
            {
                let close = self.match_end[start].filter(|&c| c < end).unwrap_or(end);
                start += 1;
                end = close;
                continue;
            }
            let after_with = self.parse_with_clause(start, end, visible, &[], &[], false);
            if after_with != start {
                start = after_with;
                continue;
            }
            break;
        }
        let branches = self.set_op_branches(start, end);
        branches.first().copied().unwrap_or((start, end))
    }

    /// Extracts the `SELECT` projection list from `start..end`.
    fn extract_projections(&self, start: usize, end: usize) -> Vec<Projection> {
        // Locate depth-0 `SELECT`.
        let mut pos = start;
        let mut select_pos = None;
        while pos < end {
            let tok = self.significant[pos];
            if tok.kind == Kind::Plain && tok.text == "(" {
                pos = self.match_end[pos].map_or(end, |c| c + 1);
                continue;
            }
            if tok.is(&["SELECT"]) {
                select_pos = Some(pos);
                break;
            }
            pos += 1;
        }
        let Some(select_pos) = select_pos else {
            return Vec::new();
        };
        let mut pos = select_pos + 1;
        // Skip optional `ALL` or `DISTINCT [ON (...)]`.
        if pos < end && self.significant[pos].is(&["ALL"]) {
            pos += 1;
        } else if pos < end && self.significant[pos].is(&["DISTINCT"]) {
            pos += 1;
            if pos < end && self.significant[pos].is(&["ON"]) {
                pos += 1;
                if pos < end
                    && self.significant[pos].kind == Kind::Plain
                    && self.significant[pos].text == "("
                {
                    pos = self.match_end[pos].map_or(end, |c| c + 1);
                }
            }
        }
        // Split depth-0 projection items on `,` up to the first clause word.
        let mut projections = Vec::new();
        let mut item_start = pos;
        while pos < end {
            let tok = self.significant[pos];
            if tok.kind == Kind::Plain && tok.text == "(" {
                pos = self.match_end[pos].map_or(end, |c| c + 1);
                continue;
            }
            if tok.is(&SELECT_END_WORDS) {
                break;
            }
            if tok.kind == Kind::Plain && tok.text == "," {
                if let Some(proj) = self.parse_projection(item_start, pos) {
                    projections.push(proj);
                }
                pos += 1;
                item_start = pos;
                continue;
            }
            pos += 1;
        }
        if let Some(proj) = self.parse_projection(item_start, pos) {
            projections.push(proj);
        }
        projections
    }

    /// Parses one `SELECT` list item in `start..end`.
    fn parse_projection(&self, start: usize, end: usize) -> Option<Projection> {
        if start >= end {
            return None;
        }
        let slice = &self.significant[start..end];

        // `*`
        if slice.len() == 1 && slice[0].kind == Kind::Plain && slice[0].text == "*" {
            return Some(Projection::All);
        }

        // `qualifier.*` or `schema.table.*`
        if slice.len() >= 3
            && slice[slice.len() - 1].kind == Kind::Plain
            && slice[slice.len() - 1].text == "*"
            && slice[slice.len() - 2].kind == Kind::Plain
            && slice[slice.len() - 2].text == "."
            && let Some(mut parts) = self.dotted_name(&slice[..slice.len() - 2])
            && let Some(qualifier) = parts.pop()
        {
            return Some(Projection::QualifiedAll {
                schema: parts.pop(),
                qualifier,
            });
        }

        // Explicit `... AS alias` at depth 0.
        if slice.len() >= 3
            && slice[slice.len() - 2].is(&["AS"])
            && let Some(alias) = name_part(
                slice[slice.len() - 1].text,
                slice[slice.len() - 1].kind,
                self.database_type,
            )
            && !(slice[slice.len() - 1].kind == Kind::Plain
                && is_sorted_word(slice[slice.len() - 1].text, &RESERVED))
        {
            let origin = self.column_origin(&slice[..slice.len() - 2]);
            return Some(Projection::Column {
                name: alias,
                origin,
                range: Some(slice[slice.len() - 1].range.clone()),
            });
        }

        // Simple column reference without alias: `col` or `q.col` or `s.t.col`.
        if let Some(origin) = self.column_origin(slice) {
            return Some(Projection::Column {
                name: origin.column.clone(),
                origin: Some(origin),
                range: Some(slice[slice.len() - 1].range.clone()),
            });
        }

        // Implicit alias without `AS`: `expr alias` (e.g. `SUM(amount) total`,
        // `a.amount total_fare`, `CASE ... END label`, `1 one`).
        if slice.len() >= 2 {
            let last = slice[slice.len() - 1];
            let prev = slice[slice.len() - 2];
            let valid_alias = name_part(last.text, last.kind, self.database_type).filter(|_| {
                !(last.kind == Kind::Plain
                    && (is_sorted_word(last.text, &RESERVED)
                        || is_word(last.text, &CLAUSE_WORDS)
                        || is_word(last.text, &NOT_ALIAS)
                        || is_word(last.text, &NOT_PROJECTION_ALIAS)))
            });
            let prev_ends_expr = !(prev.kind == Kind::Plain
                && (is_word(prev.text, &EXPR_PREFIX_WORDS)
                    || EXPR_PREFIX_SIGNS.contains(&prev.text)));
            if let Some(alias) = valid_alias
                && prev_ends_expr
            {
                let origin = self.column_origin(&slice[..slice.len() - 1]);
                return Some(Projection::Column {
                    name: alias,
                    origin,
                    range: Some(last.range.clone()),
                });
            }
        }

        Some(Projection::Unnamed)
    }

    /// If `slice` is a pure dotted identifier (`col`, `q.col`, `s.t.col`),
    /// returns its parts.
    fn dotted_name(&self, slice: &[&Token<'_>]) -> Option<Vec<String>> {
        if slice.is_empty() || slice.len().is_multiple_of(2) {
            return None;
        }
        let mut parts = Vec::with_capacity(slice.len().div_ceil(2));
        for (i, tok) in slice.iter().enumerate() {
            if i % 2 == 1 {
                if tok.kind != Kind::Plain || tok.text != "." {
                    return None;
                }
            } else {
                if tok.kind == Kind::Plain && is_sorted_word(tok.text, &RESERVED) {
                    return None;
                }
                parts.push(name_part(tok.text, tok.kind, self.database_type)?);
            }
        }
        Some(parts)
    }

    /// If `slice` is a simple column reference (`col`, `q.col`, `s.t.col`),
    /// returns its [`ColumnOrigin`].
    fn column_origin(&self, slice: &[&Token<'_>]) -> Option<ColumnOrigin> {
        let mut parts = self.dotted_name(slice)?;
        let column = parts.pop()?;
        let qualifier = parts.pop();
        Some(ColumnOrigin { qualifier, column })
    }
}
