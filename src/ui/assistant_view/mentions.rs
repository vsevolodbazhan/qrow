//! `@` mention parsing, candidate search, and bounded workspace context
//! injection for the assistant composer.
use super::*;
use crate::assistant::broker::{
    MAX_MENTIONED_CONTEXT_BYTES, MAX_MENTIONED_TAB_SQL_BYTES, MentionedColumn, MentionedContext,
    MentionedDbtColumn, MentionedDbtModel, MentionedTab, MentionedTable,
};
use crate::catalog::RelationKind;

/// Maximum suggestions shown in the `@` mention popup.
pub(super) const MAX_MENTION_CANDIDATES: usize = 12;
const MAX_MENTION_TEXT_BYTES: usize = 2 * 1024;
const MAX_MENTION_LINEAGE_ITEMS: usize = 32;

/// An active `@query` token immediately preceding the composer caret.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ActiveMention {
    /// Byte range of `@query` in the composer text.
    pub range: Range<usize>,
    /// Text after `@` up to the caret.
    pub query: String,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(in crate::ui) enum MentionKind {
    Table { schema: String, relation: String },
    DbtModel { unique_id: String, name: String },
    Tab { tab_id: Uuid, title: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::ui) struct ComposerMention {
    /// Canonical token inserted into the composer, e.g. `@public.orders`,
    /// `@dbt:orders`, or `@tab:"Monthly Sales"`.
    pub token: String,
    /// Primary display label in the popup.
    pub label: String,
    /// Secondary detail text (relation kind, dbt type, or tab connection).
    pub detail: String,
    pub kind: MentionKind,
}

impl ComposerMention {
    pub(super) fn icon(&self) -> AssetIconName {
        match self.kind {
            MentionKind::Table { .. } => AssetIconName::Table2,
            MentionKind::DbtModel { .. } => AssetIconName::Layers,
            MentionKind::Tab { .. } => AssetIconName::FileCode,
        }
    }
}

/// Detects an active `@query` token ending at `cursor` (byte offset).
/// Returns `None` when the caret is not inside a mention token or when `@` is
/// preceded by a word character (for example in an email address).
pub(super) fn active_mention_query(text: &str, cursor: usize) -> Option<ActiveMention> {
    let end = text.floor_char_boundary(cursor.min(text.len()));
    let prefix = &text[..end];
    let mut at_index = None;
    for (idx, ch) in prefix.char_indices().rev() {
        if ch == '@' {
            at_index = Some(idx);
            break;
        }
        if ch.is_whitespace() || ch == '"' {
            return None;
        }
    }
    let at = at_index?;
    if at > 0 {
        let prev = prefix[..at].chars().next_back()?;
        let allowed_before = prev.is_whitespace() || matches!(prev, '(' | '[' | '{' | ',' | ';');
        if !allowed_before {
            return None;
        }
    }
    Some(ActiveMention {
        range: at..end,
        query: prefix[at + 1..].to_owned(),
    })
}

fn escape_quoted(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn format_table_token(schema: &str, relation: &str) -> String {
    let qualified = format!("{schema}.{relation}");
    if !qualified.is_empty()
        && !qualified
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '"' | '\\' | '(' | ')' | ',' | ';'))
    {
        format!("@{qualified}")
    } else {
        format!("@\"{}\"", escape_quoted(&qualified))
    }
}

fn format_dbt_token(unique_id: &str, name: &str, name_is_unique: bool) -> String {
    let raw = if name_is_unique && !name.is_empty() {
        name
    } else {
        unique_id
    };
    if !raw
        .chars()
        .any(|ch| ch.is_whitespace() || matches!(ch, '"' | '\\' | '(' | ')' | ',' | ';'))
    {
        format!("@dbt:{raw}")
    } else {
        format!("@dbt:\"{}\"", escape_quoted(raw))
    }
}

fn format_tab_token(title: &str) -> String {
    if !title.is_empty()
        && !title
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '"' | '\\' | '(' | ')' | ',' | ';'))
    {
        format!("@tab:{title}")
    } else {
        format!("@tab:\"{}\"", escape_quoted(title))
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ScopeFilter {
    All,
    Table,
    Dbt,
    Tab,
}

fn match_score(needle: &str, primary: &str, secondary: &str) -> Option<u8> {
    if needle.is_empty() {
        return Some(3);
    }
    let primary_lower = primary.to_ascii_lowercase();
    let secondary_lower = secondary.to_ascii_lowercase();
    if primary_lower == needle || secondary_lower == needle {
        Some(0)
    } else if primary_lower.starts_with(needle) {
        Some(1)
    } else if secondary_lower.starts_with(needle) {
        Some(2)
    } else if primary_lower.contains(needle) {
        Some(3)
    } else if secondary_lower.contains(needle) {
        Some(4)
    } else {
        None
    }
}

fn active_conversation_profile<'a>(qrow: &'a Qrow, thread_id: Option<&str>) -> Option<&'a Profile> {
    let profile_id = thread_id
        .and_then(|thread| qrow.thread_tab_index(thread))
        .and_then(|index| qrow.tabs[index].saved.profile)
        .or_else(|| qrow.active_profile())?;
    qrow.profiles
        .iter()
        .find(|profile| profile.id == profile_id)
}

/// Returns ranked mention candidates for the composer popup matching `query`.
pub(super) fn mention_candidates(
    qrow: &Qrow,
    thread_id: Option<&str>,
    query: &str,
) -> Vec<ComposerMention> {
    let lower = query.to_ascii_lowercase();
    let (scope, needle) = if let Some(rest) = lower.strip_prefix("dbt:") {
        (ScopeFilter::Dbt, rest)
    } else if let Some(rest) = lower.strip_prefix("tab:") {
        (ScopeFilter::Tab, rest)
    } else if let Some(rest) = lower.strip_prefix("table:") {
        (ScopeFilter::Table, rest)
    } else {
        (ScopeFilter::All, lower.as_str())
    };

    let mut ranked: Vec<(u8, u8, String, ComposerMention)> = Vec::new();
    let profile = active_conversation_profile(qrow, thread_id);

    // 1. Cached catalog tables and views on the active connection.
    if matches!(scope, ScopeFilter::All | ScopeFilter::Table)
        && let Some(profile) = profile
        && profile.catalog.browses()
        && let Some(catalog) = qrow.catalog.catalog(profile.id)
    {
        let settings = crate::model::effective_catalog(profile, &qrow.shared_catalogs);
        for (schema_name, schema) in &catalog.schemas {
            if !settings.shows(schema_name) {
                continue;
            }
            let Some(relations) = schema.relations.as_ref() else {
                continue;
            };
            for (relation_name, relation) in relations {
                let qualified = format!("{schema_name}.{relation_name}");
                let Some(score) = match_score(needle, relation_name, &qualified) else {
                    continue;
                };
                let kind_label = match relation.kind {
                    RelationKind::Table => "table",
                    RelationKind::View => "view",
                };
                let detail = match relation.columns.as_ref() {
                    Some(cols) => format!("{kind_label} · {} cols", cols.len()),
                    None => kind_label.to_owned(),
                };
                ranked.push((
                    score,
                    0,
                    qualified.to_ascii_lowercase(),
                    ComposerMention {
                        token: format_table_token(schema_name, relation_name),
                        label: qualified,
                        detail,
                        kind: MentionKind::Table {
                            schema: schema_name.clone(),
                            relation: relation_name.clone(),
                        },
                    },
                ));
            }
        }
    }

    // 2. Loaded dbt models, sources, and seeds on the active connection.
    if matches!(scope, ScopeFilter::All | ScopeFilter::Dbt)
        && let Some(profile) = profile
        && let Some(state) = profile.dbt.as_ref().and(qrow.dbt.state(profile.id))
        && let Some(project) = qrow.dbt_project(profile, Some(state))
    {
        let mut name_counts: HashMap<String, usize> = HashMap::new();
        for entry in project.index.entries() {
            *name_counts
                .entry(entry.name.to_ascii_lowercase())
                .or_default() += 1;
        }
        for entry in project.index.entries() {
            let relation = project.relation(entry).unwrap_or_default();
            let Some(score) = match_score(needle, &entry.name, &relation)
                .or_else(|| match_score(needle, &entry.unique_id, &relation))
            else {
                continue;
            };
            let unique_name = name_counts
                .get(&entry.name.to_ascii_lowercase())
                .copied()
                .unwrap_or(0)
                == 1;
            let detail = if relation.is_empty() {
                format!("dbt {}", entry.kind.name())
            } else {
                format!("dbt {} · {relation}", entry.kind.name())
            };
            ranked.push((
                score,
                1,
                entry.name.to_ascii_lowercase(),
                ComposerMention {
                    token: format_dbt_token(&entry.unique_id, &entry.name, unique_name),
                    label: entry.name.to_string(),
                    detail,
                    kind: MentionKind::DbtModel {
                        unique_id: entry.unique_id.to_string(),
                        name: entry.name.to_string(),
                    },
                },
            ));
        }
    }

    // 3. Open query tabs.
    if matches!(scope, ScopeFilter::All | ScopeFilter::Tab) {
        for tab in &qrow.tabs {
            let connection = tab
                .saved
                .profile
                .and_then(|id| qrow.profiles.iter().find(|profile| profile.id == id))
                .map(|profile| {
                    if qrow.demo {
                        "Demo data"
                    } else {
                        profile.name.as_str()
                    }
                })
                .unwrap_or("No connection");
            let Some(score) = match_score(needle, &tab.saved.title, connection) else {
                continue;
            };
            ranked.push((
                score,
                2,
                tab.saved.title.to_ascii_lowercase(),
                ComposerMention {
                    token: format_tab_token(&tab.saved.title),
                    label: tab.saved.title.clone(),
                    detail: format!("tab · {connection}"),
                    kind: MentionKind::Tab {
                        tab_id: tab.saved.id,
                        title: tab.saved.title.clone(),
                    },
                },
            ));
        }
    }

    ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    ranked.truncate(MAX_MENTION_CANDIDATES);
    ranked.into_iter().map(|(_, _, _, item)| item).collect()
}

/// Extracts manually typed `@...` tokens from a message so mentions still
/// resolve even when the user typed the token directly without using the popup.
#[derive(Clone, Debug, Eq, PartialEq)]
enum ParsedToken {
    Dbt(String),
    Tab(String),
    Table(String),
}

fn parse_inline_mentions(text: &str) -> Vec<ParsedToken> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        if i > 0 {
            let prev = text[..i].chars().next_back();
            let allowed = prev
                .is_none_or(|ch| ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | ',' | ';'));
            if !allowed {
                i += 1;
                continue;
            }
        }
        let start = i + 1;
        if start >= bytes.len() {
            break;
        }
        let rest = &text[start..];
        let (kind, after_prefix) = if let Some(s) = rest.strip_prefix("dbt:") {
            (0u8, s)
        } else if let Some(s) = rest.strip_prefix("tab:") {
            (1u8, s)
        } else {
            (2u8, rest)
        };
        let (raw_value, consumed_after_prefix) =
            if let Some(quoted) = after_prefix.strip_prefix('"') {
                let mut value = String::new();
                let mut escaped = false;
                let mut end_idx = None;
                for (idx, ch) in quoted.char_indices() {
                    if escaped {
                        value.push(ch);
                        escaped = false;
                    } else if ch == '\\' {
                        escaped = true;
                    } else if ch == '"' {
                        end_idx = Some(idx);
                        break;
                    } else {
                        value.push(ch);
                    }
                }
                if let Some(end_idx) = end_idx {
                    (value, 1 + end_idx + 1)
                } else {
                    i = start;
                    continue;
                }
            } else {
                let end_idx = after_prefix
                    .char_indices()
                    .find(|&(_, ch)| {
                        ch.is_whitespace() || matches!(ch, ')' | ']' | '}' | ',' | ';' | '?' | '!')
                    })
                    .map_or(after_prefix.len(), |(idx, _)| idx);
                let value = after_prefix[..end_idx].trim_end_matches('.');
                (value.to_owned(), end_idx)
            };
        if !raw_value.is_empty() {
            match kind {
                0 => out.push(ParsedToken::Dbt(raw_value)),
                1 => out.push(ParsedToken::Tab(raw_value)),
                _ => out.push(ParsedToken::Table(raw_value)),
            }
        }
        let prefix_len = rest.len() - after_prefix.len();
        i = start + prefix_len + consumed_after_prefix;
    }
    out
}

fn cut_text(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_owned(), false);
    }
    let end = text.floor_char_boundary(max_bytes.saturating_sub('…'.len_utf8()));
    (format!("{}…", &text[..end]), true)
}

/// Resolves mentions present in `message_text` (from recorded popup picks and
/// any manually typed `@...` tokens) into a bounded [`MentionedContext`].
pub(super) fn resolve_mentions(
    qrow: &Qrow,
    thread_id: Option<&str>,
    message_text: &str,
    recorded: &[ComposerMention],
    cx: &App,
) -> Option<MentionedContext> {
    let mut kinds: Vec<MentionKind> = Vec::new();
    let mut seen: std::collections::HashSet<MentionKind> = std::collections::HashSet::new();

    for mention in recorded {
        if message_text.contains(&mention.token) && seen.insert(mention.kind.clone()) {
            kinds.push(mention.kind.clone());
        }
    }

    let profile = active_conversation_profile(qrow, thread_id);
    let catalog = profile
        .filter(|profile| profile.catalog.browses())
        .and_then(|profile| qrow.catalog.catalog(profile.id));
    let catalog_settings =
        profile.map(|profile| crate::model::effective_catalog(profile, &qrow.shared_catalogs));
    let dbt_project = profile.and_then(|profile| {
        let state = profile.dbt.as_ref().and(qrow.dbt.state(profile.id))?;
        qrow.dbt_project(profile, Some(state))
    });

    // Also resolve manually typed `@...` tokens not already captured via popup.
    for parsed in parse_inline_mentions(message_text) {
        let resolved = match parsed {
            ParsedToken::Table(raw) => catalog.and_then(|catalog| {
                let settings = catalog_settings.as_ref()?;
                if let Some((schema, relation)) = raw.split_once('.') {
                    find_visible_relation(catalog, settings, schema, relation).map(|(s, r, _)| {
                        MentionKind::Table {
                            schema: s.to_owned(),
                            relation: r.to_owned(),
                        }
                    })
                } else {
                    let default_schema = profile.map_or("", Profile::default_schema);
                    find_visible_relation(catalog, settings, default_schema, &raw).map(
                        |(s, r, _)| MentionKind::Table {
                            schema: s.to_owned(),
                            relation: r.to_owned(),
                        },
                    )
                }
            }),
            ParsedToken::Dbt(raw) => dbt_project.as_ref().and_then(|project| {
                let pos = project.resolve(&raw).ok()?;
                let entry = project.index.entry(pos);
                Some(MentionKind::DbtModel {
                    unique_id: entry.unique_id.to_string(),
                    name: entry.name.to_string(),
                })
            }),
            ParsedToken::Tab(raw) => qrow
                .tabs
                .iter()
                .find(|tab| tab.saved.title.eq_ignore_ascii_case(&raw))
                .map(|tab| MentionKind::Tab {
                    tab_id: tab.saved.id,
                    title: tab.saved.title.clone(),
                }),
        };
        if let Some(kind) = resolved
            && seen.insert(kind.clone())
        {
            kinds.push(kind);
        }
    }

    if kinds.is_empty() {
        return None;
    }

    let mut context = MentionedContext::default();
    for kind in kinds {
        match kind {
            MentionKind::Table { schema, relation } => {
                let Some(catalog) = catalog else { continue };
                let Some(settings) = catalog_settings.as_ref() else {
                    continue;
                };
                let Some((schema_name, relation_name, rel)) =
                    find_visible_relation(catalog, settings, &schema, &relation)
                else {
                    continue;
                };
                let dbt_model = dbt_project.as_ref().and_then(|project| {
                    project
                        .entry_for(schema_name, relation_name)
                        .map(|pos| project.index.entry(pos).unique_id.to_string())
                });
                let columns = rel
                    .columns
                    .as_ref()
                    .map(|cols| {
                        cols.iter()
                            .map(|col| MentionedColumn {
                                name: col.name.clone(),
                                data_type: cut_text(&col.data_type, MAX_MENTION_TEXT_BYTES).0,
                                comment: col
                                    .comment
                                    .as_deref()
                                    .filter(|c| !c.trim().is_empty())
                                    .map(|c| cut_text(c, MAX_MENTION_TEXT_BYTES).0),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                context.tables.push(MentionedTable {
                    schema: schema_name.to_owned(),
                    relation: relation_name.to_owned(),
                    kind: match rel.kind {
                        RelationKind::Table => "table",
                        RelationKind::View => "view",
                    },
                    comment: rel
                        .comment
                        .as_deref()
                        .filter(|c| !c.trim().is_empty())
                        .map(|c| cut_text(c, MAX_MENTION_TEXT_BYTES).0),
                    dbt_model,
                    columns,
                    columns_truncated: false,
                });
            }
            MentionKind::DbtModel { unique_id, .. } => {
                let Some(project) = dbt_project.as_ref() else {
                    continue;
                };
                let Some(pos) = project.index.find(&unique_id) else {
                    continue;
                };
                let entry = project.index.entry(pos);
                let tests: Vec<String> = project
                    .index
                    .tests(pos)
                    .iter()
                    .take(MAX_MENTION_LINEAGE_ITEMS)
                    .map(|test| {
                        let name = project.index.symbol(test.name);
                        match test.column.as_deref() {
                            Some(col) => format!("{name}({col})"),
                            None => name.to_owned(),
                        }
                    })
                    .collect();
                let parents: Vec<String> = entry
                    .parents
                    .iter()
                    .take(MAX_MENTION_LINEAGE_ITEMS)
                    .map(|p| {
                        let parent = project.index.entry(*p);
                        project
                            .relation(parent)
                            .unwrap_or_else(|| parent.unique_id.to_string())
                    })
                    .collect();
                let children: Vec<String> = project
                    .index
                    .children(pos)
                    .iter()
                    .take(MAX_MENTION_LINEAGE_ITEMS)
                    .map(|c| {
                        let child = project.index.entry(*c);
                        project
                            .relation(child)
                            .unwrap_or_else(|| child.unique_id.to_string())
                    })
                    .collect();
                let columns: Vec<MentionedDbtColumn> = entry
                    .columns
                    .iter()
                    .map(|col| MentionedDbtColumn {
                        name: col.name.to_string(),
                        data_type: col.data_type.map(|dt| project.index.symbol(dt).to_owned()),
                        description: (!col.description.trim().is_empty())
                            .then(|| cut_text(&col.description, MAX_MENTION_TEXT_BYTES).0),
                    })
                    .collect();
                context.dbt_models.push(MentionedDbtModel {
                    unique_id: entry.unique_id.to_string(),
                    resource_type: entry.kind.name().to_owned(),
                    name: entry.name.to_string(),
                    relation: project.relation(entry),
                    materialized: entry
                        .materialized
                        .map(|m| project.index.symbol(m).to_owned()),
                    description: (!entry.description.trim().is_empty())
                        .then(|| cut_text(&entry.description, MAX_MENTION_TEXT_BYTES).0),
                    tags: entry
                        .tags
                        .iter()
                        .map(|t| project.index.symbol(*t).to_owned())
                        .collect(),
                    tests,
                    parents,
                    children,
                    columns,
                    columns_truncated: false,
                });
            }
            MentionKind::Tab { tab_id, .. } => {
                let Some(tab) = qrow.tabs.iter().find(|tab| tab.saved.id == tab_id) else {
                    continue;
                };
                let connection_name = tab
                    .saved
                    .profile
                    .and_then(|id| qrow.profiles.iter().find(|profile| profile.id == id))
                    .map(|profile| {
                        if qrow.demo {
                            "Demo data".to_owned()
                        } else {
                            profile.name.clone()
                        }
                    });
                let sql_raw = tab.input.read(cx).value();
                let (sql, sql_truncated) = cut_text(&sql_raw, MAX_MENTIONED_TAB_SQL_BYTES);
                context.tabs.push(MentionedTab {
                    id: tab.saved.id,
                    title: tab.saved.title.clone(),
                    connection_name,
                    sql,
                    sql_truncated,
                });
            }
        }
    }

    context.bound(MAX_MENTIONED_CONTEXT_BYTES)
}

fn find_visible_relation<'a>(
    catalog: &'a crate::catalog::Catalog,
    settings: &crate::model::CatalogSettings,
    schema: &str,
    relation: &str,
) -> Option<(&'a str, &'a str, &'a crate::catalog::Relation)> {
    let (schema_key, schema_entry) = catalog.schemas.get_key_value(schema).or_else(|| {
        catalog
            .schemas
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(schema))
    })?;
    if !settings.shows(schema_key) {
        return None;
    }
    let relations = schema_entry.relations.as_ref()?;
    let (rel_key, rel_entry) = relations.get_key_value(relation).or_else(|| {
        relations
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(relation))
    })?;
    Some((schema_key.as_str(), rel_key.as_str(), rel_entry.as_ref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn active_mention_query_detects_tokens_and_ignores_emails() {
        assert_eq!(
            active_mention_query("@ord", 4),
            Some(ActiveMention {
                range: 0..4,
                query: "ord".into(),
            })
        );
        assert_eq!(
            active_mention_query("Check @public.orders", 20),
            Some(ActiveMention {
                range: 6..20,
                query: "public.orders".into(),
            })
        );
        assert_eq!(
            active_mention_query("Compare (@dbt:orders", 20),
            Some(ActiveMention {
                range: 9..20,
                query: "dbt:orders".into(),
            })
        );
        assert_eq!(
            active_mention_query("@", 1),
            Some(ActiveMention {
                range: 0..1,
                query: String::new(),
            })
        );
        // Trailing space closes the active mention.
        assert_eq!(active_mention_query("@public.orders ", 15), None);
        // Email address does not trigger a mention popup.
        assert_eq!(active_mention_query("user@example.com", 16), None);
        // Caret inside a word mid-sentence works on that token.
        assert_eq!(
            active_mention_query("Join @pub with users", 9),
            Some(ActiveMention {
                range: 5..9,
                query: "pub".into(),
            })
        );
    }

    #[::core::prelude::v1::test]
    fn parse_inline_mentions_handles_tables_dbt_and_quoted_tabs() {
        let parsed = parse_inline_mentions(
            "Compare @public.orders with @dbt:mart_orders and @tab:\"Monthly Sales\" (not a@b.com).",
        );
        assert_eq!(
            parsed,
            vec![
                ParsedToken::Table("public.orders".into()),
                ParsedToken::Dbt("mart_orders".into()),
                ParsedToken::Tab("Monthly Sales".into()),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn format_tokens_quote_titles_with_spaces() {
        assert_eq!(format_tab_token("Query 1"), "@tab:\"Query 1\"");
        assert_eq!(format_tab_token("orders"), "@tab:orders");
        assert_eq!(format_table_token("public", "orders"), "@public.orders");
        assert_eq!(
            format_dbt_token("model.shop.orders", "orders", true),
            "@dbt:orders"
        );
        assert_eq!(
            format_dbt_token("model.shop.orders", "orders", false),
            "@dbt:model.shop.orders"
        );
    }
}
