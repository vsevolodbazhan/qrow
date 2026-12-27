//! Read-only views of a cached schema catalog for the assistant tools and the
//! workspace context. Each view is bounded, and it tells when Qrow read the
//! data and whether the data is older than the refresh period.

use super::broker::MAX_TOOL_OUTPUT_BYTES;
use crate::catalog::{Catalog, Relation, RelationKind, Scope};
use crate::model::{CatalogSettings, glob_match};
use serde::Serialize;
use serde_json::{Value, json};

/// The schemas or relations that one tool call lists by default.
pub const DEFAULT_PAGE: usize = 200;
/// The most schemas or relations that one tool call lists.
pub const MAX_PAGE: usize = 1_000;
/// The largest part of the workspace context that lists the columns of the
/// relations that the tab SQL names.
pub const MAX_REFERENCED_BYTES: usize = 16 * 1024;
/// The space that the envelope of a tool result can use.
const ENVELOPE_BYTES: usize = 1024;
/// The longest comment or error that a view gives, in bytes.
pub const MAX_TEXT_BYTES: usize = 2 * 1024;
/// The longest column type that a view gives, in bytes. A nested type can be long.
pub const MAX_TYPE_BYTES: usize = 8 * 1024;
/// The most matched columns listed for one relation in a catalog search hit.
pub const MAX_SEARCH_MATCHED_COLUMNS: usize = 32;
/// The largest combined name + type byte budget for matched columns on one
/// search hit, so a single wide relation cannot block pagination.
pub const MAX_SEARCH_MATCHED_COLUMNS_BYTES: usize = 16 * 1024;

/// Filters for searching a cached schema catalog across schemas.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SearchOptions<'a> {
    pub schema_pattern: Option<&'a str>,
    pub relation_pattern: Option<&'a str>,
    pub column_pattern: Option<&'a str>,
    pub kind: Option<RelationKind>,
}

/// `text` cut to at most `limit` bytes, with `…` at the end when it is cut.
fn cut(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit - '…'.len_utf8();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

fn short(text: Option<&str>) -> Option<String> {
    text.map(|text| cut(text, MAX_TEXT_BYTES))
}

/// Why a view has no data. The tool decides to read it or to tell the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Missing {
    /// Qrow never read the schema list. Only a connection refresh reads it.
    Schemas,
    /// The schema list does not have the schema.
    SchemaNotFound,
    /// The settings of the connection hide the schema.
    SchemaHidden,
    /// Qrow did not read the relations of the schema.
    Relations(Scope),
    /// The relation list of the schema does not have the relation.
    RelationNotFound,
    /// Qrow did not read the columns of the relation.
    Columns(Scope),
}

impl Missing {
    /// The refresh that reads the missing data, if a refresh can.
    pub fn scope(&self) -> Option<Scope> {
        match self {
            Missing::Schemas => Some(Scope::Connection),
            Missing::Relations(scope) | Missing::Columns(scope) => Some(scope.clone()),
            _ => None,
        }
    }

    /// The error code and message for the model.
    pub fn error(&self) -> (&'static str, &'static str) {
        match self {
            Missing::Schemas => (
                "not_cached",
                "Qrow has not read the schemas of this connection, and no tab of the connection is connected. Ask the user to refresh the connection in the Connections sidebar, or query the schema catalog with SQL for this connector with query-run.",
            ),
            Missing::SchemaNotFound => (
                "not_found",
                "The cached schema list does not have this schema. Check the name with catalog-list-schemas. The schema can be new; then ask the user to refresh the connection.",
            ),
            Missing::SchemaHidden => (
                "schema_hidden",
                "The Visible Schemas or Hidden Schemas settings of this connection hide this schema. Ask the user to change them, or query the relation catalog with SQL for this connector with query-run.",
            ),
            Missing::Relations(_) => (
                "not_cached",
                "Qrow has not read the relations of this schema, and no tab of the connection is connected. Ask the user to refresh the schema in the Connections sidebar, or query the relation catalog with SQL for this connector with query-run.",
            ),
            Missing::RelationNotFound => (
                "not_found",
                "The cached relation list of this schema does not have this relation. Check the name with catalog-list-relations. The relation can be new; then ask the user to refresh the schema.",
            ),
            Missing::Columns(_) => (
                "not_cached",
                "Qrow has not read the columns of this relation, and no tab of the connection is connected. Ask the user to refresh it in the Connections sidebar, or query the column catalog with SQL for this connector with query-run.",
            ),
        }
    }
}

/// Whether data that Qrow read at `fetched_at` is older than the refresh
/// period of `settings`. Data that Qrow never read is stale.
pub fn stale(fetched_at: Option<u64>, settings: &CatalogSettings, now: u64) -> bool {
    fetched_at.is_none_or(|at| now.saturating_sub(at) > u64::from(settings.refresh_minutes) * 60)
}

fn kind(kind: RelationKind) -> &'static str {
    match kind {
        RelationKind::Table => "table",
        RelationKind::View => "view",
    }
}

struct BoundedCounter {
    count: usize,
    limit: usize,
}

impl std::io::Write for BoundedCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.count = self.count.saturating_add(buf.len());
        if self.count > self.limit {
            return Err(std::io::Error::other("limit exceeded"));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn fits(value: &Value) -> bool {
    let mut counter = BoundedCounter {
        count: 0,
        limit: MAX_TOOL_OUTPUT_BYTES.saturating_sub(ENVELOPE_BYTES),
    };
    serde_json::to_writer(&mut counter, value).is_ok()
}

/// Build a page of `items` with `page`, halving the page until it fits in a
/// tool result.
fn bounded_page<T>(
    items: &[T],
    offset: usize,
    limit: usize,
    page: impl Fn(&[T], Option<usize>) -> Value,
) -> Value {
    let start = offset.min(items.len());
    let mut count = limit.clamp(1, MAX_PAGE).min(items.len() - start);
    loop {
        let end = start + count;
        let next = (end < items.len()).then_some(end);
        let value = page(&items[start..end], next);
        if fits(&value) || count <= 1 {
            return value;
        }
        count /= 2;
    }
}

/// Find a schema by its name, or by its name in another letter case.
fn schema_name<'a>(catalog: &'a Catalog, name: &str) -> Option<&'a String> {
    catalog
        .schemas
        .get_key_value(name)
        .map(|(key, _)| key)
        .or_else(|| {
            catalog
                .schemas
                .keys()
                .find(|key| key.eq_ignore_ascii_case(name))
        })
}

/// The catalog of one connection, as its catalog tools read it.
pub struct Reader<'a> {
    pub catalog: &'a Catalog,
    /// The connection. It gets only the errors of the refreshes that it ran.
    pub member: uuid::Uuid,
    pub settings: &'a CatalogSettings,
    pub now: u64,
}

impl Reader<'_> {
    /// The schema list, from `offset`.
    pub fn schemas(&self, offset: usize, limit: usize) -> Result<Value, Missing> {
        let Self {
            catalog,
            member,
            settings,
            now,
        } = *self;
        if catalog.fetched_at.is_none() && catalog.schemas.is_empty() {
            return Err(Missing::Schemas);
        }
        let entries: Vec<(&String, _)> = catalog.schemas.iter().collect();
        Ok(bounded_page(&entries, offset, limit, |page, next| {
            json!({
                "fetched_at": catalog.fetched_at,
                "stale": stale(catalog.fetched_at, settings, now),
                "error": short(catalog.error_for(member)),
                "schema_count": entries.len(),
                "offset": offset,
                "next_offset": next,
                "schemas": page.iter().map(|(name, schema)| json!({
                    "name": name,
                    "relation_count": schema.relations.as_ref().map(|relations| relations.len()),
                    "fetched_at": schema.fetched_at,
                    "error": short(schema.error_for(member)),
                })).collect::<Vec<_>>(),
            })
        }))
    }

    /// The relations of `schema` whose names match `pattern`, from `offset`.
    pub fn relations(
        &self,
        schema: &str,
        pattern: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> Result<Value, Missing> {
        let Self {
            catalog,
            member,
            settings,
            now,
        } = *self;
        let name = find_schema(catalog, settings, schema)?;
        let node = catalog.schema(name).unwrap();
        let Some(relations) = &node.relations else {
            return Err(Missing::Relations(Scope::Schema(name.clone())));
        };
        let pattern = pattern.map(str::trim).filter(|pattern| !pattern.is_empty());
        let entries: Vec<(&String, &Relation)> = relations
            .iter()
            .filter(|(relation, _)| pattern.is_none_or(|pattern| glob_match(pattern, relation)))
            .map(|(relation, node)| (relation, node.as_ref()))
            .collect();
        Ok(bounded_page(&entries, offset, limit, |page, next| {
            json!({
                "schema": name,
                "pattern": pattern,
                "fetched_at": node.fetched_at,
                "stale": stale(node.fetched_at, settings, now),
                "error": short(node.error_for(member)),
                "relation_count": entries.len(),
                "offset": offset,
                "next_offset": next,
                "relations": page.iter().map(|(relation, node)| json!({
                    "name": relation,
                    "kind": kind(node.kind),
                    "comment": short(node.comment.as_deref()),
                    "columns_loaded": node.columns.is_some(),
                })).collect::<Vec<_>>(),
            })
        }))
    }

    /// The details of one relation, with the columns that match one of
    /// `patterns`, or all columns without a pattern.
    pub fn relation(
        &self,
        schema: &str,
        relation: &str,
        patterns: &[String],
    ) -> Result<Value, Missing> {
        let Self {
            catalog,
            member,
            settings,
            now,
        } = *self;
        let schema = find_schema(catalog, settings, schema)?;
        let Some(relations) = &catalog.schema(schema).unwrap().relations else {
            return Err(Missing::Relations(Scope::Schema(schema.clone())));
        };
        let (name, node) = relations
            .get_key_value(relation)
            .or_else(|| {
                relations
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(relation))
            })
            .ok_or(Missing::RelationNotFound)?;
        let Some(columns) = &node.columns else {
            return Err(Missing::Columns(Scope::Relation(
                schema.clone(),
                name.clone(),
            )));
        };
        let shown: Vec<_> = columns
            .iter()
            .filter(|column| {
                patterns.is_empty()
                    || patterns
                        .iter()
                        .any(|pattern| glob_match(pattern, &column.name))
            })
            .collect();
        let mut count = shown.len();
        loop {
            let value = json!({
                "schema": schema,
                "relation": name,
                "kind": kind(node.kind),
                "comment": short(node.comment.as_deref()),
                "fetched_at": node.fetched_at,
                "stale": stale(node.fetched_at, settings, now),
                "error": short(node.error_for(member)),
                "column_count": columns.len(),
                "columns_truncated": count < shown.len(),
                "columns": shown[..count].iter().map(|column| json!({
                    "name": column.name,
                    "data_type": cut(&column.data_type, MAX_TYPE_BYTES),
                    "comment": short(column.comment.as_deref()),
                })).collect::<Vec<_>>(),
            });
            if fits(&value) || count == 0 {
                return Ok(value);
            }
            count /= 2;
        }
    }

    /// Searches visible schemas in the cached catalog by relation and/or column
    /// glob patterns, returning a bounded page starting at `offset`.
    pub fn search(
        &self,
        options: &SearchOptions<'_>,
        offset: usize,
        limit: usize,
    ) -> Result<Value, Missing> {
        let Self {
            catalog,
            member,
            settings,
            now,
        } = *self;
        if catalog.fetched_at.is_none() && catalog.schemas.is_empty() {
            return Err(Missing::Schemas);
        }
        let schema_pattern = options
            .schema_pattern
            .map(str::trim)
            .filter(|pattern| !pattern.is_empty());
        let relation_pattern = options
            .relation_pattern
            .map(str::trim)
            .filter(|pattern| !pattern.is_empty());
        let column_pattern = options
            .column_pattern
            .map(str::trim)
            .filter(|pattern| !pattern.is_empty());

        struct Match<'a> {
            schema: &'a str,
            relation: &'a str,
            node: &'a Relation,
            fetched_at: Option<u64>,
            stale: bool,
            matched_columns: Vec<(&'a str, &'a str)>,
            matched_columns_truncated: bool,
        }

        let mut hits: Vec<Match<'_>> = Vec::new();
        let mut unloaded_relation_schemas: usize = 0;
        let mut unloaded_column_relations: usize = 0;
        let mut any_stale = stale(catalog.fetched_at, settings, now);

        for (schema_name, schema_node) in &catalog.schemas {
            if !settings.shows(schema_name) {
                continue;
            }
            if schema_pattern.is_some_and(|pattern| !glob_match(pattern, schema_name)) {
                continue;
            }
            let Some(relations) = &schema_node.relations else {
                unloaded_relation_schemas += 1;
                continue;
            };
            let schema_stale = stale(schema_node.fetched_at, settings, now);
            any_stale |= schema_stale;
            for (relation_name, relation_node) in relations {
                let node = relation_node.as_ref();
                if options.kind.is_some_and(|want| node.kind != want) {
                    continue;
                }
                if let Some(pattern) = relation_pattern {
                    let matches_name = glob_match(pattern, relation_name);
                    let matches_qualified = !matches_name
                        && pattern.contains('.')
                        && glob_match(pattern, &format!("{schema_name}.{relation_name}"));
                    if !matches_name && !matches_qualified {
                        continue;
                    }
                }
                let (matched_columns, matched_columns_truncated) =
                    if let Some(col_pattern) = column_pattern {
                        let Some(columns) = &node.columns else {
                            unloaded_column_relations += 1;
                            continue;
                        };
                        any_stale |= stale(node.fetched_at, settings, now);
                        let mut matched = Vec::new();
                        let mut truncated = false;
                        for column in columns.iter() {
                            if glob_match(col_pattern, &column.name) {
                                if matched.len() < MAX_SEARCH_MATCHED_COLUMNS {
                                    matched.push((column.name.as_str(), column.data_type.as_str()));
                                } else {
                                    truncated = true;
                                    break;
                                }
                            }
                        }
                        if matched.is_empty() {
                            continue;
                        }
                        (matched, truncated)
                    } else {
                        (Vec::new(), false)
                    };
                let match_fetched_at = if column_pattern.is_some() {
                    node.fetched_at
                } else {
                    schema_node.fetched_at
                };
                let match_stale = schema_stale
                    || (column_pattern.is_some() && stale(node.fetched_at, settings, now));
                hits.push(Match {
                    schema: schema_name.as_str(),
                    relation: relation_name.as_str(),
                    node,
                    fetched_at: match_fetched_at,
                    stale: match_stale,
                    matched_columns,
                    matched_columns_truncated,
                });
            }
        }

        let build_hit = |hit: &Match<'_>, include_columns: bool| {
            let mut entry = json!({
                "schema": hit.schema,
                "relation": hit.relation,
                "kind": kind(hit.node.kind),
                "comment": short(hit.node.comment.as_deref()),
                "columns_loaded": hit.node.columns.is_some(),
                "fetched_at": hit.fetched_at,
                "stale": hit.stale,
            });
            if column_pattern.is_some() {
                if !include_columns {
                    entry["matched_columns"] = json!([]);
                    entry["matched_columns_truncated"] = json!(true);
                } else {
                    let mut columns_json = Vec::new();
                    let mut encoded_bytes = 2usize;
                    let mut truncated = hit.matched_columns_truncated;
                    for &(name, raw_type) in &hit.matched_columns {
                        let sep = usize::from(!columns_json.is_empty());
                        let remaining = MAX_SEARCH_MATCHED_COLUMNS_BYTES
                            .saturating_sub(encoded_bytes.saturating_add(sep));
                        let mut col_val = json!({
                            "name": name,
                            "data_type": cut(raw_type, MAX_TYPE_BYTES),
                        });
                        let mut col_bytes =
                            serde_json::to_vec(&col_val).map_or(usize::MAX, |bytes| bytes.len());
                        // Shorten an oversized encoded type preview so the matching column name stays visible.
                        if col_bytes > remaining && raw_type.len() > 256 {
                            col_val = json!({
                                "name": name,
                                "data_type": cut(raw_type, 256),
                            });
                            col_bytes = serde_json::to_vec(&col_val)
                                .map_or(usize::MAX, |bytes| bytes.len());
                        }
                        if col_bytes <= remaining {
                            encoded_bytes += sep + col_bytes;
                            columns_json.push(col_val);
                        } else {
                            truncated = true;
                            break;
                        }
                    }
                    entry["matched_columns"] = json!(columns_json);
                    if truncated {
                        entry["matched_columns_truncated"] = json!(true);
                    }
                }
            }
            entry
        };

        let make_page = |page: &[Match<'_>], next: Option<usize>, include_columns: bool| {
            json!({
                "fetched_at": catalog.fetched_at,
                "stale": any_stale,
                "error": short(catalog.error_for(member)),
                "schema_pattern": schema_pattern,
                "relation_pattern": relation_pattern,
                "column_pattern": column_pattern,
                "kind": options.kind.map(kind),
                "match_count": hits.len(),
                "unloaded_relation_schemas": unloaded_relation_schemas,
                "unloaded_column_relations": unloaded_column_relations,
                "offset": offset,
                "next_offset": next,
                "matches": page
                    .iter()
                    .map(|hit| build_hit(hit, include_columns))
                    .collect::<Vec<_>>(),
            })
        };

        let mut value = bounded_page(&hits, offset, limit, |page, next| {
            make_page(page, next, true)
        });
        if !fits(&value) && offset < hits.len() {
            let next = (offset + 1 < hits.len()).then_some(offset + 1);
            value = make_page(&hits[offset..offset + 1], next, false);
        }
        Ok(value)
    }
}

fn find_schema<'a>(
    catalog: &'a Catalog,
    settings: &CatalogSettings,
    schema: &str,
) -> Result<&'a String, Missing> {
    if catalog.fetched_at.is_none() && catalog.schemas.is_empty() {
        return Err(Missing::Schemas);
    }
    match schema_name(catalog, schema) {
        Some(name) => Ok(name),
        None if !settings.shows(schema) => Err(Missing::SchemaHidden),
        None => Err(Missing::SchemaNotFound),
    }
}

/// The catalog of the connection of a conversation, in the workspace context.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CatalogContext {
    pub connection_id: uuid::Uuid,
    /// Whether the connection browses schemas. Without it, the catalog tools
    /// have no data.
    pub browsing: bool,
    /// The name of the shared catalog that the connection uses.
    pub shared_catalog: Option<String>,
    /// Whether Qrow has the cached catalog in memory.
    pub loaded: bool,
    pub fetched_at: Option<u64>,
    pub stale: bool,
    pub schema_count: usize,
    pub relation_count: usize,
    /// The cached columns of the relations that the tab SQL names.
    pub referenced_relations: Vec<ReferencedRelation>,
    pub referenced_relations_truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReferencedRelation {
    pub schema: String,
    pub relation: String,
    pub kind: &'static str,
    pub columns: Vec<ReferencedColumn>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReferencedColumn {
    pub name: String,
    pub data_type: String,
}

impl CatalogContext {
    /// The context of a connection. `catalog` is `None` while Qrow has not
    /// loaded the cache. `sql` is the SQL of the tab, and `default_schema`
    /// the initial database of the connection.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        connection_id: uuid::Uuid,
        browsing: bool,
        shared_catalog: Option<String>,
        catalog: Option<&Catalog>,
        settings: &CatalogSettings,
        sql: &str,
        default_schema: &str,
        now: u64,
        database_type: crate::model::DatabaseType,
    ) -> Self {
        let catalog = catalog.filter(|_| browsing);
        let (referenced_relations, referenced_relations_truncated) = catalog
            .map(|catalog| referenced_relations_for(catalog, sql, default_schema, database_type))
            .unwrap_or_default();
        Self {
            connection_id,
            browsing,
            shared_catalog,
            loaded: catalog.is_some(),
            fetched_at: catalog.and_then(|catalog| catalog.fetched_at),
            stale: stale(
                catalog.and_then(|catalog| catalog.fetched_at),
                settings,
                now,
            ),
            schema_count: catalog.map_or(0, |catalog| catalog.schemas.len()),
            relation_count: catalog.map_or(0, Catalog::relation_count),
            referenced_relations,
            referenced_relations_truncated,
        }
    }
}

/// The names in `sql` that can be relations: `a.b`, `a.b.c` (the last two
/// parts), and single names. Comments and string literals are skipped.
/// Backticks and double quotes can quote a name.
pub(super) fn names(sql: &str, database_type: crate::model::DatabaseType) -> Vec<Vec<String>> {
    let mut names = Vec::new();
    let mut current = Vec::new();
    let mut dot = false;
    let finish = |current: &mut Vec<String>, names: &mut Vec<Vec<String>>| {
        if !current.is_empty() {
            names.push(std::mem::take(current));
        }
    };
    for (range, kind) in crate::sql::tokens_for(sql, database_type) {
        let text = &sql[range];
        if text.trim().is_empty() {
            continue;
        }
        let part = crate::sql::name_part(text, kind, database_type);
        match part {
            Some(part) => {
                if !current.is_empty() && !dot {
                    finish(&mut current, &mut names);
                }
                current.push(part);
                dot = false;
            }
            None if text == "." && !current.is_empty() && !dot => dot = true,
            None => {
                finish(&mut current, &mut names);
                dot = false;
            }
        }
    }
    finish(&mut current, &mut names);
    names
}

/// The cached relations that `sql` names, with their columns, in at most
/// `MAX_REFERENCED_BYTES`. Returns whether some did not fit. The match is
/// best-effort: a name that is also a column or an alias can match a table.
pub fn referenced_relations(
    catalog: &Catalog,
    sql: &str,
    default_schema: &str,
) -> (Vec<ReferencedRelation>, bool) {
    referenced_relations_for(
        catalog,
        sql,
        default_schema,
        crate::model::DatabaseType::Kyuubi,
    )
}

fn referenced_relations_for(
    catalog: &Catalog,
    sql: &str,
    default_schema: &str,
    database_type: crate::model::DatabaseType,
) -> (Vec<ReferencedRelation>, bool) {
    let mut found: Vec<ReferencedRelation> = Vec::new();
    let mut bytes = 0;
    let mut truncated = false;
    for name in names(sql, database_type) {
        let (schema, relation) = match name.as_slice() {
            [.., schema, relation] => (schema.as_str(), relation.as_str()),
            [relation] => (default_schema, relation.as_str()),
            [] => continue,
        };
        let Some(schema) = schema_name(catalog, schema) else {
            continue;
        };
        let Some(relations) = &catalog.schema(schema).unwrap().relations else {
            continue;
        };
        let Some((relation, node)) = relations.get_key_value(relation).or_else(|| {
            relations
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(relation))
        }) else {
            continue;
        };
        let Some(columns) = &node.columns else {
            continue;
        };
        if found
            .iter()
            .any(|known| known.schema == *schema && known.relation == *relation)
        {
            continue;
        }
        let entry = ReferencedRelation {
            schema: schema.clone(),
            relation: relation.clone(),
            kind: kind(node.kind),
            columns: columns
                .iter()
                .map(|column| ReferencedColumn {
                    name: column.name.clone(),
                    data_type: cut(&column.data_type, MAX_TYPE_BYTES),
                })
                .collect(),
        };
        let size = serde_json::to_vec(&entry).map_or(usize::MAX, |encoded| encoded.len());
        if bytes + size > MAX_REFERENCED_BYTES {
            truncated = true;
            continue;
        }
        bytes += size;
        found.push(entry);
    }
    (found, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{CatalogColumn, RelationEntry};
    use std::collections::BTreeMap;

    const NOW: u64 = 100_000;
    const MEMBER: uuid::Uuid = uuid::Uuid::nil();

    fn reader<'a>(
        catalog: &'a Catalog,
        member: uuid::Uuid,
        settings: &'a CatalogSettings,
    ) -> Reader<'a> {
        Reader {
            catalog,
            member,
            settings,
            now: NOW,
        }
    }

    fn settings() -> CatalogSettings {
        CatalogSettings {
            refresh_minutes: 60,
            ..CatalogSettings::default()
        }
    }

    fn catalog() -> Catalog {
        let mut catalog = Catalog::empty(uuid::Uuid::nil(), None);
        let at = NOW - 60;
        catalog.apply_schemas(
            vec!["sales".into(), "hr".into(), "empty".into()],
            &CatalogSettings::default(),
            at,
        );
        let table = |name: &str, kind| RelationEntry {
            name: name.into(),
            kind,
            comment: Some(format!("About {name}")),
        };
        catalog.apply_relations(
            "sales",
            None,
            vec![
                table("orders", RelationKind::Table),
                table("order_items", RelationKind::Table),
                table("daily", RelationKind::View),
            ],
            at,
        );
        catalog.apply_relations("empty", None, vec![], at);
        let column = |name: &str, data_type: &str| CatalogColumn {
            name: name.into(),
            data_type: data_type.into(),
            comment: None,
        };
        catalog.apply_columns(
            "sales",
            Some("orders"),
            BTreeMap::from([(
                "orders".into(),
                vec![column("id", "BIGINT"), column("total", "DECIMAL(10,2)")],
            )]),
            at,
        );
        catalog
    }

    #[test]
    fn data_is_stale_after_the_refresh_period_or_when_never_read() {
        assert!(!stale(Some(NOW - 3600), &settings(), NOW));
        assert!(stale(Some(NOW - 3601), &settings(), NOW));
        assert!(stale(None, &settings(), NOW));
    }

    #[test]
    fn schemas_page_through_the_list_with_counts() {
        let catalog = catalog();
        let all = reader(&catalog, MEMBER, &settings())
            .schemas(0, DEFAULT_PAGE)
            .unwrap();
        assert_eq!(all["schema_count"], 3);
        assert_eq!(all["next_offset"], Value::Null);
        assert_eq!(all["stale"], false);
        let names: Vec<_> = all["schemas"]
            .as_array()
            .unwrap()
            .iter()
            .map(|schema| schema["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["empty", "hr", "sales"]);
        assert_eq!(all["schemas"][1]["relation_count"], Value::Null);
        assert_eq!(all["schemas"][2]["relation_count"], 3);

        let page = reader(&catalog, MEMBER, &settings()).schemas(1, 1).unwrap();
        assert_eq!(page["schemas"][0]["name"], "hr");
        assert_eq!(page["next_offset"], 2);

        let never = Catalog::empty(uuid::Uuid::nil(), None);
        assert_eq!(
            reader(&never, MEMBER, &settings()).schemas(0, 10),
            Err(Missing::Schemas)
        );
    }

    #[test]
    fn a_member_gets_only_the_errors_of_its_own_refreshes() {
        let mut catalog = catalog();
        let other = uuid::Uuid::from_u128(1);
        catalog.set_error(&Scope::Connection, "unreachable".into(), other);
        catalog.set_error(&Scope::Schema("sales".into()), "denied".into(), other);
        catalog.set_error(
            &Scope::Relation("sales".into(), "orders".into()),
            "broken".into(),
            other,
        );
        for (member, connection, schema, table) in [
            (MEMBER, Value::Null, Value::Null, Value::Null),
            (
                other,
                json!("unreachable"),
                json!("denied"),
                json!("broken"),
            ),
        ] {
            let list = reader(&catalog, member, &settings())
                .schemas(0, 10)
                .unwrap();
            assert_eq!(list["error"], connection);
            assert_eq!(list["schemas"][2]["error"], schema);
            let sales = reader(&catalog, member, &settings()).relations("sales", None, 0, 10);
            assert_eq!(sales.unwrap()["error"], schema);
            let orders = reader(&catalog, member, &settings()).relation("sales", "orders", &[]);
            assert_eq!(orders.unwrap()["error"], table);
        }
    }

    #[test]
    fn relations_match_a_pattern_and_tell_what_is_missing() {
        let catalog = catalog();
        let matched = reader(&catalog, MEMBER, &settings())
            .relations("Sales", Some("ORDER*"), 0, 10)
            .unwrap();
        assert_eq!(matched["schema"], "sales");
        assert_eq!(matched["relation_count"], 2);
        assert_eq!(matched["relations"][0]["name"], "order_items");
        assert_eq!(matched["relations"][0]["columns_loaded"], false);
        assert_eq!(matched["relations"][1]["columns_loaded"], true);
        assert_eq!(matched["relations"][1]["kind"], "table");

        assert_eq!(
            reader(&catalog, MEMBER, &settings()).relations("hr", None, 0, 10),
            Err(Missing::Relations(Scope::Schema("hr".into())))
        );
        assert_eq!(
            reader(&catalog, MEMBER, &settings()).relations("finance", None, 0, 10),
            Err(Missing::SchemaNotFound)
        );
        let hiding = CatalogSettings {
            exclude: vec!["fin*".into()],
            ..settings()
        };
        assert_eq!(
            reader(&catalog, MEMBER, &hiding).relations("finance", None, 0, 10),
            Err(Missing::SchemaHidden)
        );
    }

    #[test]
    fn a_relation_has_its_columns_or_the_refresh_that_reads_them() {
        let catalog = catalog();
        let orders = reader(&catalog, MEMBER, &settings())
            .relation("sales", "ORDERS", &[])
            .unwrap();
        assert_eq!(orders["relation"], "orders");
        assert_eq!(orders["columns"][1]["data_type"], "DECIMAL(10,2)");
        assert_eq!(orders["columns_truncated"], false);
        assert_eq!(orders["comment"], "About orders");
        assert_eq!(
            reader(&catalog, MEMBER, &settings()).relation("sales", "daily", &[]),
            Err(Missing::Columns(Scope::Relation(
                "sales".into(),
                "daily".into()
            )))
        );
        assert_eq!(
            reader(&catalog, MEMBER, &settings()).relation("sales", "nothing", &[]),
            Err(Missing::RelationNotFound)
        );
        assert_eq!(Missing::Schemas.scope(), Some(Scope::Connection));
        assert!(Missing::RelationNotFound.scope().is_none());
    }

    #[test]
    fn large_views_stay_inside_the_tool_output_limit() {
        let mut catalog = catalog();
        let entries: Vec<RelationEntry> = (0..MAX_PAGE)
            .map(|index| RelationEntry {
                name: format!("relation_{index:04}"),
                kind: RelationKind::Table,
                comment: Some("x".repeat(200)),
            })
            .collect();
        catalog.apply_relations("hr", None, entries, NOW);
        let page = reader(&catalog, MEMBER, &settings())
            .relations("hr", None, 0, MAX_PAGE)
            .unwrap();
        assert!(fits(&page));
        let listed = page["relations"].as_array().unwrap().len();
        assert!(listed < MAX_PAGE);
        assert_eq!(page["next_offset"], listed);

        let wide: Vec<CatalogColumn> = (0..2_000)
            .map(|index| CatalogColumn {
                name: format!("column_{index}"),
                data_type: "STRING".into(),
                comment: Some("y".repeat(100)),
            })
            .collect();
        catalog.apply_columns(
            "hr",
            Some("relation_0000"),
            BTreeMap::from([("relation_0000".into(), wide)]),
            NOW,
        );
        let described = reader(&catalog, MEMBER, &settings())
            .relation("hr", "relation_0000", &[])
            .unwrap();
        assert!(fits(&described));
        assert_eq!(described["columns_truncated"], true);
        assert_eq!(described["column_count"], 2_000);
    }

    #[test]
    fn a_huge_comment_is_cut_so_the_rest_stays_readable() {
        let mut catalog = catalog();
        let huge = "é".repeat(MAX_TOOL_OUTPUT_BYTES);
        catalog.apply_relations(
            "hr",
            None,
            vec![
                RelationEntry {
                    name: "a".into(),
                    kind: RelationKind::Table,
                    comment: Some(huge.clone()),
                },
                RelationEntry {
                    name: "b".into(),
                    kind: RelationKind::Table,
                    comment: None,
                },
            ],
            NOW,
        );
        let page = reader(&catalog, MEMBER, &settings())
            .relations("hr", None, 0, 10)
            .unwrap();
        assert!(fits(&page));
        assert_eq!(page["relations"].as_array().unwrap().len(), 2);
        let comment = page["relations"][0]["comment"].as_str().unwrap();
        assert!(comment.len() <= MAX_TEXT_BYTES && comment.ends_with('…'));
        catalog.apply_columns(
            "hr",
            Some("a"),
            BTreeMap::from([(
                "a".into(),
                vec![CatalogColumn {
                    name: "nested".into(),
                    data_type: format!("struct<{}>", "x".repeat(MAX_TOOL_OUTPUT_BYTES)),
                    comment: Some(huge),
                }],
            )]),
            NOW,
        );
        let described = reader(&catalog, MEMBER, &settings())
            .relation("hr", "a", &[])
            .unwrap();
        assert!(fits(&described));
        assert_eq!(described["columns_truncated"], false);
        assert_eq!(cut("short", 10), "short");
    }

    #[test]
    fn patterns_reach_the_columns_that_a_wide_relation_cuts() {
        let mut catalog = catalog();
        let sales = std::sync::Arc::make_mut(catalog.schemas.get_mut("sales").unwrap());
        let relations = sales.relations.as_mut().unwrap();
        let orders = std::sync::Arc::make_mut(relations.get_mut("orders").unwrap());
        orders.columns = Some(
            (0..5_000)
                .map(|n| CatalogColumn {
                    name: format!("column_{n:04}"),
                    data_type: "int".into(),
                    comment: None,
                })
                .collect(),
        );
        let settings = settings();
        let reader = reader(&catalog, MEMBER, &settings);
        let all = reader.relation("sales", "orders", &[]).unwrap();
        assert_eq!(all["columns_truncated"], true);
        let some = reader
            .relation("sales", "orders", &["COLUMN_499*".into()])
            .unwrap();
        assert_eq!(some["columns"].as_array().unwrap().len(), 10);
        assert_eq!(some["columns_truncated"], false);
        assert_eq!(some["column_count"], 5_000);
    }

    #[test]
    fn the_context_names_the_cached_relations_of_the_tab_sql() {
        let catalog = catalog();
        let sql = "-- orders from sales.daily\nSELECT o.id, 'sales.order_items' AS note\nFROM `sales`.Orders o JOIN daily d ON 1 = 1.5 /* hr.x */";
        let (found, truncated) = referenced_relations(&catalog, sql, "sales");
        assert!(!truncated);
        // `daily` has no cached columns, and comments and strings do not count.
        let names: Vec<_> = found.iter().map(|r| r.relation.as_str()).collect();
        assert_eq!(names, ["orders"]);
        assert_eq!(found[0].columns[0].name, "id");

        let context = CatalogContext::new(
            uuid::Uuid::nil(),
            true,
            Some("Lake".into()),
            Some(&catalog),
            &settings(),
            sql,
            "sales",
            NOW,
            crate::model::DatabaseType::Kyuubi,
        );
        assert!(context.loaded);
        assert_eq!(context.schema_count, 3);
        assert_eq!(context.relation_count, 3);
        assert!(!context.stale);
        let off = CatalogContext::new(
            uuid::Uuid::nil(),
            false,
            None,
            Some(&catalog),
            &settings(),
            sql,
            "sales",
            NOW,
            crate::model::DatabaseType::Kyuubi,
        );
        assert!(!off.loaded);
        assert!(off.referenced_relations.is_empty());
    }

    #[test]
    fn names_follow_qualified_and_quoted_identifiers() {
        assert_eq!(
            names(
                "SELECT a.b, `c d`.e FROM x.y.z WHERE 1.5 > 2",
                crate::model::DatabaseType::Kyuubi
            ),
            vec![
                vec!["SELECT".to_owned()],
                vec!["a".into(), "b".into()],
                vec!["c d".into(), "e".into()],
                vec!["FROM".into()],
                vec!["x".into(), "y".into(), "z".into()],
                vec!["WHERE".into()],
            ]
        );
    }
    #[test]
    fn postgres_context_matches_quoted_relations_and_skips_dollar_strings() {
        let catalog = catalog();
        let (found, _) = referenced_relations_for(
            &catalog,
            "SELECT * FROM \"sales\".\"orders\" WHERE note = $$sales.order_items$$",
            "public",
            crate::model::DatabaseType::Postgres,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].relation, "orders");
    }

    #[test]
    fn quoted_names_keep_literal_quotes_at_their_boundaries() {
        assert_eq!(
            names(
                r#"SELECT * FROM """sales"."orders""""#,
                crate::model::DatabaseType::Postgres,
            ),
            vec![
                vec!["select".to_owned()],
                vec!["from".to_owned()],
                vec!["\"sales".to_owned(), "orders\"".to_owned()],
            ]
        );
    }

    #[test]
    fn search_matches_relations_and_columns_across_visible_schemas() {
        let mut catalog = catalog();
        let at = NOW - 60;
        catalog.apply_relations(
            "hr",
            None,
            vec![RelationEntry {
                name: "employees".into(),
                kind: RelationKind::Table,
                comment: Some("Staff".into()),
            }],
            at,
        );
        catalog.apply_columns(
            "hr",
            Some("employees"),
            BTreeMap::from([(
                "employees".into(),
                vec![
                    CatalogColumn {
                        name: "id".into(),
                        data_type: "BIGINT".into(),
                        comment: None,
                    },
                    CatalogColumn {
                        name: "work_email".into(),
                        data_type: "TEXT".into(),
                        comment: None,
                    },
                ],
            )]),
            at,
        );
        // Add a schema with unloaded relations to verify unloaded_relation_schemas.
        catalog.apply_schemas(
            vec![
                "sales".into(),
                "hr".into(),
                "empty".into(),
                "unloaded".into(),
            ],
            &CatalogSettings::default(),
            at,
        );

        let by_relation = reader(&catalog, MEMBER, &settings())
            .search(
                &SearchOptions {
                    relation_pattern: Some("*order*"),
                    ..SearchOptions::default()
                },
                0,
                DEFAULT_PAGE,
            )
            .unwrap();
        assert_eq!(by_relation["match_count"], 2);
        assert_eq!(by_relation["unloaded_relation_schemas"], 1);
        assert_eq!(by_relation["unloaded_column_relations"], 0);
        let names: Vec<_> = by_relation["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| {
                format!(
                    "{}.{}",
                    hit["schema"].as_str().unwrap(),
                    hit["relation"].as_str().unwrap()
                )
            })
            .collect();
        assert_eq!(names, ["sales.order_items", "sales.orders"]);

        let by_column = reader(&catalog, MEMBER, &settings())
            .search(
                &SearchOptions {
                    column_pattern: Some("*email*"),
                    ..SearchOptions::default()
                },
                0,
                DEFAULT_PAGE,
            )
            .unwrap();
        assert_eq!(by_column["match_count"], 1);
        // sales.order_items and sales.daily have no cached columns.
        assert_eq!(by_column["unloaded_column_relations"], 2);
        assert_eq!(by_column["matches"][0]["schema"], "hr");
        assert_eq!(by_column["matches"][0]["relation"], "employees");
        assert_eq!(
            by_column["matches"][0]["matched_columns"][0]["name"],
            "work_email"
        );

        // Qualified schema.table pattern and kind filter.
        let qualified = reader(&catalog, MEMBER, &settings())
            .search(
                &SearchOptions {
                    relation_pattern: Some("sales.*"),
                    kind: Some(RelationKind::View),
                    ..SearchOptions::default()
                },
                0,
                DEFAULT_PAGE,
            )
            .unwrap();
        assert_eq!(qualified["match_count"], 1);
        assert_eq!(qualified["matches"][0]["relation"], "daily");

        // Hidden schemas stay excluded.
        let mut hidden = settings();
        hidden.exclude = vec!["hr".into()];
        let filtered = reader(&catalog, MEMBER, &hidden)
            .search(
                &SearchOptions {
                    column_pattern: Some("*email*"),
                    ..SearchOptions::default()
                },
                0,
                DEFAULT_PAGE,
            )
            .unwrap();
        assert_eq!(filtered["match_count"], 0);

        // Never-fetched catalog returns Missing::Schemas.
        let never = Catalog::empty(uuid::Uuid::nil(), None);
        assert_eq!(
            reader(&never, MEMBER, &settings()).search(
                &SearchOptions {
                    relation_pattern: Some("*"),
                    ..SearchOptions::default()
                },
                0,
                DEFAULT_PAGE,
            ),
            Err(Missing::Schemas)
        );
    }

    #[test]
    fn search_bounds_matched_columns_per_relation_and_pages_results() {
        let mut catalog = Catalog::empty(uuid::Uuid::nil(), None);
        let at = NOW - 60;
        catalog.apply_schemas(vec!["wide".into()], &CatalogSettings::default(), at);
        catalog.apply_relations(
            "wide",
            None,
            vec![
                RelationEntry {
                    name: "a".into(),
                    kind: RelationKind::Table,
                    comment: None,
                },
                RelationEntry {
                    name: "b".into(),
                    kind: RelationKind::Table,
                    comment: None,
                },
            ],
            at,
        );
        let columns: Vec<_> = (0..MAX_SEARCH_MATCHED_COLUMNS + 5)
            .map(|index| CatalogColumn {
                name: format!("col_{index:03}"),
                data_type: "INT".into(),
                comment: None,
            })
            .collect();
        catalog.apply_columns(
            "wide",
            None,
            BTreeMap::from([("a".into(), columns.clone()), ("b".into(), columns)]),
            at,
        );
        let first_page = reader(&catalog, MEMBER, &settings())
            .search(
                &SearchOptions {
                    column_pattern: Some("col_*"),
                    ..SearchOptions::default()
                },
                0,
                1,
            )
            .unwrap();
        assert_eq!(first_page["match_count"], 2);
        assert_eq!(first_page["next_offset"], 1);
        assert_eq!(
            first_page["matches"][0]["matched_columns"]
                .as_array()
                .unwrap()
                .len(),
            MAX_SEARCH_MATCHED_COLUMNS
        );
        assert_eq!(first_page["matches"][0]["matched_columns_truncated"], true);
    }

    #[test]
    fn search_bounds_large_column_types_and_reports_stale_column_metadata() {
        let mut catalog = Catalog::empty(uuid::Uuid::nil(), None);
        let stale_at = NOW - 7_200;
        let fresh_at = NOW - 10;
        catalog.apply_schemas(vec!["wide".into()], &CatalogSettings::default(), stale_at);
        catalog.apply_relations(
            "wide",
            None,
            vec![RelationEntry {
                name: "huge".into(),
                kind: RelationKind::Table,
                comment: None,
            }],
            stale_at,
        );
        let huge_type = "STRUCT<".to_owned() + &"a:INT,".repeat(1500) + "z:INT>";
        let columns: Vec<_> = (0..10)
            .map(|index| CatalogColumn {
                name: format!("col_{index}"),
                data_type: huge_type.clone(),
                comment: None,
            })
            .collect();
        catalog.apply_columns(
            "wide",
            Some("huge"),
            BTreeMap::from([("huge".into(), columns)]),
            stale_at,
        );
        // Refreshing only the schema list keeps stale relation/column timestamps.
        catalog.apply_schemas(vec!["wide".into()], &CatalogSettings::default(), fresh_at);

        let result = reader(&catalog, MEMBER, &settings())
            .search(
                &SearchOptions {
                    column_pattern: Some("col_*"),
                    ..SearchOptions::default()
                },
                0,
                DEFAULT_PAGE,
            )
            .unwrap();
        assert!(fits(&result));
        assert_eq!(result["stale"], true);
        assert_eq!(result["matches"][0]["stale"], true);
        assert_eq!(result["matches"][0]["fetched_at"], stale_at);
        let matched = result["matches"][0]["matched_columns"].as_array().unwrap();
        assert_eq!(matched.len(), 10);
        assert!(
            matched.last().unwrap()["data_type"]
                .as_str()
                .unwrap()
                .ends_with('…')
        );

        // Stale metadata that yields zero matches still reports stale: true.
        let empty = reader(&catalog, MEMBER, &settings())
            .search(
                &SearchOptions {
                    relation_pattern: Some("*missing*"),
                    ..SearchOptions::default()
                },
                0,
                DEFAULT_PAGE,
            )
            .unwrap();
        assert_eq!(empty["match_count"], 0);
        assert_eq!(empty["stale"], true);

        // Control-character types that expand 6x in JSON still fit and never stall pagination.
        let mut escaped_catalog = Catalog::empty(uuid::Uuid::nil(), None);
        escaped_catalog.apply_schemas(vec!["s".into()], &CatalogSettings::default(), fresh_at);
        escaped_catalog.apply_relations(
            "s",
            None,
            vec![
                RelationEntry {
                    name: "a".into(),
                    kind: RelationKind::Table,
                    comment: None,
                },
                RelationEntry {
                    name: "b".into(),
                    kind: RelationKind::Table,
                    comment: None,
                },
            ],
            fresh_at,
        );
        let control_type = "\x01".repeat(7_000);
        escaped_catalog.apply_columns(
            "s",
            None,
            BTreeMap::from([
                (
                    "a".into(),
                    vec![
                        CatalogColumn {
                            name: "c1".into(),
                            data_type: control_type.clone(),
                            comment: None,
                        },
                        CatalogColumn {
                            name: "c2".into(),
                            data_type: control_type,
                            comment: None,
                        },
                    ],
                ),
                (
                    "b".into(),
                    vec![CatalogColumn {
                        name: "c1".into(),
                        data_type: "INT".into(),
                        comment: None,
                    }],
                ),
            ]),
            fresh_at,
        );
        let escaped_page = reader(&escaped_catalog, MEMBER, &settings())
            .search(
                &SearchOptions {
                    column_pattern: Some("c*"),
                    ..SearchOptions::default()
                },
                0,
                DEFAULT_PAGE,
            )
            .unwrap();
        assert!(fits(&escaped_page));
        assert_eq!(escaped_page["match_count"], 2);
        assert_eq!(
            escaped_page["matches"][0]["matched_columns"][0]["name"],
            "c1"
        );
    }
}
