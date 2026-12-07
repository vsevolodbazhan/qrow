//! Validation boundary between an assistant harness and Qrow state.

use crate::sql;
use serde::{Deserialize, Serialize};
use std::{io, ops::Range};
use uuid::Uuid;

pub const TOOL_SCHEMA_VERSION: u32 = 1;
pub const MAX_TEXT_EDITS: usize = 64;
pub const MAX_EDIT_BYTES: usize = 1024 * 1024;
pub const MAX_SQL_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_TOOL_ROWS: usize = 100;
/// Leading rows that a finished query returns, so a short result needs no `query-read-results` call.
pub const MAX_PREVIEW_ROWS: usize = 20;
pub const MAX_PREVIEW_BYTES: usize = 16 * 1024;
pub const MAX_CONTEXT_STATEMENTS: usize = 100;
/// The largest part of the tab SQL in the workspace context. `tab-read-sql`
/// reads the other parts.
pub const MAX_CONTEXT_SQL_BYTES: usize = 32 * 1024;
/// The largest part of the tab SQL that one `tab-read-sql` call returns.
pub const MAX_SQL_PAGE_BYTES: usize = 32 * 1024;
/// Total JSON byte budget for `@`-mentioned items attached to workspace context.
pub const MAX_MENTIONED_CONTEXT_BYTES: usize = 32 * 1024;
/// Maximum SQL bytes included for a single `@tab:` mention.
pub const MAX_MENTIONED_TAB_SQL_BYTES: usize = 8 * 1024;
pub const MAX_TOOL_OUTPUT_BYTES: usize = 64 * 1024;
pub const MAX_HARNESS_ID_BYTES: usize = 256;
const TOOL_OUTPUT_ENVELOPE_BYTES: usize = 1024;
const MAX_TOOL_PAYLOAD_BYTES: usize = MAX_TOOL_OUTPUT_BYTES - TOOL_OUTPUT_ENVELOPE_BYTES;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Disconnected,
    Connected,
    Busy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryState {
    Idle,
    Running,
    Cancelling,
    Finished,
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ConnectionContext {
    pub id: Uuid,
    pub name: String,
    pub connector: &'static str,
    pub initial_database: String,
    /// Qrow blocks SQL that can change data on this connection.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
    pub state: ConnectionState,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TabSummary {
    pub id: Uuid,
    pub title: String,
    pub connection_id: Option<Uuid>,
    pub state: QueryState,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ResultSummary {
    pub columns: Vec<String>,
    pub downloaded_rows: usize,
    pub more_rows_available: bool,
}

/// Summary of one pinned result tab kept in a query tab.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct PinnedResultSummary {
    pub id: u64,
    pub title: String,
    pub columns: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub columns_truncated: bool,
    pub downloaded_rows: usize,
    pub more_rows_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sql: Option<String>,
}

/// The largest SQL preview included for a pinned result tab in workspace context.
pub const MAX_PINNED_RESULT_SQL_BYTES: usize = 512;
/// Shared byte budget for all pinned result summaries in workspace context and
/// `query-read-status`, so wide pinned schemas cannot overflow tool outputs.
pub const MAX_PINNED_RESULTS_SUMMARY_BYTES: usize = 16 * 1024;

/// Cuts `sql` to at most `MAX_PINNED_RESULT_SQL_BYTES` bytes on a UTF-8 boundary.
pub fn bound_pinned_sql(sql: &str) -> String {
    if sql.len() <= MAX_PINNED_RESULT_SQL_BYTES {
        return sql.to_owned();
    }
    let mut end = MAX_PINNED_RESULT_SQL_BYTES.saturating_sub('…'.len_utf8());
    while !sql.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &sql[..end])
}

/// Bounds pinned result summaries to `MAX_PINNED_RESULTS_SUMMARY_BYTES` of
/// JSON-encoded output while preserving every pinned result's ID, title, and
/// row counts whenever they fit.
pub fn bound_pinned_result_summaries(
    summaries: Vec<PinnedResultSummary>,
) -> Vec<PinnedResultSummary> {
    bound_pinned_result_summaries_to(summaries, MAX_PINNED_RESULTS_SUMMARY_BYTES)
}

/// Bounds pinned result summaries so their serialized JSON fits within
/// `max_bytes`. Kept column names are always a contiguous prefix.
pub fn bound_pinned_result_summaries_to(
    mut summaries: Vec<PinnedResultSummary>,
    max_bytes: usize,
) -> Vec<PinnedResultSummary> {
    if summaries.is_empty() {
        return summaries;
    }
    if max_bytes < 2 {
        return Vec::new();
    }
    let json_len = |value: &PinnedResultSummary| {
        serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
    };
    let encoded_str = |text: &str| serde_json::to_vec(text).map_or(usize::MAX, |bytes| bytes.len());

    // Pass 1: reserve every minimal summary (ID, title, row count) that fits
    // so optional SQL or column names on an earlier pin never crowd out a
    // later pin's ID.
    let mut kept: Vec<(PinnedResultSummary, Vec<String>, Option<String>)> =
        Vec::with_capacity(summaries.len());
    let mut total_bytes = 2usize; // "[]"
    for mut summary in summaries.drain(..) {
        let separator = usize::from(!kept.is_empty());
        let all_columns = std::mem::take(&mut summary.columns);
        let original_sql = summary.sql.take();
        if !all_columns.is_empty() {
            summary.columns_truncated = true;
        }
        let minimal = json_len(&summary);
        if total_bytes
            .saturating_add(separator)
            .saturating_add(minimal)
            > max_bytes
        {
            continue;
        }
        total_bytes += separator + minimal;
        kept.push((summary, all_columns, original_sql));
    }

    if kept.is_empty() {
        return Vec::new();
    }

    // Pass 2: distribute remaining byte budget evenly across kept summaries
    // for optional SQL previews and contiguous column prefixes.
    let mut remaining = max_bytes.saturating_sub(total_bytes);
    let kept_count = kept.len();
    for (index, (summary, all_columns, original_sql)) in kept.iter_mut().enumerate() {
        let share = remaining / (kept_count - index);
        let mut extra = 0usize;

        if let Some(sql) = original_sql.take() {
            // Account for ,"sql": plus the JSON-encoded string.
            let sql_cost = 7usize.saturating_add(encoded_str(&sql));
            if extra.saturating_add(sql_cost) <= share {
                extra += sql_cost;
                summary.sql = Some(sql);
            }
        }

        let mut kept_columns = Vec::new();
        let mut first_column = true;
        let mut truncated = false;
        for column in all_columns.drain(..) {
            let cost = encoded_str(&column).saturating_add(usize::from(!first_column));
            if extra.saturating_add(cost) <= share {
                extra += cost;
                kept_columns.push(column);
                first_column = false;
            } else {
                truncated = true;
                break;
            }
        }
        summary.columns = kept_columns;
        summary.columns_truncated = truncated;
        remaining = remaining.saturating_sub(extra);
    }

    let mut result: Vec<PinnedResultSummary> = kept.into_iter().map(|(s, _, _)| s).collect();
    // Final exact serialized-size guard.
    while serde_json::to_vec(&result).is_ok_and(|bytes| bytes.len() > max_bytes) {
        if let Some(summary) = result
            .iter_mut()
            .rev()
            .find(|s| !s.columns.is_empty() || s.sql.is_some())
        {
            if !summary.columns.is_empty() {
                summary.columns.clear();
                summary.columns_truncated = true;
            } else {
                summary.sql = None;
            }
        } else if result.pop().is_none() {
            break;
        }
    }
    result
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct SelectedTabContext {
    #[serde(flatten)]
    pub tab: TabSummary,
    /// The SQL of the tab, or the part of it around the selection when the
    /// SQL is longer than `MAX_CONTEXT_SQL_BYTES`.
    pub sql: String,
    /// The byte offset of `sql` in the SQL of the tab.
    pub sql_offset: usize,
    /// The length of the SQL of the tab in bytes.
    pub sql_bytes: usize,
    /// Whether `sql` holds only a part of the SQL of the tab.
    pub sql_truncated: bool,
    pub selected_range: Option<Range<usize>>,
    /// Byte ranges that `query-run` accepts as `statement_range`.
    /// When `sql_truncated` is true, only the statements in `sql`.
    pub statement_ranges: Vec<Range<usize>>,
    pub statement_ranges_truncated: bool,
    pub editor_revision: u64,
    pub results: ResultSummary,
    /// Pinned result tabs kept in this query tab. Pass `id` to
    /// `query-read-results` as `result_id` to read their rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_results: Vec<PinnedResultSummary>,
    pub latest_error: Option<String>,
}

/// Maximum encoded size of `prior_conversation_prefix` sent on the first turn
/// of a forked conversation.
pub const MAX_FORK_CONTEXT_BYTES: usize = 64 * 1024;

/// Builds a bounded plain-text summary of prior conversation messages up to a
/// fork point, trimming oldest messages first when the summary exceeds
/// `MAX_FORK_CONTEXT_BYTES`.
pub fn build_fork_context(messages: &[(&str, &str)]) -> Option<String> {
    build_fork_context_with_limit(messages, MAX_FORK_CONTEXT_BYTES)
}

pub fn build_fork_context_with_limit(
    messages: &[(&str, &str)],
    max_bytes: usize,
) -> Option<String> {
    const TRIMMED_HEADER: &str = "[Earlier messages omitted due to length.]\n\n";
    let encoded_len = |text: &str| serde_json::to_vec(text).map_or(usize::MAX, |b| b.len());
    let formatted: Vec<String> = messages
        .iter()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(role, text)| format!("{role}:\n{text}"))
        .collect();
    if formatted.is_empty() || max_bytes == 0 {
        return None;
    }
    let full = formatted.join("\n\n");
    if encoded_len(&full) <= max_bytes {
        return Some(full);
    }
    let mut kept: Vec<&str> = Vec::new();
    for chunk in formatted.iter().rev() {
        let mut candidate_parts = Vec::with_capacity(kept.len() + 1);
        candidate_parts.push(chunk.as_str());
        candidate_parts.extend(kept.iter().rev().copied());
        let candidate = format!("{TRIMMED_HEADER}{}", candidate_parts.join("\n\n"));
        if encoded_len(&candidate) <= max_bytes {
            kept.push(chunk.as_str());
        } else {
            break;
        }
    }
    if kept.is_empty() {
        let last = formatted.last().unwrap();
        let mut lo = 0usize;
        let mut hi = last.len();
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            let boundary = last.floor_char_boundary(mid);
            let candidate = format!("{TRIMMED_HEADER}{}", &last[..boundary]);
            if encoded_len(&candidate) <= max_bytes {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let end = last.floor_char_boundary(lo);
        if end == 0 {
            return None;
        }
        return Some(format!("{TRIMMED_HEADER}{}", &last[..end]));
    }
    kept.reverse();
    Some(format!("{TRIMMED_HEADER}{}", kept.join("\n\n")))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct WorkspaceContext {
    pub version: u32,
    /// The user's SQL layout. The assistant writes SQL in it, and Qrow uses it
    /// when it formats a long statement.
    pub sql_style: sql::SqlStyle,
    pub connections: Vec<ConnectionContext>,
    pub tabs: Vec<TabSummary>,
    pub selected_tab: Option<SelectedTabContext>,
    /// The schema catalog of the connection of `selected_tab`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog: Option<super::catalog::CatalogContext>,
    /// The dbt project of the connection of `selected_tab`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dbt: Option<super::dbt::DbtContext>,
    /// The assistant notes of the connection of `selected_tab`, when they
    /// are new to the conversation. An empty text removes earlier notes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_notes: Option<String>,
    /// Whether the notes of an earlier message still apply.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub connection_notes_unchanged: bool,
    /// Bounded prior conversation messages when this conversation was forked
    /// from an earlier point. Sent once on the first turn of the fork.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prior_conversation_prefix: Option<String>,
    /// Resources explicitly referenced with `@` mentions in the user's message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mentioned_items: Option<MentionedContext>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MentionedColumn {
    pub name: String,
    pub data_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MentionedTable {
    pub schema: String,
    pub relation: String,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dbt_model: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<MentionedColumn>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub columns_truncated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MentionedDbtColumn {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MentionedDbtModel {
    pub unique_id: String,
    pub resource_type: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub materialized: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parents: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<MentionedDbtColumn>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub columns_truncated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MentionedTab {
    pub id: Uuid,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_name: Option<String>,
    pub sql: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sql_truncated: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct MentionedContext {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<MentionedTable>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dbt_models: Vec<MentionedDbtModel>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tabs: Vec<MentionedTab>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

impl MentionedContext {
    pub fn is_empty(&self) -> bool {
        self.tables.is_empty() && self.dbt_models.is_empty() && self.tabs.is_empty()
    }

    /// Bounds the serialized JSON size of this mentioned context to `max_bytes`.
    /// Trims large detail fields first, then drops trailing items so the
    /// assistant always stays within context limits.
    pub fn bound(mut self, max_bytes: usize) -> Option<Self> {
        if self.is_empty() {
            return None;
        }
        let encoded_len = |ctx: &Self| serde_json::to_vec(ctx).map_or(usize::MAX, |b| b.len());
        if encoded_len(&self) <= max_bytes {
            return Some(self);
        }
        self.truncated = true;
        const MIN_TRIM_BYTES: usize = 256;
        let ellipsis_len = '…'.len_utf8();
        // Phase 1: shrink verbose fields (table columns, dbt columns/descriptions, tab SQL).
        for _ in 0..64 {
            if encoded_len(&self) <= max_bytes {
                break;
            }
            let mut shrank = false;
            for table in &mut self.tables {
                if !table.columns.is_empty() {
                    let keep = table.columns.len() / 2;
                    table.columns.truncate(keep);
                    table.columns_truncated = true;
                    shrank = true;
                }
            }
            for model in &mut self.dbt_models {
                if !model.columns.is_empty() {
                    let keep = model.columns.len() / 2;
                    model.columns.truncate(keep);
                    model.columns_truncated = true;
                    shrank = true;
                } else if let Some(desc) = &mut model.description
                    && desc.len() > MIN_TRIM_BYTES
                {
                    let prev_len = desc.len();
                    let target = (prev_len / 2)
                        .max(MIN_TRIM_BYTES)
                        .saturating_sub(ellipsis_len);
                    let end = desc.floor_char_boundary(target);
                    desc.truncate(end);
                    desc.push('…');
                    if desc.len() < prev_len {
                        shrank = true;
                    }
                }
            }
            for tab in &mut self.tabs {
                if tab.sql.len() > MIN_TRIM_BYTES {
                    let prev_len = tab.sql.len();
                    let target = (prev_len / 2)
                        .max(MIN_TRIM_BYTES)
                        .saturating_sub(ellipsis_len);
                    let end = tab.sql.floor_char_boundary(target);
                    tab.sql.truncate(end);
                    tab.sql.push('…');
                    tab.sql_truncated = true;
                    if tab.sql.len() < prev_len {
                        shrank = true;
                    }
                }
            }
            if !shrank {
                break;
            }
        }
        // Phase 2: drop trailing items until the payload fits.
        while encoded_len(&self) > max_bytes {
            if self.tabs.pop().is_some()
                || self.dbt_models.pop().is_some()
                || self.tables.pop().is_some()
            {
                continue;
            }
            return None;
        }
        (!self.is_empty()).then_some(self)
    }
}

/// Returns up to `MAX_CONTEXT_STATEMENTS` ranges of the statements that
/// overlap `part` of `sql`, and whether more statements exist.
pub fn context_statement_ranges(sql: &str, part: &Range<usize>) -> (Vec<Range<usize>>, bool) {
    context_statement_ranges_for(sql, part, crate::model::DatabaseType::Kyuubi)
}

pub fn context_statement_ranges_for(
    sql: &str,
    part: &Range<usize>,
    database_type: crate::model::DatabaseType,
) -> (Vec<Range<usize>>, bool) {
    let ranges = sql::statement_ranges_for(sql, database_type);
    let total = ranges.len();
    let ranges: Vec<_> = ranges
        .into_iter()
        .filter(|range| range.start < part.end && part.start < range.end)
        .take(MAX_CONTEXT_STATEMENTS)
        .collect();
    let truncated = ranges.len() < total;
    (ranges, truncated)
}

/// The byte range of at most `limit` bytes of `sql` around `focus`, for
/// example the selection. The range starts and ends on character boundaries.
/// It holds all of `sql` when `sql` is not longer than `limit`.
pub fn sql_window(sql: &str, focus: &Range<usize>, limit: usize) -> Range<usize> {
    if sql.len() <= limit {
        return 0..sql.len();
    }
    let focus_start = focus.start.min(sql.len());
    let focus_end = focus.end.clamp(focus_start, sql.len());
    let spare = limit.saturating_sub(focus_end - focus_start);
    let mut start = focus_start.saturating_sub(spare / 2);
    let mut end = start + limit;
    if end > sql.len() {
        end = sql.len();
        start = end - limit;
    }
    sql.ceil_char_boundary(start)..sql.floor_char_boundary(end)
}

/// The byte range of the part of `sql` that starts at `offset` and has at
/// most `limit` bytes. The part ends on a character boundary, and it has at
/// least one character when `offset` is before the end. Returns `None` when
/// `offset` is past the end or inside a character.
pub fn sql_page(sql: &str, offset: usize, limit: usize) -> Option<Range<usize>> {
    if offset > sql.len() || !sql.is_char_boundary(offset) {
        return None;
    }
    let mut end = sql.floor_char_boundary(offset.saturating_add(limit).min(sql.len()));
    if end == offset && offset < sql.len() {
        end = sql.ceil_char_boundary(offset + 1);
    }
    Some(offset..end)
}

impl WorkspaceContext {
    pub fn new(
        sql_style: sql::SqlStyle,
        connections: Vec<ConnectionContext>,
        tabs: Vec<TabSummary>,
        selected_tab: Option<SelectedTabContext>,
    ) -> Self {
        Self {
            version: TOOL_SCHEMA_VERSION,
            sql_style,
            connections,
            tabs,
            selected_tab,
            catalog: None,
            dbt: None,
            connection_notes: None,
            connection_notes_unchanged: false,
            prior_conversation_prefix: None,
            mentioned_items: None,
        }
    }

    pub fn with_prior_conversation_prefix(mut self, prefix: Option<String>) -> Self {
        self.prior_conversation_prefix = prefix.filter(|text| !text.trim().is_empty());
        self
    }

    pub fn with_mentioned_items(mut self, mentioned_items: Option<MentionedContext>) -> Self {
        self.mentioned_items = mentioned_items.filter(|items| !items.is_empty());
        self
    }

    pub fn with_catalog(mut self, catalog: Option<super::catalog::CatalogContext>) -> Self {
        self.catalog = catalog;
        self
    }

    pub fn with_dbt(mut self, dbt: Option<super::dbt::DbtContext>) -> Self {
        self.dbt = dbt;
        self
    }

    pub fn with_notes(mut self, notes: super::notes::ContextNotes) -> Self {
        use super::notes::ContextNotes;
        (self.connection_notes, self.connection_notes_unchanged) = match notes {
            ContextNotes::None => (None, false),
            ContextNotes::Send(text) => (Some(text), false),
            ContextNotes::Unchanged => (None, true),
        };
        self
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionTarget {
    pub conversation_id: String,
    pub turn_id: String,
    pub tab_id: Uuid,
    pub connection_id: Option<Uuid>,
    pub selected_range: Option<Range<usize>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallIdentity<'a> {
    pub conversation_id: &'a str,
    pub turn_id: &'a str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EditorDocument<'a> {
    pub database_type: crate::model::DatabaseType,
    pub tab_id: Uuid,
    pub connection_id: Option<Uuid>,
    pub revision: u64,
    pub sql: &'a str,
    pub selected_range: Option<Range<usize>>,
    pub busy: bool,
    /// The layout for SQL that Qrow formats in this document.
    pub sql_style: sql::SqlStyle,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TextEdit {
    pub start: usize,
    pub end: usize,
    pub replacement: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EditRequest {
    pub version: u32,
    pub tab_id: Uuid,
    pub connection_id: Option<Uuid>,
    pub editor_revision: u64,
    pub edits: Vec<TextEdit>,
    #[serde(default)]
    pub replace_existing: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AppendRequest {
    pub version: u32,
    pub tab_id: Uuid,
    pub connection_id: Option<Uuid>,
    pub editor_revision: u64,
    pub sql: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RunRequest {
    pub version: u32,
    pub tab_id: Uuid,
    pub connection_id: Uuid,
    pub editor_revision: u64,
    pub statement_range: Option<Range<usize>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EditPlan {
    pub tab_id: Uuid,
    pub expected_revision: u64,
    pub sql: String,
    /// The applied edits in document order, with formatted replacements.
    pub edits: Vec<TextEdit>,
    pub formatted: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppendPlan {
    pub tab_id: Uuid,
    pub sql: String,
    pub appended_range: Range<usize>,
    pub formatted: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunPlan {
    pub tab_id: Uuid,
    pub expected_revision: u64,
    pub sql: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolErrorCode {
    NoActionTarget,
    StaleTarget,
    StaleRevision,
    InvalidStatement,
    TabBusy,
    InvalidArguments,
    LimitReached,
    CapabilityMissing,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ToolError {
    pub code: ToolErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_editor_revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_selected_range: Option<Range<usize>>,
}

impl ToolError {
    fn new(code: ToolErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            current_editor_revision: None,
            current_selected_range: None,
        }
    }

    fn with_editor_state(mut self, revision: u64, selected_range: Option<Range<usize>>) -> Self {
        self.current_editor_revision = Some(revision);
        self.current_selected_range = selected_range;
        self
    }
}

pub struct ToolBroker {
    target: Option<ActionTarget>,
}

impl ToolBroker {
    pub fn new(target: Option<ActionTarget>) -> Self {
        Self { target }
    }

    pub fn plan_edit(
        &self,
        call: CallIdentity<'_>,
        request: &EditRequest,
        document: &EditorDocument<'_>,
    ) -> Result<EditPlan, ToolError> {
        self.validate_request(
            request.version,
            call,
            request.tab_id,
            request.connection_id,
            request.editor_revision,
            document,
        )?;
        if request.edits.is_empty() || request.edits.len() > MAX_TEXT_EDITS {
            return Err(ToolError::new(
                ToolErrorCode::LimitReached,
                format!("Provide between 1 and {MAX_TEXT_EDITS} edits."),
            ));
        }
        if !document.sql.is_empty()
            && !request.replace_existing
            && request.edits.len() == 1
            && request.edits[0].start == 0
            && request.edits[0].end == document.sql.len()
        {
            return Err(ToolError::new(
                ToolErrorCode::InvalidArguments,
                "A new query must be appended. Set replace_existing only when the user asks to replace all SQL.",
            ));
        }
        let replacement_bytes = request
            .edits
            .iter()
            .try_fold(0_usize, |total, edit| {
                total.checked_add(edit.replacement.len())
            })
            .ok_or_else(|| {
                ToolError::new(ToolErrorCode::LimitReached, "Edit content is too large.")
            })?;
        if replacement_bytes > MAX_EDIT_BYTES {
            return Err(ToolError::new(
                ToolErrorCode::LimitReached,
                "Edit content is too large.",
            ));
        }
        let mut edits = request.edits.clone();
        edits.sort_by_key(|edit| (edit.start, edit.end));
        let mut previous_end = 0;
        let mut previous_empty = None;
        for (index, edit) in edits.iter().enumerate() {
            if edit.start > edit.end
                || edit.end > document.sql.len()
                || !document.sql.is_char_boundary(edit.start)
                || !document.sql.is_char_boundary(edit.end)
                || (index > 0 && edit.start < previous_end)
                || (edit.start == edit.end && previous_empty == Some(edit.start))
            {
                return Err(ToolError::new(
                    ToolErrorCode::InvalidArguments,
                    "Edits must use valid, non-overlapping UTF-8 byte ranges.",
                ));
            }
            previous_end = edit.end;
            previous_empty = (edit.start == edit.end).then_some(edit.start);
        }
        let mut sql = apply_edits(document.sql, &edits);
        let formatted = format_replaced_statements(
            &sql,
            &mut edits,
            document.sql_style,
            document.database_type,
        );
        if formatted {
            sql = apply_edits(document.sql, &edits);
        }
        if sql.len() > MAX_SQL_BYTES {
            return Err(ToolError::new(
                ToolErrorCode::LimitReached,
                "The edited query is too large.",
            ));
        }
        Ok(EditPlan {
            tab_id: document.tab_id,
            expected_revision: document.revision,
            sql,
            edits,
            formatted,
        })
    }

    pub fn plan_append(
        &self,
        call: CallIdentity<'_>,
        request: &AppendRequest,
        document: &EditorDocument<'_>,
    ) -> Result<AppendPlan, ToolError> {
        self.validate_request(
            request.version,
            call,
            request.tab_id,
            request.connection_id,
            request.editor_revision,
            document,
        )?;
        let new_query = request.sql.trim();
        if request.sql.len() > MAX_EDIT_BYTES {
            return Err(ToolError::new(
                ToolErrorCode::LimitReached,
                "Edit content is too large.",
            ));
        }
        sql::validate_single_for(new_query, document.database_type)
            .map_err(|error| ToolError::new(ToolErrorCode::InvalidStatement, error.to_string()))?;
        // A comment that describes the query stays as written above it and
        // outside the statement range, which is the text that runs.
        let (comment, statement) = new_query.split_at(
            sql::statement_ranges_for(new_query, document.database_type)
                .first()
                .map_or(0, |range| range.start),
        );
        let formatted = match sql::format_statement_for(
            statement,
            document.sql_style,
            sql::FormatMode::Assistant,
            document.database_type,
        ) {
            sql::FormatOutcome::Formatted(text) => Some(text),
            _ => None,
        };
        let statement = formatted.as_deref().unwrap_or(statement);

        let mut sql = document.sql.to_owned();
        let last_token = sql::tokens_for(document.sql, document.database_type)
            .into_iter()
            .rev()
            .find(|(range, kind)| {
                *kind != sql::Kind::Comment && !document.sql[range.clone()].trim().is_empty()
            });
        if let Some((range, kind)) = last_token
            && kind != sql::Kind::Separator
        {
            sql.insert(range.end, ';');
        }
        if !sql.is_empty() {
            if !sql.ends_with('\n') {
                sql.push('\n');
            }
            if !sql.ends_with("\n\n") {
                sql.push('\n');
            }
        }
        sql.push_str(comment);
        let start = sql.len();
        sql.push_str(statement);
        if sql.len() > MAX_SQL_BYTES {
            return Err(ToolError::new(
                ToolErrorCode::LimitReached,
                "The edited query is too large.",
            ));
        }
        Ok(AppendPlan {
            tab_id: document.tab_id,
            appended_range: start..sql.len(),
            sql,
            formatted: formatted.is_some(),
        })
    }

    pub fn plan_run(
        &self,
        call: CallIdentity<'_>,
        request: &RunRequest,
        document: &EditorDocument<'_>,
    ) -> Result<RunPlan, ToolError> {
        self.validate_request(
            request.version,
            call,
            request.tab_id,
            Some(request.connection_id),
            request.editor_revision,
            document,
        )?;
        if document.busy {
            return Err(ToolError::new(
                ToolErrorCode::TabBusy,
                "The query tab is already running a query.",
            ));
        }
        let target = self.target.as_ref().expect("validated action target");
        if document.selected_range != target.selected_range {
            return Err(ToolError::new(
                ToolErrorCode::StaleTarget,
                "The editor selection changed. Call workspace-read-context to refresh the target and retry.",
            )
            .with_editor_state(document.revision, document.selected_range.clone()));
        }
        let range = request
            .statement_range
            .as_ref()
            .or(target.selected_range.as_ref());
        let sql = match range {
            Some(range)
                if range.start <= range.end
                    && range.end <= document.sql.len()
                    && document.sql.is_char_boundary(range.start)
                    && document.sql.is_char_boundary(range.end) =>
            {
                &document.sql[range.clone()]
            }
            Some(_) => {
                return Err(ToolError::new(
                    ToolErrorCode::InvalidArguments,
                    "The statement range is invalid.",
                ));
            }
            None => document.sql,
        };
        if sql.len() > MAX_SQL_BYTES {
            return Err(ToolError::new(
                ToolErrorCode::LimitReached,
                "The query is too large.",
            ));
        }
        sql::validate_single_for(sql, document.database_type)
            .map_err(|error| ToolError::new(ToolErrorCode::InvalidStatement, error.to_string()))?;
        Ok(RunPlan {
            tab_id: document.tab_id,
            expected_revision: document.revision,
            sql: sql.to_owned(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn validate_request(
        &self,
        version: u32,
        call: CallIdentity<'_>,
        tab_id: Uuid,
        connection_id: Option<Uuid>,
        editor_revision: u64,
        document: &EditorDocument<'_>,
    ) -> Result<(), ToolError> {
        if version != TOOL_SCHEMA_VERSION {
            return Err(ToolError::new(
                ToolErrorCode::CapabilityMissing,
                "The assistant tool schema version is not supported.",
            ));
        }
        if call.conversation_id.len() > MAX_HARNESS_ID_BYTES
            || call.turn_id.len() > MAX_HARNESS_ID_BYTES
        {
            return Err(ToolError::new(
                ToolErrorCode::InvalidArguments,
                "The assistant call identifier is too large.",
            ));
        }
        let target = self.target.as_ref().ok_or_else(|| {
            ToolError::new(
                ToolErrorCode::NoActionTarget,
                "Select a query tab and send another message.",
            )
        })?;
        if call.conversation_id != target.conversation_id || call.turn_id != target.turn_id {
            return Err(ToolError::new(
                ToolErrorCode::StaleTarget,
                "This assistant turn is no longer active.",
            ));
        }
        if tab_id != target.tab_id
            || connection_id != target.connection_id
            || document.tab_id != target.tab_id
            || document.connection_id != target.connection_id
        {
            return Err(ToolError::new(
                ToolErrorCode::StaleTarget,
                "The query tab or connection of this conversation changed. Read the workspace and retry.",
            ));
        }
        if editor_revision != document.revision {
            return Err(ToolError::new(
                ToolErrorCode::StaleRevision,
                "The query changed. Call workspace-read-context or tab-read-sql to read the updated SQL and retry with current_editor_revision.",
            )
            .with_editor_state(document.revision, document.selected_range.clone()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct BoundedRows {
    pub rows: Vec<Vec<Option<String>>>,
    pub omitted_row_offsets: Vec<usize>,
    pub next_offset: usize,
    pub truncated: bool,
}

/// Indexed result rows from a preview store or a contiguous response.
pub trait ResultRows {
    fn row_count(&self) -> usize;
    fn row(&self, index: usize) -> &Vec<Option<String>>;
}

impl<T: AsRef<[Vec<Option<String>>]> + ?Sized> ResultRows for T {
    fn row_count(&self) -> usize {
        self.as_ref().len()
    }
    fn row(&self, index: usize) -> &Vec<Option<String>> {
        &self.as_ref()[index]
    }
}

impl ResultRows for crate::export::Rows {
    fn row_count(&self) -> usize {
        self.len()
    }
    fn row(&self, index: usize) -> &Vec<Option<String>> {
        &self[index]
    }
}

/// Rows from `offset` when the result metadata already uses `used_bytes`.
pub fn bound_rows_after(
    rows: &(impl ResultRows + ?Sized),
    offset: usize,
    requested: usize,
    used_bytes: usize,
) -> Result<BoundedRows, ToolError> {
    bound_rows_within(
        rows,
        offset,
        requested,
        MAX_TOOL_PAYLOAD_BYTES.saturating_sub(used_bytes),
        true,
    )
}

/// Rows from `offset` for a query result that already uses `used_bytes` of the tool output.
pub fn preview_rows(
    rows: &(impl ResultRows + ?Sized),
    offset: usize,
    used_bytes: usize,
) -> BoundedRows {
    let budget = MAX_PREVIEW_BYTES.min(MAX_TOOL_PAYLOAD_BYTES.saturating_sub(used_bytes));
    bound_rows_within(rows, offset, MAX_PREVIEW_ROWS, budget, false)
        .expect("the preview row count is within the tool row limit")
}

fn bound_rows_within(
    rows: &(impl ResultRows + ?Sized),
    offset: usize,
    requested: usize,
    budget: usize,
    omit_unfittable: bool,
) -> Result<BoundedRows, ToolError> {
    if requested == 0 || requested > MAX_TOOL_ROWS {
        return Err(ToolError::new(
            ToolErrorCode::InvalidArguments,
            format!("Row count must be between 1 and {MAX_TOOL_ROWS}."),
        ));
    }
    let mut output = Vec::new();
    let mut omitted_row_offsets = Vec::new();
    let mut bytes = 0_usize;
    let mut consumed = 0_usize;
    let end = offset.saturating_add(requested).min(rows.row_count());
    for (index, row) in (offset..end).map(|index| rows.row(index)).enumerate() {
        let separator = usize::from(!output.is_empty());
        let remaining = budget.saturating_sub(bytes.saturating_add(separator));
        let Some(full_row_bytes) = encoded_len_with_limit(row, MAX_TOOL_PAYLOAD_BYTES) else {
            omitted_row_offsets.push(offset + index);
            consumed += 1;
            continue;
        };
        if full_row_bytes > remaining {
            if output.is_empty() && omit_unfittable {
                omitted_row_offsets.push(offset + index);
                consumed += 1;
                continue;
            }
            break;
        }
        bytes = bytes.saturating_add(full_row_bytes + separator);
        output.push(row.clone());
        consumed += 1;
    }
    let next_offset = offset.saturating_add(consumed).min(rows.row_count());
    Ok(BoundedRows {
        truncated: !omitted_row_offsets.is_empty() || next_offset < end,
        rows: output,
        omitted_row_offsets,
        next_offset,
    })
}

pub fn bound_text(text: &str) -> (String, bool) {
    if text.len() <= MAX_TOOL_PAYLOAD_BYTES {
        return (text.to_owned(), false);
    }
    let mut end = MAX_TOOL_PAYLOAD_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

fn encoded_len_with_limit(value: &impl Serialize, limit: usize) -> Option<usize> {
    struct Counter {
        length: usize,
        limit: usize,
    }
    impl io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.length.saturating_add(bytes.len()) > self.limit {
                return Err(io::Error::other("encoded value exceeds limit"));
            }
            self.length += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter { length: 0, limit };
    serde_json::to_writer(&mut counter, value)
        .ok()
        .map(|()| counter.length)
}

fn apply_edits(sql: &str, sorted_edits: &[TextEdit]) -> String {
    let mut sql = sql.to_owned();
    for edit in sorted_edits.iter().rev() {
        sql.replace_range(edit.start..edit.end, &edit.replacement);
    }
    sql
}

/// Formats each long statement of `edited` that one replacement
/// supplies completely, apart from its separator. A statement that keeps text
/// from before the edit keeps its layout. Returns whether a replacement changed.
fn format_replaced_statements(
    edited: &str,
    sorted_edits: &mut [TextEdit],
    style: sql::SqlStyle,
    database_type: crate::model::DatabaseType,
) -> bool {
    let statements: Vec<_> = sql::statement_ranges_for(edited, database_type)
        .into_iter()
        .map(|range| {
            let body = edited[range.clone()].trim_end_matches(';').trim_end();
            range.start..range.start + body.len()
        })
        .collect();
    let mut formatted = false;
    let mut shift = 0_isize;
    for edit in sorted_edits {
        let start = edit.start.saturating_add_signed(shift);
        let end = start + edit.replacement.len();
        shift += edit.replacement.len() as isize - (edit.end - edit.start) as isize;
        for range in statements
            .iter()
            .rev()
            .filter(|range| start <= range.start && range.end <= end)
        {
            if let sql::FormatOutcome::Formatted(text) = sql::format_statement_for(
                &edited[range.clone()],
                style,
                sql::FormatMode::Assistant,
                database_type,
            ) {
                edit.replacement
                    .replace_range(range.start - start..range.end - start, &text);
                formatted = true;
            }
        }
    }
    formatted
}

#[cfg(test)]
mod tests;
