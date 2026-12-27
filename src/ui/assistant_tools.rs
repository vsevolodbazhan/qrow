use super::assistant_view::{
    AppendedQuery, PendingQuery, PendingQueryKind, ToolActivity, ToolKind, ToolState,
    TranscriptEntry, single_line_preview,
};
use super::*;
use crate::assistant::broker::ActionTarget;
use crate::assistant::{
    ToolCall, ToolResult,
    broker::{
        AppendRequest, CallIdentity, EditRequest, EditorDocument, MAX_SQL_BYTES,
        MAX_SQL_PAGE_BYTES, MAX_TOOL_OUTPUT_BYTES, RunRequest, TOOL_SCHEMA_VERSION, ToolBroker,
        bound_rows_after, bound_text, context_statement_ranges_for, preview_rows, sql_page,
    },
    catalog,
    service::Command as AssistantCommand,
    transcripts::StoredToolDetail,
};
use crate::mcp::{Metadata, StartedRefresh};
use serde::Deserialize;
use serde_json::{Value, json};
use std::ops::Range;

/// Maximum combined SQL bytes kept in a structured tool card (`SqlEdit` or
/// `SqlRun`). Larger snapshots fall back to the plain-text detail.
const MAX_STRUCTURED_SQL_BYTES: usize = 32 * 1024;

fn remap_selection(
    selection: Range<usize>,
    edits: &[crate::assistant::broker::TextEdit],
) -> Option<Range<usize>> {
    let (mut start_shift, mut end_shift) = (0_i64, 0_i64);
    for edit in edits {
        let shift = edit.replacement.len() as i64 - (edit.end - edit.start) as i64;
        if edit.end <= selection.start {
            start_shift += shift;
            end_shift += shift;
        } else if edit.start >= selection.end {
            continue;
        } else if edit.start >= selection.start && edit.end <= selection.end {
            // An edit inside the selection keeps the changed text selected.
            end_shift += shift;
        } else {
            return None;
        }
    }
    let start = (selection.start as i64).checked_add(start_shift)?;
    let end = (selection.end as i64).checked_add(end_shift)?;
    Some(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
}

/// Maps an unknown tab ID to the conversation tab for read-only tools. A real
/// ID of another tab stays available for reads.
fn resolve_tab_id(
    requested: Uuid,
    conversation_tab: Option<Uuid>,
    known: impl IntoIterator<Item = Uuid>,
) -> Uuid {
    if known.into_iter().any(|id| id == requested) {
        requested
    } else {
        conversation_tab.unwrap_or(requested)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VersionInput {
    version: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TabInput {
    version: u32,
    tab_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SqlPageInput {
    version: u32,
    tab_id: Uuid,
    /// The byte offset of the first byte to read. The default is 0.
    #[serde(default)]
    offset: usize,
    /// The largest number of bytes to read. The default and maximum is
    /// `MAX_SQL_PAGE_BYTES`.
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetInput {
    version: u32,
    tab_id: Uuid,
    connection_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunInput {
    version: u32,
    tab_id: Uuid,
    connection_id: Uuid,
    editor_revision: Option<u64>,
    statement_range: Option<Range<usize>>,
}

fn run_request(
    input: RunInput,
    appended: Option<&AppendedQuery>,
    turn_id: &str,
    document: &EditorDocument<'_>,
) -> Result<RunRequest, ToolResult> {
    let editor_revision = match input.editor_revision {
        Some(revision) => revision,
        None if input.statement_range.is_none()
            && appended.is_some_and(|append| {
                append.turn_id == turn_id
                    && append.tab_id == document.tab_id
                    && append.connection_id == document.connection_id
                    && append.revision == document.revision
                    && document.selected_range.as_ref() == Some(&append.selected_range)
            }) =>
        {
            document.revision
        }
        None => {
            return Err(failure(
                "invalid_arguments",
                "Provide editor_revision to run SQL other than the statement just appended and selected in this turn.",
            ));
        }
    };
    Ok(RunRequest {
        version: input.version,
        tab_id: input.tab_id,
        connection_id: input.connection_id,
        editor_revision,
        statement_range: input.statement_range,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RowsInput {
    version: u32,
    tab_id: Uuid,
    #[serde(default)]
    result_id: Option<u64>,
    offset: usize,
    count: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PinResultsInput {
    version: u32,
    tab_id: Uuid,
    #[serde(default)]
    result_id: Option<u64>,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LogsInput {
    version: u32,
    tab_id: Uuid,
    scope: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SchemasInput {
    version: u32,
    connection_id: Uuid,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RelationsInput {
    version: u32,
    connection_id: Uuid,
    schema: String,
    #[serde(default)]
    pattern: Option<String>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DescribeInput {
    version: u32,
    connection_id: Uuid,
    schema: String,
    relation: String,
    #[serde(default)]
    columns: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DbtSearchInput {
    version: u32,
    #[allow(dead_code)]
    connection_id: Uuid,
    #[serde(default)]
    patterns: Vec<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    resource_type: Option<String>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DbtDescribeInput {
    version: u32,
    #[allow(dead_code)]
    connection_id: Uuid,
    model: String,
    #[serde(default)]
    columns: Vec<String>,
    #[serde(default)]
    column_offset: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DbtSqlInput {
    version: u32,
    #[allow(dead_code)]
    connection_id: Uuid,
    model: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DbtLineageInput {
    version: u32,
    #[allow(dead_code)]
    connection_id: Uuid,
    model: String,
    #[serde(default)]
    direction: crate::assistant::dbt::Direction,
    #[serde(default)]
    depth: Option<usize>,
    #[serde(default)]
    descriptions: bool,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchCatalogInput {
    version: u32,
    connection_id: Uuid,
    #[serde(default)]
    schema_pattern: Option<String>,
    #[serde(default)]
    relation_pattern: Option<String>,
    #[serde(default)]
    column_pattern: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
}

/// What a catalog tool call reads.
enum CatalogRequest {
    Schemas(SchemasInput),
    Search(SearchCatalogInput, Option<crate::catalog::RelationKind>),
    Relations(RelationsInput),
    Relation(DescribeInput),
}

impl CatalogRequest {
    fn parse(name: &str, arguments: Value) -> Result<Self, ToolResult> {
        let (request, requested) = match name {
            "catalog-list-schemas" => {
                let input: SchemasInput = parse(arguments)?;
                (input.version, Self::Schemas(input))
            }
            "catalog-search" => {
                let input: SearchCatalogInput = parse(arguments)?;
                let has_relation = input
                    .relation_pattern
                    .as_deref()
                    .is_some_and(|pattern| !pattern.trim().is_empty());
                let has_column = input
                    .column_pattern
                    .as_deref()
                    .is_some_and(|pattern| !pattern.trim().is_empty());
                if !has_relation && !has_column {
                    return Err(failure(
                        "invalid_arguments",
                        "Provide relation_pattern, column_pattern, or both.",
                    ));
                }
                let kind = match input.kind.as_deref() {
                    None => None,
                    Some("table") => Some(crate::catalog::RelationKind::Table),
                    Some("view") => Some(crate::catalog::RelationKind::View),
                    Some(_) => {
                        return Err(failure(
                            "invalid_arguments",
                            "kind must be \"table\" or \"view\".",
                        ));
                    }
                };
                (input.version, Self::Search(input, kind))
            }
            "catalog-list-relations" => {
                let input: RelationsInput = parse(arguments)?;
                (input.version, Self::Relations(input))
            }
            _ => {
                let input: DescribeInput = parse(arguments)?;
                (input.version, Self::Relation(input))
            }
        };
        version(request)?;
        Ok(requested)
    }

    fn connection_id(&self) -> Uuid {
        match self {
            Self::Schemas(input) => input.connection_id,
            Self::Search(input, _) => input.connection_id,
            Self::Relations(input) => input.connection_id,
            Self::Relation(input) => input.connection_id,
        }
    }
}

/// The longest time that a catalog tool call waits for the cache or for a
/// refresh. A refresh continues after it.
const MAX_CATALOG_WAIT: Duration = Duration::from_secs(120);

/// A catalog tool call that waits for the cache to load or for a refresh.
pub(in crate::ui) struct PendingCatalogCall {
    call: ToolCall,
    deadline: Instant,
    /// The refresh that this call started. Missing data waits for another
    /// idle report, but available data can be returned before it.
    refreshed: Option<StartedRefresh>,
    connection: Uuid,
}

/// A cached result or the reason that a catalog call cannot answer yet.
enum CatalogRead {
    Ready(Value),
    Wait,
    Failed(String),
    Missing(catalog::Missing),
}

/// Read the requested data before waiting for unrelated parts of a refresh.
fn read_catalog(
    request: &CatalogRequest,
    reader: &catalog::Reader<'_>,
    refreshed: Option<&StartedRefresh>,
    idle_reports: u64,
    reads: impl FnOnce(&crate::catalog::Scope) -> bool,
) -> CatalogRead {
    let result = match request {
        CatalogRequest::Schemas(input) => {
            reader.schemas(input.offset, input.limit.unwrap_or(catalog::DEFAULT_PAGE))
        }
        CatalogRequest::Search(input, kind) => reader.search(
            &catalog::SearchOptions {
                schema_pattern: input.schema_pattern.as_deref(),
                relation_pattern: input.relation_pattern.as_deref(),
                column_pattern: input.column_pattern.as_deref(),
                kind: *kind,
            },
            input.offset,
            input.limit.unwrap_or(catalog::DEFAULT_PAGE),
        ),
        CatalogRequest::Relations(input) => reader.relations(
            &input.schema,
            input.pattern.as_deref(),
            input.offset,
            input.limit.unwrap_or(catalog::DEFAULT_PAGE),
        ),
        CatalogRequest::Relation(input) => {
            reader.relation(&input.schema, &input.relation, &input.columns)
        }
    };
    let missing = match result {
        Ok(value) => return CatalogRead::Ready(value),
        Err(missing) => missing,
    };
    if let Some(scope) = missing.scope() {
        if reads(&scope) || refreshed.is_some_and(|refresh| refresh.idle_reports == idle_reports) {
            return CatalogRead::Wait;
        }
        if let Some(refresh) = refreshed {
            let error_for = |scope: &crate::catalog::Scope| match scope {
                crate::catalog::Scope::Schema(schema) => reader
                    .catalog
                    .schema(schema)
                    .and_then(|node| node.error_for(reader.member)),
                crate::catalog::Scope::Relation(schema, relation) => reader
                    .catalog
                    .relation(schema, relation)
                    .and_then(|node| node.error_for(reader.member)),
                crate::catalog::Scope::Connection => reader.catalog.error_for(reader.member),
            };
            let error = error_for(&scope).or_else(|| {
                refresh
                    .scope
                    .covers(&scope)
                    .then(|| error_for(&refresh.scope))
                    .flatten()
            });
            if let Some(error) = error {
                return CatalogRead::Failed(error.to_owned());
            }
        }
    }
    CatalogRead::Missing(missing)
}

/// The next step of a catalog tool call.
enum CatalogStep {
    Done(ToolResult),
    /// Wait for the cache or a refresh, with the scope started by this step.
    Wait {
        refreshed: Option<crate::catalog::Scope>,
    },
}

fn failure(code: &str, message: impl Into<String>) -> ToolResult {
    ToolResult {
        success: false,
        content: json!({"version": TOOL_SCHEMA_VERSION,
        "error": {"code": code, "message": message.into()}}),
    }
}

fn error_message(result: &ToolResult) -> String {
    result.content["error"]["message"]
        .as_str()
        .unwrap_or("The tool failed.")
        .to_owned()
}

/// Whether a dbt tool can answer soon, after Qrow reads the manifest.
fn manifest_is_loading(error: &ToolResult) -> bool {
    matches!(
        error.content["error"]["code"].as_str(),
        Some("manifest_loading" | "manifest_changed")
    )
}

/// The reply of a dbt tool for an MCP client. Errors of the manifest file can
/// contain local paths.
fn mcp_dbt_reply(result: ToolResult) -> crate::mcp::Reply {
    if result.success {
        return Ok(result.content);
    }
    Err(match result.content["error"]["code"].as_str() {
        Some("manifest_unavailable" | "manifest_unreadable") => {
            "Qrow cannot read the dbt manifest. Ask the user to check the dbt project in Connection Settings.".into()
        }
        _ => error_message(&result).into(),
    })
}

fn success(value: Value) -> ToolResult {
    if serde_json::to_vec(&value).is_ok_and(|bytes| bytes.len() <= MAX_TOOL_OUTPUT_BYTES) {
        ToolResult {
            success: true,
            content: value,
        }
    } else {
        failure("limit_reached", "The assistant tool output is too large.")
    }
}

/// Names the current step of a running query from the tab status, for example
/// `Executing` for `Executing…`. The spinner already shows that work continues.
fn running_step(status: &str) -> String {
    let step = status.trim_end_matches('…');
    if step.is_empty() {
        "Running".into()
    } else {
        step.into()
    }
}

/// Short inline subject shown beside a collapsed tool card's title.
fn tool_subject(kind: ToolKind, arguments: &Value, result: &Value) -> Option<String> {
    let preview = |text: &str| single_line_preview(text, 60);
    match kind {
        ToolKind::DescribeRelation => {
            let schema = arguments.get("schema").and_then(Value::as_str)?;
            let relation = arguments.get("relation").and_then(Value::as_str)?;
            preview(&format!("{schema}.{relation}"))
        }
        ToolKind::ListRelations => {
            let schema = arguments.get("schema").and_then(Value::as_str)?;
            match arguments
                .get("pattern")
                .and_then(Value::as_str)
                .filter(|p| !p.trim().is_empty())
            {
                Some(pattern) => preview(&format!("{schema} · {pattern}")),
                None => preview(schema),
            }
        }
        ToolKind::SearchCatalog => {
            let mut parts = Vec::new();
            for key in ["schema_pattern", "relation_pattern", "column_pattern"] {
                if let Some(value) = arguments
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    parts.push(value);
                }
            }
            (!parts.is_empty())
                .then(|| parts.join(" · "))
                .and_then(|s| preview(&s))
        }
        ToolKind::SearchModels => {
            if let Some(patterns) = arguments.get("patterns").and_then(Value::as_array) {
                let joined: Vec<&str> = patterns
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .collect();
                if !joined.is_empty() {
                    return preview(&joined.join(", "));
                }
            }
            arguments
                .get("text")
                .or_else(|| arguments.get("tag"))
                .and_then(Value::as_str)
                .and_then(preview)
        }
        ToolKind::DescribeModel | ToolKind::ReadLineage | ToolKind::ReadModelSql => arguments
            .get("model")
            .and_then(Value::as_str)
            .and_then(preview),
        ToolKind::PinResults => result
            .get("title")
            .or_else(|| arguments.get("title"))
            .and_then(Value::as_str)
            .and_then(preview),
        ToolKind::ReadResults => result
            .get("title")
            .and_then(Value::as_str)
            .and_then(preview)
            .or_else(|| {
                arguments
                    .get("result_id")
                    .and_then(Value::as_u64)
                    .map(|id| format!("Result #{id}"))
            }),
        ToolKind::AppendQuery => arguments
            .get("sql")
            .and_then(Value::as_str)
            .and_then(|sql| sql.lines().find(|line| !line.trim().is_empty()))
            .and_then(preview),
        _ => None,
    }
}

/// Returns the error message of a failed tool result as the first detail line.
fn error_line(result: &ToolResult) -> String {
    if result.success {
        return String::new();
    }
    result
        .content
        .pointer("/error/message")
        .and_then(Value::as_str)
        .map_or_else(String::new, |message| format!("Error: {message}\n"))
}

fn parse<T: for<'de> Deserialize<'de>>(value: Value) -> Result<T, ToolResult> {
    serde_json::from_value(value).map_err(|_| {
        failure(
            "invalid_arguments",
            "The assistant tool arguments are invalid.",
        )
    })
}

fn version(version: u32) -> Result<(), ToolResult> {
    if version == TOOL_SCHEMA_VERSION {
        Ok(())
    } else {
        Err(failure(
            "capability_missing",
            "The assistant tool version is not supported.",
        ))
    }
}

fn tab_closed() -> ToolResult {
    failure(
        "tab_closed",
        "The query tab of this conversation is closed. Wait for a new user instruction.",
    )
}

impl Qrow {
    fn tool_tab_id(&self, call: &ToolCall, requested: Uuid) -> Uuid {
        resolve_tab_id(
            requested,
            self.thread_tab_index(&call.thread_id)
                .map(|index| self.tabs[index].saved.id),
            self.tabs.iter().map(|tab| tab.saved.id),
        )
    }

    /// The index of the query tab that a call can change.
    fn tool_tab_index(&self, call: &ToolCall) -> Result<usize, ToolResult> {
        self.thread_tab_index(&call.thread_id)
            .ok_or_else(tab_closed)
    }

    fn tool_target(&self, call: &ToolCall) -> Option<ActionTarget> {
        self.thread_run(&call.thread_id)
            .and_then(|run| run.target.clone())
    }

    pub(super) fn answer_assistant_call(
        &mut self,
        call: ToolCall,
        ok: bool,
        content: Value,
        cx: &mut Context<Self>,
    ) {
        self.assistant_command(
            AssistantCommand::Answer {
                call,
                result: ToolResult {
                    success: ok,
                    content,
                },
            },
            cx,
        );
    }

    pub(super) fn handle_assistant_tool(
        &mut self,
        call: ToolCall,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.assistant.conversation(&call.thread_id).is_none()
            || self
                .thread_run(&call.thread_id)
                .and_then(|run| run.active_turn.as_deref())
                != Some(call.turn_id.as_str())
        {
            self.answer_assistant_call(
                call,
                false,
                failure("stale_target", "The conversation or turn changed.").content,
                cx,
            );
            return;
        }
        if let Some((result, structured)) = self.dispatch_assistant_tool(&call, window, cx) {
            self.finish_assistant_tool_with_structured(call, result, structured, cx);
        }
        cx.notify();
    }

    /// Record a tool call in the conversation and answer it.
    fn finish_assistant_tool(
        &mut self,
        call: ToolCall,
        result: ToolResult,
        cx: &mut Context<Self>,
    ) {
        self.finish_assistant_tool_with_structured(call, result, None, cx);
    }

    fn finish_assistant_tool_with_structured(
        &mut self,
        call: ToolCall,
        result: ToolResult,
        structured: Option<StoredToolDetail>,
        cx: &mut Context<Self>,
    ) {
        let name = call.name.clone();
        {
            let kind = ToolKind::from_name(&name);
            let target = result
                .content
                .get("tab_id")
                .or_else(|| call.arguments.get("tab_id"))
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id).ok())
                .and_then(|id| self.tabs.iter().find(|tab| tab.saved.id == id))
                .map(|tab| tab.saved.title.clone());
            let subject = tool_subject(kind, &call.arguments, &result.content);
            let (detail, _) = bound_text(&format!(
                "{}Arguments:\n{}\nResult:\n{}",
                error_line(&result),
                call.arguments,
                result.content
            ));
            let tool = ToolActivity {
                kind,
                subject,
                target,
                state: if result.success {
                    ToolState::Done(None)
                } else {
                    ToolState::Failed
                },
            };
            let mut entry = TranscriptEntry::tool(tool, call.turn_id.clone())
                .with_detail(detail)
                .appearing(cx.background_executor().now());
            if let Some(structured) = structured {
                entry = entry.with_structured(structured);
            }
            self.assistant_state
                .transcripts
                .entry(call.thread_id.clone())
                .or_default()
                .push(entry);
            self.answer_assistant_call(call, result.success, result.content, cx);
        }
    }

    fn dispatch_assistant_tool(
        &mut self,
        call: &ToolCall,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(ToolResult, Option<StoredToolDetail>)> {
        let result = match call.name.as_str() {
            "workspace-read-context" => self.tool_workspace(call, cx).map(|r| (r, None)),
            "tab-read-sql" => self.tool_read_sql(call, cx).map(|r| (r, None)),
            "tab-append-sql" => self.tool_append(call, window, cx),
            "tab-edit-sql" => self.tool_edit(call, window, cx),
            "query-run" => return self.tool_run(call, window, cx).map(|r| (r, None)),
            "query-cancel" => self.tool_cancel(call, cx).map(|r| (r, None)),
            "query-read-status" => self.tool_status(call, cx).map(|r| (r, None)),
            "query-read-results" => self.tool_results(call, cx).map(|r| (r, None)),
            "query-pin-results" => self.tool_pin_results(call, window, cx).map(|r| (r, None)),
            "query-fetch-results" => return self.tool_fetch(call, cx).map(|r| (r, None)),
            "query-read-logs" => self.tool_logs(call).map(|r| (r, None)),
            "catalog-list-schemas"
            | "catalog-search"
            | "catalog-list-relations"
            | "catalog-describe-relation" => {
                return self.tool_catalog(call, cx).map(|r| (r, None));
            }
            "dbt-search-models" | "dbt-describe-model" | "dbt-read-lineage" => self
                .tool_dbt(&call.name, call.arguments.clone())
                .map(|r| (r, None)),
            "dbt-read-sql" => return self.tool_dbt_sql(call, cx).map(|r| (r, None)),
            _ => Err(failure(
                "capability_missing",
                "This assistant tool is not available.",
            )),
        };
        Some(result.unwrap_or_else(|error| (error, None)))
    }

    fn tool_workspace(&mut self, call: &ToolCall, cx: &App) -> Result<ToolResult, ToolResult> {
        let args: VersionInput = parse(call.arguments.clone())?;
        version(args.version)?;
        // A read gives the current notes, also when the conversation has
        // them. Empty notes remove earlier notes.
        let (connection, notes) = self.conversation_connection_notes(&call.thread_id);
        let notes = notes.to_owned();
        let (_, record) = crate::assistant::notes::for_message(None, connection, &notes);
        let mut context = self.assistant_context(
            &call.thread_id,
            crate::assistant::notes::ContextNotes::Send(notes),
            cx,
        );
        // Ensure pinned_results never push workspace-read-context over the
        // 64 KiB tool output cap when SQL, catalog, and dbt context are large.
        let removed_pinned = serde_json::to_vec(&context)
            .is_ok_and(|bytes| bytes.len() > MAX_TOOL_OUTPUT_BYTES)
            && context
                .get_mut("selected_tab")
                .and_then(Value::as_object_mut)
                .and_then(|selected_tab| selected_tab.remove("pinned_results"))
                .is_some();
        if removed_pinned
            && let Some(tab) = self
                .thread_tab_index(&call.thread_id)
                .map(|index| &self.tabs[index])
        {
            let base_bytes =
                serde_json::to_vec(&context).map_or(MAX_TOOL_OUTPUT_BYTES, |b| b.len());
            let budget = MAX_TOOL_OUTPUT_BYTES
                .saturating_sub(base_bytes.saturating_add(64))
                .min(crate::assistant::broker::MAX_PINNED_RESULTS_SUMMARY_BYTES);
            let bounded = tab.pinned_result_summaries_bounded(budget, cx);
            if !bounded.is_empty()
                && let Some(selected_tab) = context
                    .get_mut("selected_tab")
                    .and_then(Value::as_object_mut)
            {
                selected_tab.insert("pinned_results".into(), json!(bounded));
            }
        }
        let result = success(context);
        // Codex has the notes only when it gets the result.
        if result.success {
            self.notes_read(&call.thread_id, record);
        }
        // This read binds later actions to the current state of the tab.
        let target = self
            .assistant_target(&call.thread_id, cx)
            .map(|mut target| {
                target.turn_id = call.turn_id.clone();
                target
            });
        self.thread_run_mut(&call.thread_id).target = target;
        Ok(result)
    }

    fn tool_read_sql(&self, call: &ToolCall, cx: &App) -> Result<ToolResult, ToolResult> {
        let mut args: SqlPageInput = parse(call.arguments.clone())?;
        version(args.version)?;
        args.tab_id = self.tool_tab_id(call, args.tab_id);
        let tab = self
            .tabs
            .iter()
            .find(|tab| tab.saved.id == args.tab_id)
            .ok_or_else(|| {
                failure(
                    "invalid_arguments",
                    "The query tab was not found. Read the workspace and use the exact tab ID it returns.",
                )
            })?;
        let sql = tab.input.read(cx).value().to_string();
        let selected = tab.input.read(cx).selected_range();
        let selected_range = (!selected.is_empty()).then_some(selected);
        let tab_profile = tab.saved.profile;
        let tab_revision = tab.revision;
        let database_type = self.tab_database_type(tab_profile);
        if sql.len() > MAX_SQL_BYTES {
            return Err(failure("limit_reached", "The SQL text is too large."));
        }
        let mut limit = args
            .limit
            .unwrap_or(MAX_SQL_PAGE_BYTES)
            .clamp(1, MAX_SQL_PAGE_BYTES);
        loop {
            let page = sql_page(&sql, args.offset, limit).ok_or_else(|| {
                failure(
                    "invalid_arguments",
                    "The offset is past the end of the SQL or inside a character. Use 0 or next_offset.",
                )
            })?;
            let (statement_ranges, statement_ranges_truncated) =
                context_statement_ranges_for(&sql, &page, database_type);
            let next_offset = (page.end < sql.len()).then_some(page.end);
            let value = json!({"version": 1, "tab_id": args.tab_id,
                "connection_id": tab_profile, "editor_revision": tab_revision,
                "selected_range": selected_range,
                "sql": &sql[page.clone()], "sql_offset": page.start, "sql_bytes": sql.len(),
                "next_offset": next_offset, "statement_ranges": statement_ranges,
                "statement_ranges_truncated": statement_ranges_truncated});
            // Escaped characters make the JSON of a page larger than its SQL.
            let fits =
                serde_json::to_vec(&value).is_ok_and(|bytes| bytes.len() <= MAX_TOOL_OUTPUT_BYTES);
            if fits || sql[page.clone()].chars().nth(1).is_none() {
                return Ok(success(value));
            }
            limit = page.len() / 2;
        }
    }

    fn tool_edit(
        &mut self,
        call: &ToolCall,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(ToolResult, Option<StoredToolDetail>), ToolResult> {
        let mut args: EditRequest = parse(call.arguments.clone())?;
        let index = self.tool_tab_index(call)?;
        let tab = &self.tabs[index];
        args.tab_id = tab.saved.id;
        args.connection_id = tab.saved.profile;
        let sql = tab.input.read(cx).value().to_string();
        let selected = tab.input.read(cx).selected_range();
        let document = EditorDocument {
            database_type: self.tab_database_type(tab.saved.profile),
            tab_id: tab.saved.id,
            connection_id: tab.saved.profile,
            revision: tab.revision,
            sql: &sql,
            selected_range: (!selected.is_empty()).then_some(selected.clone()),
            busy: tab.busy,
            sql_style: self.settings.sql_style(),
        };
        let plan = ToolBroker::new(self.tool_target(call))
            .plan_edit(
                CallIdentity {
                    conversation_id: &call.thread_id,
                    turn_id: &call.turn_id,
                },
                &args,
                &document,
            )
            .map_err(|error| ToolResult {
                success: false,
                content: json!({"version": 1, "error": error}),
            })?;
        let selected_before = document.selected_range;
        let editor = tab.input.clone();
        let appended_range = plan
            .edits
            .iter()
            .any(|edit| {
                edit.start == sql.len()
                    && edit.end == sql.len()
                    && !edit.replacement.trim().is_empty()
            })
            .then(|| crate::sql::statement_ranges_for(&plan.sql, document.database_type).pop())
            .flatten()
            .filter(|range| range.start >= sql.len());
        let mapped = appended_range
            .clone()
            .or_else(|| remap_selection(selected, &plan.edits));
        self.tabs[index].revision = self.tabs[index].revision.saturating_add(1);
        self.tabs[index].pending_assistant_edit = Some(plan.sql.clone());
        editor.update(cx, |editor, cx| {
            let scroll = editor.scroll_offset();
            editor.replace_all(plan.sql.clone(), window, cx);
            if let Some(range) = mapped {
                editor.set_selected_range(range, cx);
            }
            editor.set_scroll_offset(scroll, cx);
        });
        let selected = editor.read(cx).selected_range();
        let selected = (!selected.is_empty()).then_some(selected);
        // The edit moves the selection, and the target moves with it. A
        // selection that the user changed during the turn stays stale.
        if let Some(target) = &mut self.thread_run_mut(&call.thread_id).target
            && (appended_range.is_some() || target.selected_range == selected_before)
        {
            target.selected_range = selected.clone();
        }
        let revision = self.tabs[index].revision;
        let structured = (sql.len() + plan.sql.len() <= MAX_STRUCTURED_SQL_BYTES).then(|| {
            let range = appended_range.as_ref().or(selected.as_ref());
            StoredToolDetail::SqlEdit {
                tab_id: Some(plan.tab_id),
                before_sql: sql,
                after_sql: plan.sql.clone(),
                statement_start: range.map(|r| r.start),
                statement_end: range.map(|r| r.end),
                reverted: false,
            }
        });
        self.changed(cx);
        // A run without statement_range uses this selection, so the model does not read it back.
        Ok((
            success(
                json!({"version": 1, "tab_id": plan.tab_id, "editor_revision": revision,
                    "sql_bytes": plan.sql.len(), "formatted": plan.formatted,
                    "selected_range": selected}),
            ),
            structured,
        ))
    }

    fn tool_append(
        &mut self,
        call: &ToolCall,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(ToolResult, Option<StoredToolDetail>), ToolResult> {
        let mut args: AppendRequest = parse(call.arguments.clone())?;
        let index = self.tool_tab_index(call)?;
        let tab = &self.tabs[index];
        args.tab_id = tab.saved.id;
        args.connection_id = tab.saved.profile;
        let sql = tab.input.read(cx).value().to_string();
        let selected = tab.input.read(cx).selected_range();
        let document = EditorDocument {
            database_type: self.tab_database_type(tab.saved.profile),
            tab_id: tab.saved.id,
            connection_id: tab.saved.profile,
            revision: tab.revision,
            sql: &sql,
            selected_range: (!selected.is_empty()).then_some(selected),
            busy: tab.busy,
            sql_style: self.settings.sql_style(),
        };
        let plan = ToolBroker::new(self.tool_target(call))
            .plan_append(
                CallIdentity {
                    conversation_id: &call.thread_id,
                    turn_id: &call.turn_id,
                },
                &args,
                &document,
            )
            .map_err(|error| ToolResult {
                success: false,
                content: json!({"version": 1, "error": error}),
            })?;
        let editor = tab.input.clone();
        self.tabs[index].revision = self.tabs[index].revision.saturating_add(1);
        self.tabs[index].pending_assistant_edit = Some(plan.sql.clone());
        editor.update(cx, |editor, cx| {
            editor.replace_all(plan.sql.clone(), window, cx);
            editor.set_selected_range(plan.appended_range.clone(), cx);
        });
        if let Some(target) = &mut self.thread_run_mut(&call.thread_id).target {
            target.selected_range = Some(plan.appended_range.clone());
        }
        let revision = self.tabs[index].revision;
        let structured = (sql.len() + plan.sql.len() <= MAX_STRUCTURED_SQL_BYTES).then(|| {
            StoredToolDetail::SqlEdit {
                tab_id: Some(plan.tab_id),
                before_sql: sql,
                after_sql: plan.sql.clone(),
                statement_start: Some(plan.appended_range.start),
                statement_end: Some(plan.appended_range.end),
                reverted: false,
            }
        });
        self.thread_run_mut(&call.thread_id).appended_query = Some(AppendedQuery {
            turn_id: call.turn_id.clone(),
            tab_id: plan.tab_id,
            connection_id: args.connection_id,
            revision,
            selected_range: plan.appended_range.clone(),
        });
        self.changed(cx);
        Ok((
            success(
                json!({"version": 1, "tab_id": plan.tab_id, "editor_revision": revision,
                    "sql_bytes": plan.sql.len(), "statement_range": plan.appended_range,
                    "formatted": plan.formatted}),
            ),
            structured,
        ))
    }

    fn tool_run(
        &mut self,
        call: &ToolCall,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ToolResult> {
        let result = (|| {
            let input: RunInput = parse(call.arguments.clone())?;
            let index = self.tool_tab_index(call)?;
            let tab = &self.tabs[index];
            let sql = tab.input.read(cx).value().to_string();
            let selected = tab.input.read(cx).selected_range();
            let document = EditorDocument {
                database_type: self.tab_database_type(tab.saved.profile),
                tab_id: tab.saved.id,
                connection_id: tab.saved.profile,
                revision: tab.revision,
                sql: &sql,
                selected_range: (!selected.is_empty()).then_some(selected),
                busy: tab.busy,
                sql_style: self.settings.sql_style(),
            };
            let appended = self
                .thread_run(&call.thread_id)
                .and_then(|run| run.appended_query.as_ref());
            let mut args = run_request(input, appended, &call.turn_id, &document)?;
            args.tab_id = tab.saved.id;
            args.connection_id = tab.saved.profile.ok_or_else(|| {
                failure(
                    "no_action_target",
                    "Connect the query tab of this conversation before running SQL.",
                )
            })?;
            let plan = ToolBroker::new(self.tool_target(call))
                .plan_run(
                    CallIdentity {
                        conversation_id: &call.thread_id,
                        turn_id: &call.turn_id,
                    },
                    &args,
                    &document,
                )
                .map_err(|error| ToolResult {
                    success: false,
                    content: json!({"version": 1, "error": error}),
                })?;
            let profile = self
                .profiles
                .iter()
                .find(|profile| profile.id == args.connection_id);
            // Blocked SQL never asks for approval.
            if let Some(profile) = profile
                && let Err(error) = profile.check_read_only(&plan.sql)
            {
                return Err(failure("read_only_connection", error.to_string()));
            }
            if self
                .thread_run(&call.thread_id)
                .is_some_and(|run| run.pending_query.is_some())
            {
                return Err(failure(
                    "tab_busy",
                    "Another assistant query request is pending.",
                ));
            }
            let statement_range = args
                .statement_range
                .clone()
                .or(document.selected_range.clone());
            if let Some(range) = args.statement_range {
                tab.input.update(cx, |editor, cx| {
                    editor.set_selected_range(range.clone(), cx);
                });
                if let Some(target) = &mut self.thread_run_mut(&call.thread_id).target {
                    target.selected_range = Some(range);
                }
            }
            let mode = self
                .assistant
                .conversations
                .iter()
                .find(|conversation| conversation.thread_id == call.thread_id)
                .map(|conversation| conversation.execution_mode)
                .unwrap_or_default();
            let sql_read_only =
                crate::sql::read_only::check_auto_run(&plan.sql, document.database_type).is_ok();
            let automatic = match mode {
                crate::model::AssistantExecutionMode::AskBeforeRunning => false,
                crate::model::AssistantExecutionMode::AutoRunReadOnly => sql_read_only,
                crate::model::AssistantExecutionMode::RunAutomatically => true,
            };
            // Web results can tell the assistant to run SQL, so a query after
            // a search in the same turn always waits for approval.
            let searched = self
                .thread_run(&call.thread_id)
                .and_then(|run| run.web_search_turn.as_deref())
                == Some(call.turn_id.as_str());
            let approved = automatic && !searched;
            self.thread_run_mut(&call.thread_id).pending_query = Some(PendingQuery {
                call: call.clone(),
                tab_id: plan.tab_id,
                revision: plan.expected_revision,
                sql: plan.sql,
                statement_range,
                approved,
                started: false,
                kind: PendingQueryKind::Run,
                activity_index: None,
                detached: false,
                first_row: 0,
                held_after_web_search: searched,
                sql_read_only,
            });
            if approved {
                self.begin_assistant_query(&call.thread_id, cx);
            }
            Ok(())
        })();
        result.err()
    }

    pub(super) fn approve_assistant_query(
        &mut self,
        thread_id: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(pending) = &mut self.thread_run_mut(thread_id).pending_query {
            pending.approved = true;
        }
        self.begin_assistant_query(thread_id, cx);
    }

    pub(super) fn cancel_assistant_approval(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if let Some(pending) = self.thread_run_mut(thread_id).pending_query.take() {
            self.record_assistant_query_cancelled(
                &pending,
                "You cancelled this query request.",
                cx,
            );
            self.answer_assistant_call(
                pending.call,
                false,
                failure(
                    "approval_cancelled",
                    "The user cancelled this query request.",
                )
                .content,
                cx,
            );
        }
        cx.notify();
    }

    fn begin_assistant_query(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        let Some(pending) = self
            .thread_run(thread_id)
            .and_then(|run| run.pending_query.as_ref())
        else {
            return;
        };
        if !pending.approved || pending.started {
            return;
        }
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.saved.id == pending.tab_id)
            .filter(|index| self.thread_tab_index(thread_id) == Some(*index));
        let valid = index.is_some_and(|index| {
            let tab = &self.tabs[index];
            if tab.revision != pending.revision || tab.busy {
                return false;
            }
            let sql = tab.input.read(cx).value();
            let selected = tab.input.read(cx).selected_range();
            let text = if selected.is_empty() {
                sql.as_ref()
            } else {
                sql.get(selected).unwrap_or("")
            };
            text == pending.sql
        });
        let (Some(index), true) = (index, valid) else {
            let pending = self.thread_run_mut(thread_id).pending_query.take().unwrap();
            self.answer_assistant_call(
                pending.call,
                false,
                failure(
                    "stale_revision",
                    "The query target changed. Send a new instruction before running.",
                )
                .content,
                cx,
            );
            return;
        };
        let kind = pending.kind;
        let query = pending.sql.clone();
        if let Some(pending) = &mut self.thread_run_mut(thread_id).pending_query {
            pending.started = true;
        }
        let started = match kind {
            PendingQueryKind::Run => self.run_tab_sql(index, query, false, cx),
            PendingQueryKind::Fetch => {
                self.next_tab_page(index, cx);
                self.tabs[index].busy
            }
        };
        if !started {
            let pending = self.thread_run_mut(thread_id).pending_query.take().unwrap();
            self.answer_assistant_call(
                pending.call,
                false,
                failure(
                    "query_not_started",
                    "Qrow could not start this query. Check the query tab and connection.",
                )
                .content,
                cx,
            );
            return;
        }
        self.record_assistant_query_started(thread_id, cx);
        self.complete_assistant_query(thread_id, cx);
    }

    /// Describes an assistant query request as a tool call card.
    pub(super) fn assistant_query_tool(
        &self,
        pending: &PendingQuery,
        state: ToolState,
    ) -> ToolActivity {
        let subject = (pending.kind == PendingQueryKind::Run)
            .then(|| {
                pending
                    .sql
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .and_then(|line| single_line_preview(line, 60))
            })
            .flatten();
        ToolActivity {
            kind: match pending.kind {
                PendingQueryKind::Run => ToolKind::RunQuery,
                PendingQueryKind::Fetch => ToolKind::FetchRows,
            },
            subject,
            target: self
                .tabs
                .iter()
                .find(|tab| tab.saved.id == pending.tab_id)
                .map(|tab| tab.saved.title.clone()),
            state,
        }
    }

    fn assistant_query_structured(pending: &PendingQuery) -> Option<StoredToolDetail> {
        (pending.kind == PendingQueryKind::Run && pending.sql.len() <= MAX_STRUCTURED_SQL_BYTES)
            .then(|| StoredToolDetail::SqlRun {
                tab_id: Some(pending.tab_id),
                sql: pending.sql.clone(),
                statement_start: pending.statement_range.as_ref().map(|r| r.start),
                statement_end: pending.statement_range.as_ref().map(|r| r.end),
            })
    }

    /// Records a query request that Qrow did not run, with the reason.
    pub(super) fn record_assistant_query_cancelled(
        &mut self,
        pending: &PendingQuery,
        reason: &str,
        cx: &mut Context<Self>,
    ) {
        let mut entry = TranscriptEntry::tool(
            self.assistant_query_tool(pending, ToolState::Cancelled),
            pending.call.turn_id.clone(),
        )
        .with_detail(bound_text(&format!("{reason}\nQuery:\n{}", pending.sql)).0)
        .appearing(cx.background_executor().now());
        if let Some(structured) = Self::assistant_query_structured(pending) {
            entry = entry.with_structured(structured);
        }
        self.assistant_state
            .transcripts
            .entry(pending.call.thread_id.clone())
            .or_default()
            .push(entry);
    }

    fn record_assistant_query_started(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        let Some(pending) = self
            .thread_run(thread_id)
            .and_then(|run| run.pending_query.as_ref())
        else {
            return;
        };
        let thread = pending.call.thread_id.clone();
        let turn = pending.call.turn_id.clone();
        let tool = self.assistant_query_tool(pending, ToolState::Running("Preparing".into()));
        let detail = bound_text(&format!("Query:\n{}", pending.sql)).0;
        let structured = Self::assistant_query_structured(pending);
        let entries = self.assistant_state.transcripts.entry(thread).or_default();
        let index = entries.len();
        let mut entry = TranscriptEntry::tool(tool, turn)
            .with_detail(detail)
            .appearing(cx.background_executor().now());
        if let Some(structured) = structured {
            entry = entry.with_structured(structured);
        }
        entries.push(entry);
        if let Some(pending) = &mut self.thread_run_mut(thread_id).pending_query {
            pending.activity_index = Some(index);
        }
        cx.notify();
    }

    /// Updates the tool card of a running assistant query in each
    /// conversation, and answers the calls of queries that ended.
    pub(super) fn tick_assistant_queries(&mut self, cx: &mut Context<Self>) {
        let threads: Vec<_> = self
            .assistant_state
            .runs
            .iter()
            .filter(|(_, run)| run.pending_query.is_some())
            .map(|(thread, _)| thread.clone())
            .collect();
        for thread in threads {
            self.update_assistant_query_progress(&thread, cx);
            self.complete_assistant_query(&thread, cx);
        }
    }

    fn update_assistant_query_progress(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        let Some(pending) = self
            .thread_run(thread_id)
            .and_then(|run| run.pending_query.as_ref())
        else {
            return;
        };
        let Some(index) = pending.activity_index else {
            return;
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.saved.id == pending.tab_id) else {
            return;
        };
        let state = ToolState::Running(running_step(&tab.status));
        if let Some(entry) = self
            .assistant_state
            .transcripts
            .get_mut(thread_id)
            .and_then(|entries| entries.get_mut(index))
            && entry.tool.as_ref().is_some_and(|tool| tool.state != state)
        {
            entry.set_tool_state(state);
            cx.notify();
        }
    }

    fn complete_assistant_query(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        let Some(pending) = self
            .thread_run(thread_id)
            .and_then(|run| run.pending_query.as_ref())
        else {
            return;
        };
        if !pending.started {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|tab| tab.saved.id == pending.tab_id) else {
            return;
        };
        if tab.busy {
            return;
        }
        let (columns, rows) = tab.live_rows(cx);
        let elapsed = tab.live_result().and_then(|result| result.elapsed);
        let ok = !tab.status.starts_with("Error")
            && !tab.status.starts_with("Rejected")
            && !tab.status.starts_with("Cancelled");
        let mut content = json!({"version": 1, "tab_id": tab.saved.id, "status": tab.status_label(),
            "columns": columns,
            "downloaded_rows": rows.row_count(), "more_rows_available": tab.more,
            "duration_seconds": elapsed.map(|duration| duration.as_secs_f64())});
        if ok {
            // Returning the first rows saves a query-read-results call and a model turn.
            let used =
                serde_json::to_vec(&content).map_or(MAX_TOOL_OUTPUT_BYTES, |bytes| bytes.len());
            let preview = preview_rows(rows, pending.first_row, used);
            content["rows"] = json!(preview.rows);
            content["next_offset"] = json!(preview.next_offset);
            content["more_downloaded_rows"] = json!(preview.next_offset < rows.row_count());
            if !preview.omitted_row_offsets.is_empty() {
                content["omitted_row_offsets"] = json!(preview.omitted_row_offsets);
            }
        }
        let state = if ok {
            ToolState::QueryResult {
                rows: rows.row_count(),
                more: tab.more,
                elapsed,
            }
        } else if tab.status.starts_with("Cancelled") {
            ToolState::Cancelled
        } else {
            ToolState::Failed
        };
        let status = (!ok).then(|| format!("Status: {}\n", tab.status_label()));
        let pending = self.thread_run_mut(thread_id).pending_query.take().unwrap();
        let tool = self.assistant_query_tool(&pending, state);
        let structured = Self::assistant_query_structured(&pending);
        let detail = bound_text(&format!(
            "{}Query:\n{}\nResult:\n{}",
            status.unwrap_or_default(),
            pending.sql,
            content
        ))
        .0;
        let entries = self
            .assistant_state
            .transcripts
            .entry(pending.call.thread_id.clone())
            .or_default();
        if let Some(existing) = pending
            .activity_index
            .and_then(|index| entries.get_mut(index))
        {
            existing.structured = structured;
            existing.update_tool(tool, detail);
        } else {
            let mut entry = TranscriptEntry::tool(tool, pending.call.turn_id.clone())
                .with_detail(detail)
                .appearing(cx.background_executor().now());
            if let Some(structured) = structured {
                entry = entry.with_structured(structured);
            }
            entries.push(entry);
        }
        if !pending.detached {
            self.answer_assistant_call(pending.call, ok, content, cx);
        }
    }

    fn tool_cancel(
        &mut self,
        call: &ToolCall,
        cx: &mut Context<Self>,
    ) -> Result<ToolResult, ToolResult> {
        let mut args: TargetInput = parse(call.arguments.clone())?;
        version(args.version)?;
        let index = self.tool_tab_index(call)?;
        args.tab_id = self.tabs[index].saved.id;
        args.connection_id = self.tabs[index].saved.profile.ok_or_else(|| {
            failure(
                "no_action_target",
                "The query tab of this conversation has no connection.",
            )
        })?;
        let target = self
            .tool_target(call)
            .ok_or_else(|| failure("no_action_target", "Wait for a new user message."))?;
        if target.conversation_id != call.thread_id
            || target.turn_id != call.turn_id
            || target.tab_id != args.tab_id
            || target.connection_id != Some(args.connection_id)
            || self.tabs[index].saved.id != args.tab_id
        {
            return Err(failure(
                "stale_target",
                "The query tab or connection of this conversation changed. Read the workspace and retry.",
            ));
        }
        let was_running = self.tabs[index].busy;
        if was_running {
            self.cancel_tab(index, cx);
        }
        Ok(success(
            json!({"version": 1, "tab_id": args.tab_id, "cancellation_requested": was_running}),
        ))
    }

    fn tool_status(&self, call: &ToolCall, cx: &App) -> Result<ToolResult, ToolResult> {
        let mut args: TabInput = parse(call.arguments.clone())?;
        version(args.version)?;
        args.tab_id = self.tool_tab_id(call, args.tab_id);
        let tab = self
            .tabs
            .iter()
            .find(|tab| tab.saved.id == args.tab_id)
            .ok_or_else(|| failure("invalid_arguments", "The query tab was not found."))?;
        let (columns, rows) = tab.live_rows(cx);
        let mut content = json!({"version": 1, "tab_id": args.tab_id, "status": tab.status_label(),
            "running": tab.busy, "cancelling": tab.cancelling,
            "columns": columns,
            "downloaded_rows": rows.row_count(), "more_rows_available": tab.more,
            "pinned_results": [],
            "latest_error": tab.output.latest_error().map(|entry| bound_text(&entry.text).0)});
        let base_bytes = serde_json::to_vec(&content).map_or(MAX_TOOL_OUTPUT_BYTES, |b| b.len());
        let budget = MAX_TOOL_OUTPUT_BYTES
            .saturating_sub(base_bytes.saturating_add(96))
            .min(crate::assistant::broker::MAX_PINNED_RESULTS_SUMMARY_BYTES);
        let total_pinned = tab.pinned_results();
        let pinned_results = tab.pinned_result_summaries_bounded(budget, cx);
        content["pinned_results"] = json!(pinned_results);
        if pinned_results.len() < total_pinned {
            content["pinned_results_truncated"] = json!(true);
            if serde_json::to_vec(&content).is_ok_and(|bytes| bytes.len() > MAX_TOOL_OUTPUT_BYTES)
                && let Some(object) = content.as_object_mut()
            {
                object.remove("pinned_results_truncated");
            }
        }
        Ok(success(content))
    }

    fn tool_results(&self, call: &ToolCall, cx: &App) -> Result<ToolResult, ToolResult> {
        let mut args: RowsInput = parse(call.arguments.clone())?;
        version(args.version)?;
        // Result IDs are per-tab (starting at 1 in every tab), so never fall
        // back to the conversation tab when a caller requests a specific result_id.
        if args.result_id.is_none() {
            args.tab_id = self.tool_tab_id(call, args.tab_id);
        }
        if self.tool_target(call).is_none() {
            return Err(failure("no_action_target", "Wait for a new user message."));
        }
        let tab = self
            .tabs
            .iter()
            .find(|tab| tab.saved.id == args.tab_id)
            .ok_or_else(|| failure("invalid_arguments", "The query tab was not found."))?;
        let (columns, rows, result_meta) = match args.result_id {
            Some(id) => {
                let result = tab.result(id).ok_or_else(|| {
                    failure(
                        "result_unavailable",
                        "The requested result tab was not found.",
                    )
                })?;
                let (columns, rows) = tab.result_rows(id, cx).ok_or_else(|| {
                    failure(
                        "result_unavailable",
                        "The requested result tab was not found.",
                    )
                })?;
                (
                    columns,
                    rows,
                    Some((id, result.title.clone(), result.pinned)),
                )
            }
            None => {
                let (columns, rows) = tab.live_rows(cx);
                (columns, rows, None)
            }
        };
        let mut content = json!({"version": 1, "tab_id": args.tab_id,
            "columns": columns,
            "downloaded_rows": rows.row_count(), "rows": [], "next_offset": args.offset,
            "more_downloaded_rows": false, "truncated": false, "omitted_row_offsets": []});
        if let Some((result_id, title, pinned)) = result_meta {
            content["result_id"] = json!(result_id);
            content["title"] = json!(title);
            content["pinned"] = json!(pinned);
        }
        let used = serde_json::to_vec(&content).map_or(MAX_TOOL_OUTPUT_BYTES, |bytes| bytes.len());
        let bounded =
            bound_rows_after(rows, args.offset, args.count, used).map_err(|error| ToolResult {
                success: false,
                content: json!({"version": 1, "error": error}),
            })?;
        content["rows"] = json!(bounded.rows);
        content["next_offset"] = json!(bounded.next_offset);
        content["more_downloaded_rows"] = json!(bounded.next_offset < rows.row_count());
        content["truncated"] = json!(bounded.truncated);
        content["omitted_row_offsets"] = json!(bounded.omitted_row_offsets);
        Ok(success(content))
    }

    fn tool_pin_results(
        &mut self,
        call: &ToolCall,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<ToolResult, ToolResult> {
        let args: PinResultsInput = parse(call.arguments.clone())?;
        version(args.version)?;
        let index = self.tool_tab_index(call)?;
        let tab_id = self.tabs[index].saved.id;
        if args.tab_id != tab_id {
            return Err(failure(
                "invalid_arguments",
                "You can pin results only in the query tab of this conversation.",
            ));
        }
        let target = self
            .tool_target(call)
            .ok_or_else(|| failure("no_action_target", "Wait for a new user message."))?;
        if target.conversation_id != call.thread_id
            || target.turn_id != call.turn_id
            || target.tab_id != tab_id
            || target.connection_id != self.tabs[index].saved.profile
        {
            return Err(failure(
                "stale_target",
                "The query tab or connection of this conversation changed. Read the workspace and retry.",
            ));
        }
        let result_id = args
            .result_id
            .or(self.tabs[index].live)
            .unwrap_or(self.tabs[index].active_result);
        let title = match args.title {
            Some(raw) => {
                let trimmed = raw.trim().to_owned();
                if trimmed.is_empty() {
                    return Err(failure("invalid_arguments", "Result name cannot be empty."));
                }
                if trimmed.chars().count() > MAX_TAB_TITLE {
                    return Err(failure(
                        "invalid_arguments",
                        format!("Result name must be {MAX_TAB_TITLE} characters or fewer."),
                    ));
                }
                if self.tabs[index]
                    .results
                    .iter()
                    .any(|result| result.id != result_id && result.title == trimmed)
                {
                    return Err(failure(
                        "invalid_arguments",
                        "A result with this name already exists in this tab.",
                    ));
                }
                Some(trimmed)
            }
            None => None,
        };
        let pinned_count = self.tabs[index].pinned_results();
        let Some(result) = self.tabs[index].result_mut(result_id) else {
            return Err(failure(
                "result_unavailable",
                "The requested result tab was not found.",
            ));
        };
        if !result.pinned && pinned_count >= MAX_PINNED_RESULTS {
            return Err(failure(
                "limit_reached",
                format!("Unpin a result first. Up to {MAX_PINNED_RESULTS} results can be pinned."),
            ));
        }
        result.pinned = true;
        if let Some(title) = title {
            result.title = title;
        }
        let final_title = result.title.clone();
        let downloaded_rows = result.table.read(cx).delegate().rows.len();
        self.prepare_spare_result(index, window, cx);
        Ok(success(json!({
            "version": 1,
            "tab_id": tab_id,
            "result_id": result_id,
            "title": final_title,
            "pinned": true,
            "downloaded_rows": downloaded_rows,
        })))
    }

    fn tool_fetch(&mut self, call: &ToolCall, cx: &mut Context<Self>) -> Option<ToolResult> {
        let result = (|| {
            let mut args: TargetInput = parse(call.arguments.clone())?;
            version(args.version)?;
            let index = self.tool_tab_index(call)?;
            args.tab_id = self.tabs[index].saved.id;
            args.connection_id = self.tabs[index].saved.profile.ok_or_else(|| {
                failure(
                    "no_action_target",
                    "The query tab of this conversation has no connection.",
                )
            })?;
            let target = self
                .tool_target(call)
                .ok_or_else(|| failure("no_action_target", "Wait for a new user message."))?;
            let tab = &self.tabs[index];
            if target.conversation_id != call.thread_id
                || target.turn_id != call.turn_id
                || target.tab_id != args.tab_id
                || target.connection_id != Some(args.connection_id)
                || tab.saved.id != args.tab_id
            {
                return Err(failure(
                    "stale_target",
                    "The query tab or connection of this conversation changed. Read the workspace and retry.",
                ));
            }
            if tab.busy || !tab.more {
                return Err(failure(
                    "result_unavailable",
                    "No more downloaded result batch is available.",
                ));
            }
            if self
                .thread_run(&call.thread_id)
                .is_some_and(|run| run.pending_query.is_some())
            {
                return Err(failure(
                    "tab_busy",
                    "Another assistant query request is pending.",
                ));
            }
            let worker = tab.worker.as_ref().ok_or_else(|| {
                failure(
                    "result_unavailable",
                    "The query worker is no longer available.",
                )
            })?;
            let (next_page, first_row) = match tab.live_result() {
                Some(result) => {
                    let data = result.table.read(cx).delegate();
                    (data.pagination.pages(data.rows.len()), data.rows.len())
                }
                None => (0, 0),
            };
            worker.more();
            let tab = &mut self.tabs[index];
            tab.pending_page = Some(next_page);
            tab.busy = true;
            tab.cancelling = false;
            tab.started = Some(Instant::now());
            tab.set_status("Fetching next batch…");
            let pending = PendingQuery {
                call: call.clone(),
                tab_id: tab.saved.id,
                revision: tab.revision,
                sql: tab.input.read(cx).value().to_string(),
                statement_range: None,
                approved: true,
                started: true,
                kind: PendingQueryKind::Fetch,
                activity_index: None,
                detached: false,
                first_row,
                held_after_web_search: false,
                sql_read_only: true,
            };
            self.thread_run_mut(&call.thread_id).pending_query = Some(pending);
            self.record_assistant_query_started(&call.thread_id, cx);
            Ok(())
        })();
        result.err()
    }

    fn tool_catalog(&mut self, call: &ToolCall, cx: &mut Context<Self>) -> Option<ToolResult> {
        match self.catalog_step(call, None, cx) {
            CatalogStep::Done(result) => Some(result),
            CatalogStep::Wait { refreshed } => {
                let connection = call
                    .arguments
                    .get("connection_id")
                    .and_then(Value::as_str)
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .unwrap_or_default();
                let refreshed = refreshed.map(|scope| StartedRefresh {
                    idle_reports: self.catalog.idle_reports(connection),
                    scope,
                });
                self.thread_run_mut(&call.thread_id)
                    .catalog_calls
                    .push(PendingCatalogCall {
                        call: call.clone(),
                        deadline: Instant::now() + MAX_CATALOG_WAIT,
                        refreshed,
                        connection,
                    });
                None
            }
        }
    }

    /// Answers a metadata tool of an MCP client. Data that the cache does not
    /// have is read with the connection of the call, never through another
    /// member of a shared catalog.
    pub(super) fn mcp_metadata(
        &mut self,
        name: &str,
        arguments: &Value,
        started: Option<&StartedRefresh>,
        cx: &mut Context<Self>,
    ) -> Metadata {
        let mut args = arguments.clone();
        args["version"] = json!(TOOL_SCHEMA_VERSION);
        if name == "dbt-read-sql" {
            return match self.dbt_sql_reader(&args) {
                Ok(read) => {
                    let (reply, receiver) = std::sync::mpsc::channel();
                    let wake = self.wake.clone();
                    cx.background_executor()
                        .spawn(async move {
                            let _ = reply.send(mcp_dbt_reply(read()));
                            let _ = wake.try_send(());
                        })
                        .detach();
                    Metadata::Background(receiver)
                }
                Err(error) if manifest_is_loading(&error) => Metadata::Wait(None),
                Err(error) => Metadata::Done(mcp_dbt_reply(error)),
            };
        }
        if name.starts_with("dbt-") {
            return match self.tool_dbt(name, args) {
                Err(error) if manifest_is_loading(&error) => Metadata::Wait(None),
                Ok(result) | Err(result) => Metadata::Done(mcp_dbt_reply(result)),
            };
        }
        let request = match CatalogRequest::parse(name, args) {
            Ok(request) => request,
            Err(error) => return Metadata::Done(Err(error_message(&error).into())),
        };
        let id = request.connection_id();
        let Some(profile) = self
            .profiles
            .iter()
            .find(|profile| profile.id == id && profile.catalog.browses())
        else {
            return Metadata::Done(Err("Schema browsing is off for this connection. Query its system catalog with query_run.".into()));
        };
        let settings = crate::model::effective_catalog(profile, &self.shared_catalogs);
        let needs_sign_in = !self.catalog_warm(id)
            && match profile.authentication {
                Authentication::Password => false,
                Authentication::Oidc { sign_in } => {
                    self.sign_in_changing(sign_in) || self.sign_in_needs_browser(sign_in)
                }
                Authentication::TrinoExternal => {
                    self.external_auth.status(id) != crate::external_auth::Status::SignedIn
                }
            };
        self.ensure_catalog(id);
        // The worker loads the cache by itself, soon after it starts.
        let Some(catalog) = self.catalog.catalog(id) else {
            return Metadata::Wait(None);
        };
        let reader = catalog::Reader {
            catalog,
            member: id,
            settings: &settings,
            now: crate::catalog::now(),
        };
        let missing = match read_catalog(
            &request,
            &reader,
            started,
            self.catalog.idle_reports(id),
            |scope| self.catalog.reads(id, scope),
        ) {
            CatalogRead::Ready(mut value) => {
                if matches!(request, CatalogRequest::Relation(_)) {
                    self.add_dbt(id, &mut value);
                }
                return Metadata::Done(Ok(value));
            }
            CatalogRead::Wait => return Metadata::Wait(None),
            // The cause can contain details of the connection or the sign-in.
            CatalogRead::Failed(_) => {
                return Metadata::Done(Err("Qrow could not read this from the database. Query the system catalog with query_run, or ask the user to check the connection in Qrow.".into()));
            }
            CatalogRead::Missing(missing) => missing,
        };
        // The first refresh can show that more is missing, for example the
        // columns of a table after the list of schemas. Do not repeat one.
        let Some(scope) = missing
            .scope()
            .filter(|scope| started.is_none_or(|started| started.scope != *scope))
        else {
            return Metadata::Done(Err(missing.error().1.into()));
        };
        if needs_sign_in {
            return Metadata::Done(Err("Qrow has not read this yet, and the connection needs a browser sign-in. Run a query on the connection first, then call this tool again.".into()));
        }
        let idle_reports = self.catalog.idle_reports(id);
        self.refresh_catalog(id, scope.clone(), cx);
        Metadata::Wait(Some(StartedRefresh {
            idle_reports,
            scope,
        }))
    }

    /// Answer a catalog tool call from the cache. A call for data that the
    /// cache does not have waits while a refresh reads it. A call that has
    /// not started a refresh can start one when a tab is connected.
    fn catalog_step(
        &mut self,
        call: &ToolCall,
        refreshed: Option<&StartedRefresh>,
        cx: &mut Context<Self>,
    ) -> CatalogStep {
        let request = match CatalogRequest::parse(&call.name, call.arguments.clone()) {
            Ok(request) => request,
            Err(error) => return CatalogStep::Done(error),
        };
        let id = request.connection_id();
        let Some(profile) = self.profiles.iter().find(|profile| profile.id == id) else {
            return CatalogStep::Done(failure(
                "invalid_arguments",
                "The connection was not found. Use a connection ID from the workspace context.",
            ));
        };
        if !profile.catalog.browses() {
            return CatalogStep::Done(failure(
                "schema_browsing_off",
                "Schema browsing is off for this connection, so Qrow has no schema catalog for it. Ask the user to set Refresh on the Metadata page of the connection settings, or query the system catalog with SQL for this connector with query-run.",
            ));
        }
        let settings = crate::model::effective_catalog(profile, &self.shared_catalogs);
        self.ensure_catalog(id);
        // The worker loads the cache by itself, soon after it starts.
        let Some(catalog) = self.catalog.catalog(id) else {
            return CatalogStep::Wait { refreshed: None };
        };
        let reader = catalog::Reader {
            catalog,
            member: id,
            settings: &settings,
            now: crate::catalog::now(),
        };
        let missing = match read_catalog(
            &request,
            &reader,
            refreshed,
            self.catalog.idle_reports(id),
            |scope| self.catalog.reads(id, scope),
        ) {
            CatalogRead::Ready(mut value) => {
                value["version"] = json!(TOOL_SCHEMA_VERSION);
                value["connection_id"] = json!(id);
                if matches!(request, CatalogRequest::Relation(_)) {
                    self.add_dbt(id, &mut value);
                }
                return CatalogStep::Done(success(value));
            }
            CatalogRead::Wait => return CatalogStep::Wait { refreshed: None },
            CatalogRead::Failed(error) => {
                return CatalogStep::Done(failure(
                    "refresh_failed",
                    format!("Qrow could not read it from the database: {error}"),
                ));
            }
            CatalogRead::Missing(missing) => missing,
        };
        if refreshed.is_none()
            && self.catalog_warm(id)
            && let Some(scope) = missing.scope()
        {
            self.refresh_catalog(id, scope.clone(), cx);
            return CatalogStep::Wait {
                refreshed: Some(scope),
            };
        }
        let (code, message) = missing.error();
        CatalogStep::Done(failure(code, message))
    }

    /// Add the unique ID of the dbt resource that builds a described table.
    /// dbt-describe-model gives its details.
    fn add_dbt(&self, id: Uuid, value: &mut Value) {
        let Some(profile) = self.profiles.iter().find(|profile| profile.id == id) else {
            return;
        };
        let state = profile.dbt.as_ref().and(self.dbt.state(id));
        let Some(project) = self.dbt_project(profile, state) else {
            return;
        };
        let (Some(schema), Some(relation)) = (value["schema"].as_str(), value["relation"].as_str())
        else {
            return;
        };
        if let Some(position) = project.entry_for(schema, relation) {
            value["dbt_model"] = json!(project.index.entry(position).unique_id);
        }
    }

    /// The connection of a dbt tool call and the state of its manifest,
    /// which has an index.
    fn dbt_target(
        &self,
        arguments: &Value,
    ) -> Result<
        (
            &crate::model::Profile,
            &Arc<crate::dbt::worker::ManifestState>,
        ),
        ToolResult,
    > {
        let connection = arguments
            .get("connection_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok());
        let profile = connection
            .and_then(|id| self.profiles.iter().find(|profile| profile.id == id))
            .ok_or_else(|| {
                failure(
                    "invalid_arguments",
                    "The connection was not found. Use a connection ID from the workspace context.",
                )
            })?;
        if profile.dbt.is_none() {
            return Err(failure(
                "no_dbt_project",
                "This connection has no dbt project. The user can attach one in Connection Settings.",
            ));
        }
        let state = self.dbt.state(profile.id);
        match state {
            Some(state) if state.index.is_some() => Ok((profile, state)),
            _ => Err(match state.and_then(|state| state.error.as_ref()) {
                Some(error) => failure("manifest_unavailable", error.to_string()),
                None => failure(
                    "manifest_loading",
                    "Qrow is reading the dbt manifest. Try again in a few seconds.",
                ),
            }),
        }
    }

    /// Prepare to read the SQL of a model from the manifest. The returned
    /// function reads the file, so it belongs in the background.
    fn dbt_sql_reader(
        &self,
        arguments: &Value,
    ) -> Result<impl FnOnce() -> ToolResult + Send + 'static, ToolResult> {
        use crate::assistant::dbt;
        let input: DbtSqlInput = parse(arguments.clone())?;
        version(input.version)?;
        let (profile, state) = self.dbt_target(arguments)?;
        // The positions of the SQL in the file are wrong after a change,
        // and the model can be new. A refresh makes them right.
        if !state.is_current() {
            self.dbt.refresh_path(&state.path);
            return Err(failure(
                "manifest_changed",
                "The dbt manifest changed after Qrow read it. Qrow reads it again now; try again in a few seconds.",
            ));
        }
        let connection = profile.id;
        let project = profile.dbt.clone().unwrap();
        let state = state.clone();
        Ok(move || {
            let index = state.index.as_ref().expect("a target has an index");
            let project = dbt::Project::new(index, &project, state.refreshed, false);
            let fail = |error: dbt::Failure| failure(error.code, error.message);
            let changed = || {
                failure(
                    "manifest_changed",
                    "The dbt manifest changed while Qrow read it. Try again in a few seconds.",
                )
            };
            let result = (|| {
                let position = project.resolve(&input.model).map_err(fail)?;
                let mut value = project
                    .read_sql(
                        position,
                        &state.path,
                        input.code.as_deref() != Some("raw"),
                        input.offset,
                        input.limit.unwrap_or(dbt::MAX_SQL_BYTES),
                    )
                    .map_err(fail)?;
                // dbt can write the file during the read.
                if !state.is_current() {
                    return Err(changed());
                }
                value["version"] = json!(TOOL_SCHEMA_VERSION);
                value["connection_id"] = json!(connection);
                Ok(success(value))
            })();
            result.unwrap_or_else(|error| error)
        })
    }

    /// Read the SQL of a model in the background, and answer the call when
    /// the read ends.
    fn tool_dbt_sql(&self, call: &ToolCall, cx: &mut Context<Self>) -> Option<ToolResult> {
        let read = match self.dbt_sql_reader(&call.arguments) {
            Ok(read) => read,
            Err(error) => return Some(error),
        };
        let task = cx.background_executor().spawn(async move { read() });
        let call = call.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                // The conversation or its turn can end during the read.
                let current = this.assistant.conversation(&call.thread_id).is_some()
                    && this
                        .thread_run(&call.thread_id)
                        .and_then(|run| run.active_turn.as_deref())
                        == Some(call.turn_id.as_str());
                if current {
                    this.finish_assistant_tool(call, result, cx);
                }
            });
        })
        .detach();
        None
    }

    /// Answer a dbt tool call from the index of the manifest of the
    /// connection.
    fn tool_dbt(&self, name: &str, arguments: Value) -> Result<ToolResult, ToolResult> {
        use crate::assistant::dbt;
        let (profile, state) = self.dbt_target(&arguments)?;
        let state = Some(state);
        let project = self
            .dbt_project(profile, state)
            .expect("a target has an index");
        let fail = |error: dbt::Failure| failure(error.code, error.message);
        let mut value = match name {
            "dbt-search-models" => {
                let input: DbtSearchInput = parse(arguments)?;
                version(input.version)?;
                let resource_type = match input.resource_type.as_deref() {
                    None => None,
                    Some(name) => Some(dbt::kind(name).ok_or_else(|| {
                        failure(
                            "invalid_arguments",
                            "resource_type must be model, seed, snapshot, or source.",
                        )
                    })?),
                };
                let filters = dbt::Search {
                    patterns: &input.patterns,
                    text: input.text.as_deref(),
                    tag: input.tag.as_deref(),
                    resource_type,
                };
                project.search(
                    &filters,
                    input.offset,
                    input.limit.unwrap_or(dbt::DEFAULT_PAGE),
                )
            }
            "dbt-describe-model" => {
                let input: DbtDescribeInput = parse(arguments)?;
                version(input.version)?;
                let position = project.resolve(&input.model).map_err(fail)?;
                project.describe(position, &input.columns, input.column_offset)
            }
            _ => {
                let input: DbtLineageInput = parse(arguments)?;
                version(input.version)?;
                let position = project.resolve(&input.model).map_err(fail)?;
                project.lineage(
                    position,
                    input.direction,
                    input.depth.unwrap_or(1).clamp(1, dbt::MAX_DEPTH),
                    input.descriptions,
                    input.offset,
                    input.limit.unwrap_or(dbt::DEFAULT_PAGE),
                )
            }
        };
        value["version"] = json!(TOOL_SCHEMA_VERSION);
        value["connection_id"] = json!(profile.id);
        if let Some(error) = state.and_then(|state| state.error.as_ref()) {
            value["manifest"]["error"] = json!(error.to_string());
        }
        Ok(success(value))
    }

    /// Answer the catalog tool calls whose cache or refresh is ready, or whose
    /// wait ended. Calls of turns that ended go away. Returns whether calls
    /// still wait.
    pub(super) fn resume_catalog_calls(&mut self, cx: &mut Context<Self>) -> bool {
        let threads: Vec<String> = self
            .assistant_state
            .runs
            .iter()
            .filter(|(_, run)| !run.catalog_calls.is_empty())
            .map(|(thread, _)| thread.clone())
            .collect();
        let mut waiting = false;
        for thread in threads {
            let run = self.thread_run_mut(&thread);
            let active = run.active_turn.clone();
            let calls = std::mem::take(&mut run.catalog_calls);
            for mut pending in calls {
                if active.as_deref() != Some(pending.call.turn_id.as_str()) {
                    continue;
                }
                let step = self.catalog_step(&pending.call, pending.refreshed.as_ref(), cx);
                let result = match step {
                    CatalogStep::Done(result) => result,
                    CatalogStep::Wait { refreshed } if Instant::now() < pending.deadline => {
                        if let Some(scope) = refreshed {
                            pending.refreshed = Some(StartedRefresh {
                                idle_reports: self.catalog.idle_reports(pending.connection),
                                scope,
                            });
                        }
                        waiting = true;
                        self.thread_run_mut(&thread).catalog_calls.push(pending);
                        continue;
                    }
                    CatalogStep::Wait { .. } => failure(
                        "not_cached",
                        "Qrow is still reading the schema catalog. Try again later, or query the system catalog with SQL for this connector with query-run.",
                    ),
                };
                self.finish_assistant_tool(pending.call, result, cx);
                cx.notify();
            }
        }
        waiting
    }

    fn tool_logs(&self, call: &ToolCall) -> Result<ToolResult, ToolResult> {
        let mut args: LogsInput = parse(call.arguments.clone())?;
        version(args.version)?;
        args.tab_id = self.tool_tab_id(call, args.tab_id);
        if self.tool_target(call).is_none() {
            return Err(failure("no_action_target", "Wait for a new user message."));
        }
        let tab = self
            .tabs
            .iter()
            .find(|tab| tab.saved.id == args.tab_id)
            .ok_or_else(|| failure("invalid_arguments", "The query tab was not found."))?;
        let text = match args.scope.as_str() {
            "latest_error" => tab.output.copy_error().unwrap_or_default(),
            "latest_execution" => tab
                .output
                .groups()
                .iter()
                .rev()
                .find(|group| group.execution_id.is_some())
                .map(|group| {
                    tab.output
                        .group_entries(group.id)
                        .map(|entry| entry.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default(),
            _ => {
                return Err(failure(
                    "invalid_arguments",
                    "Choose latest_execution or latest_error.",
                ));
            }
        };
        let (text, truncated) = bound_text(&text);
        Ok(success(
            json!({"version": 1, "tab_id": args.tab_id, "scope": args.scope, "text": text, "truncated": truncated}),
        ))
    }

    /// Focuses the conversation's query tab and highlights `range` (when it
    /// still matches `expected_sql`, or falls back to locating `expected_sql`
    /// in the editor) in its SQL editor.
    pub(in crate::ui) fn jump_to_assistant_sql(
        &mut self,
        thread_id: &str,
        saved_tab_id: Option<Uuid>,
        range: Option<Range<usize>>,
        expected_sql: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let index = match saved_tab_id {
            Some(id) => self.tabs.iter().position(|tab| tab.saved.id == id),
            None => self.thread_tab_index(thread_id),
        };
        let Some(index) = index else {
            window.push_notification(
                crate::ui::toast::notice(
                    crate::ui::toast::NotificationType::Warning,
                    "assistant-jump-tab-closed",
                    "The original query tab is no longer open.",
                    None,
                ),
                cx,
            );
            return;
        };
        if self.assistant_state.maximized {
            self.set_assistant_maximized(false, window, cx);
        }
        self.activate(index, window, cx);
        let database_type = self.tab_database_type(self.tabs[index].saved.profile);
        let editor = self.tabs[index].input.clone();
        editor.update(cx, |editor, cx| {
            let current = editor.value();
            let statements = crate::sql::statement_ranges_for(&current, database_type);
            fn normalize(sql: &str) -> &str {
                sql.trim().trim_end_matches(';').trim()
            }
            let resolved = match (&range, expected_sql.as_deref().map(normalize)) {
                (Some(range), Some(expected)) if !expected.is_empty() => statements
                    .iter()
                    .find(|stmt| {
                        (*stmt == range || (stmt.start == range.start && stmt.end >= range.end))
                            && current
                                .get((*stmt).clone())
                                .is_some_and(|text| normalize(text) == expected)
                    })
                    .or_else(|| {
                        statements.iter().find(|stmt| {
                            current
                                .get((*stmt).clone())
                                .is_some_and(|text| normalize(text) == expected)
                        })
                    })
                    .cloned(),
                (None, Some(expected)) if !expected.is_empty() => statements
                    .iter()
                    .find(|stmt| {
                        current
                            .get((*stmt).clone())
                            .is_some_and(|text| normalize(text) == expected)
                    })
                    .cloned(),
                (Some(range), None) => statements.into_iter().find(|stmt| stmt == range),
                _ => None,
            };
            if let Some(range) = resolved {
                editor.set_selected_range(range, cx);
            }
            editor.focus(window, cx);
        });
        cx.notify();
    }

    /// Reverts an assistant SQL edit card when the original query tab is still
    /// open and matches the post-edit SQL snapshot.
    pub(in crate::ui) fn revert_assistant_sql_edit(
        &mut self,
        thread_id: &str,
        entry_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((saved_tab_id, before_sql, after_sql)) = self
            .assistant_state
            .transcripts
            .get(thread_id)
            .and_then(|entries| entries.iter().find(|entry| entry.id == entry_id))
            .and_then(|entry| match entry.structured.as_ref() {
                Some(StoredToolDetail::SqlEdit {
                    tab_id,
                    before_sql,
                    after_sql,
                    reverted: false,
                    ..
                }) => Some((*tab_id, before_sql.clone(), after_sql.clone())),
                _ => None,
            })
        else {
            return;
        };
        let Some(index) = self.thread_tab_index(thread_id) else {
            window.push_notification(
                crate::ui::toast::notice(
                    crate::ui::toast::NotificationType::Warning,
                    "assistant-revert-tab-closed",
                    "The query tab for this conversation is closed.",
                    None,
                ),
                cx,
            );
            return;
        };
        if saved_tab_id != Some(self.tabs[index].saved.id) {
            window.push_notification(
                crate::ui::toast::notice(
                    crate::ui::toast::NotificationType::Warning,
                    "assistant-revert-tab-changed",
                    "The original query tab is no longer open.",
                    None,
                ),
                cx,
            );
            return;
        }
        if self.tabs[index].busy {
            window.push_notification(
                crate::ui::toast::notice(
                    crate::ui::toast::NotificationType::Warning,
                    "assistant-revert-tab-busy",
                    "Cannot revert while a query is running in this tab.",
                    None,
                ),
                cx,
            );
            return;
        }
        let current_sql = self.tabs[index].input.read(cx).value().to_string();
        if current_sql != after_sql {
            window.push_notification(
                crate::ui::toast::notice(
                    crate::ui::toast::NotificationType::Warning,
                    "assistant-revert-sql-changed",
                    "Editor SQL changed since this edit.",
                    None,
                ),
                cx,
            );
            return;
        }
        let tab_id = self.tabs[index].saved.id;
        let editor = self.tabs[index].input.clone();
        self.tabs[index].revision = self.tabs[index].revision.saturating_add(1);
        self.tabs[index].pending_assistant_edit = None;
        if let Some(run) = self.assistant_state.runs.get_mut(thread_id)
            && run
                .appended_query
                .as_ref()
                .is_some_and(|appended| appended.tab_id == tab_id)
        {
            run.appended_query = None;
        }
        editor.update(cx, |editor, cx| {
            let scroll = editor.scroll_offset();
            editor.replace_all(before_sql, window, cx);
            editor.set_scroll_offset(scroll, cx);
        });
        let text_revision = editor.read(cx).text_revision();
        self.suppress_auto_completion(tab_id, text_revision);
        if let Some(entry) = self
            .assistant_state
            .transcripts
            .get_mut(thread_id)
            .and_then(|entries| entries.iter_mut().find(|entry| entry.id == entry_id))
            && let Some(StoredToolDetail::SqlEdit { reverted, .. }) = entry.structured.as_mut()
        {
            *reverted = true;
            entry.bump_revision();
        }
        self.changed(cx);
        self.schedule_transcript_save(cx);
        window.push_notification(
            crate::ui::toast::notice(
                crate::ui::toast::NotificationType::Success,
                "assistant-edit-reverted",
                "Edit reverted",
                None,
            ),
            cx,
        );
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AppendedQuery, EditorDocument, RunInput, remap_selection, resolve_tab_id, run_request,
    };
    use crate::assistant::broker::TextEdit;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn an_edit_keeps_the_selection_on_the_same_text() {
        let edit = |start, end, replacement: &str| TextEdit {
            start,
            end,
            replacement: replacement.into(),
        };
        // Before, after, inside, and around the selection.
        assert_eq!(remap_selection(10..20, &[edit(0, 2, "abcd")]), Some(12..22));
        assert_eq!(remap_selection(10..20, &[edit(20, 20, "x")]), Some(10..20));
        assert_eq!(
            remap_selection(10..20, &[edit(10, 20, "abc")]),
            Some(10..13)
        );
        assert_eq!(
            remap_selection(10..20, &[edit(0, 1, ""), edit(12, 14, "xyz")]),
            Some(9..20)
        );
        assert_eq!(remap_selection(10..20, &[edit(5, 15, "")]), None);
        assert_eq!(remap_selection(10..20, &[edit(15, 25, "")]), None);
    }

    #[gpui_kit::test]
    fn approved_demo_sql_keeps_execution_synthetic(cx: &mut gpui_kit::TestAppContext) {
        use crate::ui::{Environment, Qrow};
        use gpui_kit::{AppContext, px, size};
        use std::time::Instant;

        cx.update(crate::ui::init);
        cx.open_window(size(px(1280.), px(820.)), |window, cx| {
            let view = cx.new(|cx| {
                let mut qrow = Qrow::new(Environment::demo(), Instant::now(), window, cx);
                let index = qrow.active;
                assert!(qrow.run_tab_sql(index, "SELECT 1".into(), false, cx));
                assert_eq!(qrow.tabs[index].status, "Complete");
                assert_eq!(qrow.tabs[index].status_detail.as_deref(), Some("Demo data"));
                assert!(qrow.tabs[index].worker.is_none());
                qrow
            });
            crate::ui::root(view, window, cx)
        });
    }

    #[test]
    fn a_catalog_call_returns_available_schemas_before_its_refresh_is_idle() {
        use super::{CatalogRead, CatalogRequest, SchemasInput, StartedRefresh, read_catalog};
        use crate::{
            assistant::catalog::Reader,
            catalog::{Catalog, Scope},
            model::Profile,
        };
        let profile = Profile::default();
        let mut catalog = Catalog::new(&profile);
        catalog.apply_schemas(vec!["sales".into()], &profile.catalog, 10);
        let reader = Reader {
            catalog: &catalog,
            member: profile.id,
            settings: &profile.catalog,
            now: 10,
        };
        let request = CatalogRequest::Schemas(SchemasInput {
            version: 1,
            connection_id: profile.id,
            offset: 0,
            limit: None,
        });
        let refresh = StartedRefresh {
            idle_reports: 5,
            scope: Scope::Connection,
        };
        let CatalogRead::Ready(value) =
            read_catalog(&request, &reader, Some(&refresh), 5, |_| true)
        else {
            panic!("available schemas waited for the rest of the refresh")
        };
        assert_eq!(value["schemas"][0]["name"], "sales");
    }

    #[test]
    fn a_catalog_call_keeps_waiting_before_its_refresh_start_is_observed() {
        use super::{CatalogRead, CatalogRequest, SchemasInput, StartedRefresh, read_catalog};
        use crate::{
            assistant::catalog::Reader,
            catalog::{Catalog, Scope},
            model::Profile,
        };
        let profile = Profile::default();
        let catalog = Catalog::new(&profile);
        let reader = Reader {
            catalog: &catalog,
            member: profile.id,
            settings: &profile.catalog,
            now: 10,
        };
        let request = CatalogRequest::Schemas(SchemasInput {
            version: 1,
            connection_id: profile.id,
            offset: 0,
            limit: None,
        });
        let refresh = StartedRefresh {
            idle_reports: 5,
            scope: Scope::Connection,
        };
        assert!(matches!(
            read_catalog(&request, &reader, Some(&refresh), 5, |_| false),
            CatalogRead::Wait
        ));
        assert!(matches!(
            read_catalog(&request, &reader, Some(&refresh), 6, |_| false),
            CatalogRead::Missing(_)
        ));
    }

    #[test]
    fn a_catalog_call_reports_its_original_refresh_scope_error_for_missing_columns() {
        use super::{CatalogRead, CatalogRequest, DescribeInput, StartedRefresh, read_catalog};
        use crate::{
            assistant::catalog::Reader,
            catalog::{Catalog, RelationEntry, RelationKind, Scope},
            model::Profile,
        };
        let profile = Profile::default();
        for scope in [Scope::Connection, Scope::Schema("sales".into())] {
            let mut catalog = Catalog::new(&profile);
            catalog.apply_schemas(vec!["sales".into()], &profile.catalog, 10);
            catalog.apply_relations(
                "sales",
                None,
                vec![RelationEntry {
                    name: "orders".into(),
                    kind: RelationKind::Table,
                    comment: None,
                }],
                10,
            );
            catalog.set_error(&scope, "synthetic metadata failure".into(), profile.id);
            let reader = Reader {
                catalog: &catalog,
                member: profile.id,
                settings: &profile.catalog,
                now: 10,
            };
            let request = CatalogRequest::Relation(DescribeInput {
                version: 1,
                connection_id: profile.id,
                schema: "sales".into(),
                relation: "orders".into(),
                columns: Vec::new(),
            });
            let refresh = StartedRefresh {
                idle_reports: 5,
                scope,
            };
            assert!(
                matches!(read_catalog(&request, &reader, Some(&refresh), 6, |_| false),
                CatalogRead::Failed(error) if error == "synthetic metadata failure")
            );
            let other = Reader {
                member: Uuid::new_v4(),
                ..reader
            };
            assert!(matches!(
                read_catalog(&request, &other, Some(&refresh), 6, |_| false),
                CatalogRead::Missing(_)
            ));
        }
    }

    #[test]
    fn unknown_tab_id_uses_conversation_tab_but_existing_other_tab_remains_distinct() {
        let conversation = Uuid::new_v4();
        let other = Uuid::new_v4();
        let unknown = Uuid::new_v4();
        assert_eq!(
            resolve_tab_id(unknown, Some(conversation), [conversation, other]),
            conversation
        );
        assert_eq!(
            resolve_tab_id(other, Some(conversation), [conversation, other]),
            other
        );
        assert_eq!(resolve_tab_id(unknown, None, [conversation]), unknown);
    }

    #[test]
    fn run_without_revision_requires_the_unchanged_append_selection() {
        let tab_id = Uuid::new_v4();
        let connection_id = Uuid::new_v4();
        let sql = "SELECT 0;\n\nSELECT 1";
        let document = EditorDocument {
            database_type: crate::model::DatabaseType::Kyuubi,
            tab_id,
            connection_id: Some(connection_id),
            revision: 8,
            sql,
            selected_range: Some(11..19),
            busy: false,
            sql_style: crate::sql::SqlStyle::default(),
        };
        let appended = AppendedQuery {
            turn_id: "turn".into(),
            tab_id,
            connection_id: Some(connection_id),
            revision: 8,
            selected_range: 11..19,
        };
        let input = || {
            serde_json::from_value::<RunInput>(json!({
                "version": 1,
                "tab_id": tab_id,
                "connection_id": connection_id,
            }))
            .unwrap()
        };
        let request = run_request(input(), Some(&appended), "turn", &document).unwrap();
        assert_eq!(request.editor_revision, 8);
        assert!(request.statement_range.is_none());
        assert!(run_request(input(), None, "turn", &document).is_err());
        assert!(run_request(input(), Some(&appended), "next-turn", &document).is_err());
        assert!(
            run_request(
                input(),
                Some(&appended),
                "turn",
                &EditorDocument {
                    database_type: crate::model::DatabaseType::Kyuubi,
                    revision: 9,
                    ..document.clone()
                }
            )
            .is_err()
        );
        assert!(
            run_request(
                input(),
                Some(&appended),
                "turn",
                &EditorDocument {
                    database_type: crate::model::DatabaseType::Kyuubi,
                    selected_range: Some(0..9),
                    ..document.clone()
                }
            )
            .is_err()
        );
        assert!(
            run_request(
                input(),
                Some(&appended),
                "turn",
                &EditorDocument {
                    database_type: crate::model::DatabaseType::Kyuubi,
                    tab_id: Uuid::new_v4(),
                    ..document.clone()
                }
            )
            .is_err()
        );

        let range_input = serde_json::from_value(json!({
            "version": 1,
            "tab_id": tab_id,
            "connection_id": connection_id,
            "statement_range": {"start": 0, "end": 8},
        }))
        .unwrap();
        assert!(run_request(range_input, Some(&appended), "turn", &document).is_err());
    }
}
