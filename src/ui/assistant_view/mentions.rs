//! `@` mention parsing, candidate search, and bounded workspace context
//! injection for the assistant composer.
use super::*;
use crate::assistant::broker::{
    MAX_MENTIONED_CONTEXT_BYTES, MAX_MENTIONED_TAB_SQL_BYTES, MentionedColumn, MentionedContext,
    MentionedDbtColumn, MentionedDbtModel, MentionedTab, MentionedTable,
};
use crate::assistant::transcripts::{StoredMention, StoredMentionKind};
use crate::catalog::RelationKind;

/// Maximum suggestions shown in the `@` mention popup.
pub(super) const MAX_MENTION_CANDIDATES: usize = 50;
const MAX_MENTION_TEXT_BYTES: usize = 2 * 1024;
const MAX_MENTION_LINEAGE_ITEMS: usize = 32;

/// An active `@query` token around the composer caret.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ActiveMention {
    /// Full byte range of the `@token` to replace (extending past the caret to
    /// the end of the current token so mid-token completion leaves no tail).
    pub range: Range<usize>,
    /// Text after `@` up to the caret, used to filter suggestions.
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

    pub(super) fn stored(&self) -> StoredMention {
        StoredMention {
            token: self.token.clone(),
            kind: match &self.kind {
                MentionKind::Table { schema, relation } => StoredMentionKind::Table {
                    schema: schema.clone(),
                    relation: relation.clone(),
                },
                MentionKind::DbtModel { unique_id, name } => StoredMentionKind::DbtModel {
                    unique_id: unique_id.clone(),
                    name: name.clone(),
                },
                MentionKind::Tab { tab_id, title } => StoredMentionKind::Tab {
                    tab_id: *tab_id,
                    title: title.clone(),
                },
            },
            detail: (!self.detail.is_empty()).then(|| self.detail.clone()),
        }
    }

    pub(super) fn from_stored(stored: StoredMention) -> Self {
        let (label, kind) = match stored.kind {
            StoredMentionKind::Table { schema, relation } => (
                format!("{schema}.{relation}"),
                MentionKind::Table { schema, relation },
            ),
            StoredMentionKind::DbtModel { unique_id, name } => {
                (name.clone(), MentionKind::DbtModel { unique_id, name })
            }
            StoredMentionKind::Tab { tab_id, title } => {
                (title.clone(), MentionKind::Tab { tab_id, title })
            }
        };
        Self {
            token: stored.token,
            label,
            detail: stored.detail.unwrap_or_default(),
            kind,
        }
    }
}

/// Characters that terminate an unquoted `@` mention token (or must follow a
/// closing quote of a quoted mention token).
fn is_mention_terminator(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '"' | ')' | ']' | '}' | ',' | ';' | '?' | '!')
}

/// Whether `value` must be double-quoted inside an `@` mention token so
/// formatting and parsing always agree on exact token boundaries.
fn needs_quoting(value: &str) -> bool {
    value.is_empty()
        || value.ends_with("~~")
        || value
            .chars()
            .next_back()
            .is_some_and(|ch| matches!(ch, '.' | ':' | '*'))
        || value
            .chars()
            .any(|ch| is_mention_terminator(ch) || matches!(ch, '\\' | '(' | '[' | '{'))
}

/// Whether `prefix` (the text before `@`) ends with an unescaped `~` delimiter
/// (as in `~@tab:Orders~`, but not `\~@tab:Orders~`).
fn opened_with_unescaped_tilde(prefix: &str) -> bool {
    let Some(before_tilde) = prefix.strip_suffix('~') else {
        return false;
    };
    let backslashes = before_tilde
        .chars()
        .rev()
        .take_while(|&ch| ch == '\\')
        .count();
    backslashes % 2 == 0
}

/// Strips trailing sentence punctuation (`.`, `:`) and closing Markdown
/// emphasis delimiters (`*`, `~~`, or a single `~` when the mention opened with
/// an unescaped `~`) from an unquoted mention token without stripping a literal
/// `~` in names like `@tab:Orders~` or `@tab:Orders~Archive`.
fn trim_unquoted_mention_tail(mut value: &str, opened_with_tilde: bool) -> &str {
    loop {
        let next = value.trim_end_matches(['.', ':', '*']);
        let next = if opened_with_tilde {
            next.trim_end_matches('~')
        } else {
            next.strip_suffix("~~").unwrap_or(next)
        };
        if next.len() == value.len() {
            return value;
        }
        value = next;
    }
}

/// Consumes a double-quoted segment starting at `quoted_slice[0] == '"'`,
/// returning `(unescaped_value, total_consumed_bytes, valid_boundary)`.
/// When a closing `"` exists but is followed by a non-terminator suffix, or
/// when a line break interrupts the quoted span, `valid_boundary` is `false`
/// and `consumed` advances past the closing quote (or to the first line break
/// if unclosed) so callers never re-scan `@...` text inside the rejected span.
fn scan_quoted_segment(slice: &str) -> Option<(String, usize, bool)> {
    let inner = slice.strip_prefix('"')?;
    let mut value = String::new();
    let mut escaped = false;
    let mut first_newline: Option<usize> = None;
    for (idx, ch) in inner.char_indices() {
        if matches!(ch, '\n' | '\r') {
            first_newline.get_or_insert(1 + idx);
            escaped = false;
            continue;
        }
        if escaped {
            if first_newline.is_none() {
                value.push(ch);
            }
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            let consumed = 1 + idx + 1;
            if first_newline.is_some() {
                return Some((String::new(), consumed, false));
            }
            let next = slice[consumed..].chars().next();
            let valid = next
                .is_none_or(|ch| is_mention_terminator(ch) || matches!(ch, '.' | ':' | '*' | '~'));
            return Some((value, consumed, valid));
        } else if first_newline.is_none() {
            value.push(ch);
        }
    }
    first_newline.map(|consumed| (String::new(), consumed, false))
}

/// Detects an active `@query` token at `cursor` (byte offset).
/// Returns `None` when the caret is not inside a mention token or when `@` is
/// preceded by a word character (for example in an email address).
pub(super) fn active_mention_query(text: &str, cursor: usize) -> Option<ActiveMention> {
    let caret = text.floor_char_boundary(cursor.min(text.len()));
    let prefix = &text[..caret];
    let mut at_index = None;
    for (idx, ch) in prefix.char_indices().rev() {
        if ch == '@' {
            at_index = Some(idx);
            break;
        }
        if is_mention_terminator(ch) {
            return None;
        }
    }
    let at = at_index?;
    if at > 0 {
        let ch = prefix[..at].chars().next_back()?;
        if !is_allowed_before_mention(ch) {
            return None;
        }
    }
    // Compute full token end from `@` so completing inside a scope prefix like
    // `@t|ab:"Monthly Sales"` replaces the entire old token including the quote,
    // without eating closing Markdown delimiters or subsequent lines of an
    // invalid/multiline quote.
    let after_at = &text[at + 1..];
    let (_, after_scope) = parse_scope_prefix(after_at);
    let scope_len = after_at.len() - after_scope.len();
    let scope_end = at + 1 + scope_len;
    let token_end = if after_scope.starts_with('"') {
        scan_quoted_segment(after_scope)
            .filter(|(_, _, valid)| *valid)
            .map_or(caret, |(_, consumed, _)| (scope_end + consumed).max(caret))
    } else {
        let tail = &text[caret..];
        let raw_tail_len = tail
            .char_indices()
            .find(|&(_, ch)| is_mention_terminator(ch))
            .map_or(tail.len(), |(idx, _)| idx);
        let raw_end = caret + raw_tail_len;
        if raw_end <= scope_end {
            // Caret is before or inside a scope prefix such as `@|tab:`; keep
            // the prefix's colon in the replacement range.
            raw_end
        } else {
            let trim_start = scope_end.max(caret);
            let trimmed = trim_unquoted_mention_tail(
                &text[trim_start..raw_end],
                opened_with_unescaped_tilde(&prefix[..at]),
            );
            trim_start + trimmed.len()
        }
    };
    Some(ActiveMention {
        range: at..token_end,
        query: prefix[at + 1..].to_owned(),
    })
}

fn escape_quoted(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn format_table_token(schema: &str, relation: &str) -> String {
    let qualified = format!("{schema}.{relation}");
    if !needs_quoting(&qualified) {
        format!("@{qualified}")
    } else {
        format!("@\"{}\"", escape_quoted(&qualified))
    }
}

fn format_tab_token(display_name: &str) -> String {
    if !needs_quoting(display_name) {
        format!("@tab:{display_name}")
    } else {
        format!("@tab:\"{}\"", escape_quoted(display_name))
    }
}

struct TabMentionEntry {
    tab_id: Uuid,
    title: String,
    /// Primary label shown in the popup (never repeats the connection name
    /// already shown on the right).
    label: String,
    /// Unambiguous human-readable name inserted into `@tab:...`.
    token_name: String,
    /// Connection name shown on the right for tabs on other connections (empty
    /// for tabs on the conversation's own connection).
    detail: String,
    same_connection: bool,
}

/// Computes human-readable, unambiguous `@tab:` entries across all open query
/// tabs (both within the conversation's connection and across other
/// connections) without appending raw UUID hex suffixes.
fn tab_mention_entries(qrow: &Qrow, current_profile: Option<&Profile>) -> Vec<TabMentionEntry> {
    let current_id = current_profile.map(|profile| profile.id);
    let connection_of = |tab: &Tab| -> &str {
        tab.saved
            .profile
            .and_then(|id| qrow.profiles.iter().find(|profile| profile.id == id))
            .map_or("No connection", |profile| profile.name.as_str())
    };
    let mut title_counts: HashMap<String, usize> = HashMap::new();
    let mut title_conn_counts: HashMap<(String, Option<Uuid>), usize> = HashMap::new();
    for tab in &qrow.tabs {
        let title_lower = tab.saved.title.to_ascii_lowercase();
        *title_counts.entry(title_lower.clone()).or_default() += 1;
        *title_conn_counts
            .entry((title_lower, tab.saved.profile))
            .or_default() += 1;
    }
    // Reserve bare titles that will be claimed directly (unique globally, or
    // unique on the current connection).
    let mut used_names: std::collections::HashSet<String> = qrow
        .tabs
        .iter()
        .filter(|tab| {
            let title_lower = tab.saved.title.to_ascii_lowercase();
            let unique_globally = title_counts.get(&title_lower).copied().unwrap_or(0) == 1;
            let same_conn = current_id.is_some() && tab.saved.profile == current_id;
            let unique_on_current = same_conn
                && title_conn_counts
                    .get(&(title_lower, tab.saved.profile))
                    .copied()
                    .unwrap_or(0)
                    == 1;
            unique_globally || unique_on_current
        })
        .map(|tab| tab.saved.title.to_ascii_lowercase())
        .collect();
    let mut used_labels: std::collections::HashSet<(String, Option<Uuid>)> = qrow
        .tabs
        .iter()
        .filter(|tab| {
            let title_lower = tab.saved.title.to_ascii_lowercase();
            title_conn_counts
                .get(&(title_lower, tab.saved.profile))
                .copied()
                .unwrap_or(0)
                == 1
        })
        .map(|tab| (tab.saved.title.to_ascii_lowercase(), tab.saved.profile))
        .collect();
    let mut seen_ordinals: HashMap<(String, Option<Uuid>), usize> = HashMap::new();
    let mut entries = Vec::with_capacity(qrow.tabs.len());
    for tab in &qrow.tabs {
        let connection = connection_of(tab);
        let title_lower = tab.saved.title.to_ascii_lowercase();
        let same_connection = current_id.is_some() && tab.saved.profile == current_id;
        let unique_globally = title_counts.get(&title_lower).copied().unwrap_or(0) == 1;
        let conn_key = (title_lower, tab.saved.profile);
        let unique_within_conn = title_conn_counts.get(&conn_key).copied().unwrap_or(0) == 1;

        let (label, token_name) = if unique_globally || (same_connection && unique_within_conn) {
            (tab.saved.title.clone(), tab.saved.title.clone())
        } else if unique_within_conn {
            let base = format!("{} ({connection})", tab.saved.title);
            let token_name = if used_names.insert(base.to_ascii_lowercase()) {
                base
            } else {
                let mut n = 2usize;
                loop {
                    let next = format!("{} ({connection} {n})", tab.saved.title);
                    if used_names.insert(next.to_ascii_lowercase()) {
                        break next;
                    }
                    n += 1;
                }
            };
            // Connection name is already shown in `detail`, so keep the popup
            // label clean without repeating `(connection)`.
            (tab.saved.title.clone(), token_name)
        } else {
            let count = seen_ordinals.entry(conn_key).or_default();
            loop {
                *count += 1;
                let (label_candidate, token_candidate) = if same_connection {
                    let numbered = format!("{} ({})", tab.saved.title, *count);
                    (numbered.clone(), numbered)
                } else {
                    (
                        format!("{} ({})", tab.saved.title, *count),
                        format!("{} ({connection} {})", tab.saved.title, *count),
                    )
                };
                let label_key = (label_candidate.to_ascii_lowercase(), tab.saved.profile);
                if !used_names.contains(&token_candidate.to_ascii_lowercase())
                    && !used_labels.contains(&label_key)
                {
                    used_names.insert(token_candidate.to_ascii_lowercase());
                    used_labels.insert(label_key);
                    break (label_candidate, token_candidate);
                }
            }
        };
        let detail = if same_connection {
            String::new()
        } else {
            connection.to_owned()
        };
        entries.push(TabMentionEntry {
            tab_id: tab.saved.id,
            title: tab.saved.title.clone(),
            label,
            token_name,
            detail,
            same_connection,
        });
    }
    entries
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ScopeFilter {
    All,
    Table,
    Dbt,
    Tab,
}

fn strip_ascii_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() >= prefix.len()
        && text.is_char_boundary(prefix.len())
        && text[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&text[prefix.len()..])
    } else {
        None
    }
}

fn parse_scope_prefix(raw: &str) -> (ScopeFilter, &str) {
    if let Some(rest) = strip_ascii_prefix(raw, "dbt:") {
        (ScopeFilter::Dbt, rest)
    } else if let Some(rest) = strip_ascii_prefix(raw, "tab:") {
        (ScopeFilter::Tab, rest)
    } else if let Some(rest) = strip_ascii_prefix(raw, "table:") {
        (ScopeFilter::Table, rest)
    } else {
        (ScopeFilter::All, raw)
    }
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

/// Resolves the connection profile owned by `thread_id` without leaking an
/// unrelated active tab's connection into attached-unconnected or detached
/// conversations.
fn active_conversation_profile<'a>(qrow: &'a Qrow, thread_id: Option<&str>) -> Option<&'a Profile> {
    let profile_id = match thread_id {
        Some(thread) => {
            if let Some(index) = qrow.thread_tab_index(thread) {
                qrow.tabs[index].saved.profile?
            } else {
                qrow.assistant.conversation(thread)?.detached_profile?
            }
        }
        None => qrow.active_profile()?,
    };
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
    let (scope, raw_needle) = parse_scope_prefix(query);
    let needle = raw_needle.to_ascii_lowercase();

    let mut tab_ranked: Vec<(u8, u8, String, ComposerMention)> = Vec::new();
    let mut table_ranked: Vec<(u8, u8, String, ComposerMention)> = Vec::new();
    let profile = active_conversation_profile(qrow, thread_id);
    // Use the per-profile cached O(1) dbt lookup (which also preserves
    // PostgreSQL exact case), and skip dbt lookups completely for bare `@`.
    let dbt_lookup = (!needle.is_empty())
        .then(|| profile.and_then(|profile| qrow.dbt_lookup(profile.id)))
        .flatten();

    // 1. Open query tabs (current connection first, then other connections) so
    // query references stay immediately reachable without being buried under
    // large catalogs.
    if matches!(scope, ScopeFilter::All | ScopeFilter::Tab) {
        for entry in tab_mention_entries(qrow, profile) {
            let Some(score) = match_score(&needle, &entry.label, &entry.detail)
                .or_else(|| match_score(&needle, &entry.token_name, &entry.detail))
            else {
                continue;
            };
            let group = if entry.same_connection { 0 } else { 1 };
            tab_ranked.push((
                score,
                group,
                entry.token_name.to_ascii_lowercase(),
                ComposerMention {
                    token: format_tab_token(&entry.token_name),
                    label: entry.label,
                    detail: entry.detail,
                    kind: MentionKind::Tab {
                        tab_id: entry.tab_id,
                        title: entry.title,
                    },
                },
            ));
        }
    }

    // 2. Cached catalog tables and views on the conversation's connection.
    // dbt metadata is attached automatically on resolve (and searchable by dbt
    // model name via the cached O(1) lookup) instead of duplicating every table.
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
            for relation_name in relations.keys() {
                let qualified = format!("{schema_name}.{relation_name}");
                let Some(score) = match_score(&needle, relation_name, &qualified).or_else(|| {
                    let name = dbt_lookup
                        .as_ref()?
                        .entry_name(schema_name, relation_name)?;
                    match_score(&needle, name, &qualified)
                }) else {
                    continue;
                };
                table_ranked.push((
                    score,
                    2,
                    qualified.to_ascii_lowercase(),
                    ComposerMention {
                        token: format_table_token(schema_name, relation_name),
                        label: qualified,
                        detail: String::new(),
                        kind: MentionKind::Table {
                            schema: schema_name.clone(),
                            relation: relation_name.clone(),
                        },
                    },
                ));
            }
        }
    }

    // Reserve up to half the slots for matching open tabs so large catalogs
    // never push matching query tabs out of the list, then let any remaining
    // tabs and tables compete fairly by match score for the rest of the cap.
    tab_ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let reserved_tabs = tab_ranked.len().min(MAX_MENTION_CANDIDATES / 2);
    let mut overflow = tab_ranked.split_off(reserved_tabs);
    overflow.extend(table_ranked);
    overflow.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    overflow.truncate(MAX_MENTION_CANDIDATES.saturating_sub(tab_ranked.len()));

    let mut ranked = tab_ranked;
    ranked.extend(overflow);
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    ranked.into_iter().map(|(_, _, _, item)| item).collect()
}

/// One parsed `@...` token span in message text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ParsedSpan {
    pub range: Range<usize>,
    pub raw_token: String,
    token: ParsedToken,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ParsedToken {
    Dbt(String),
    Tab(String),
    Table(String),
}

/// Display metadata for one inline `@` reference rendered inside a sent user
/// message bubble.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RenderedMention {
    /// Original raw `@...` token preserved on text/markdown selection copy.
    pub raw_token: String,
    pub icon: AssetIconName,
    pub label: String,
    pub detail: Option<String>,
    pub accessible_label: String,
}

/// Resolved inline `@` references for a single transcript entry, keyed by their
/// exact UTF-8 byte range in `entry.shown_text()`, plus a stable parser
/// revision so `TextViewState` reparses only when resolved metadata changes.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct RenderedMentions {
    pub spans: Vec<(Range<usize>, RenderedMention)>,
    pub revision: u64,
}

/// Whether `ch` may immediately precede `@` to start a mention token.
fn is_allowed_before_mention(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | ',' | ';' | '*' | '~')
}

pub(super) fn parse_inline_mentions(text: &str) -> Vec<ParsedSpan> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        let prev = if i > 0 {
            text[..i].chars().next_back()
        } else {
            None
        };
        if !prev.is_none_or(is_allowed_before_mention) {
            i += 1;
            continue;
        }
        let start = i + 1;
        if start >= bytes.len() {
            break;
        }
        let rest = &text[start..];
        let (scope, after_prefix) = parse_scope_prefix(rest);
        let (raw_value, consumed_after_prefix, trimmed_end_offset) =
            if after_prefix.starts_with('"') {
                if let Some((value, consumed, valid)) = scan_quoted_segment(after_prefix) {
                    if valid {
                        (value, consumed, consumed)
                    } else {
                        // Skip past the rejected quoted span so inner `@...` text
                        // is never re-parsed as a separate mention.
                        let prefix_len = rest.len() - after_prefix.len();
                        i = start + prefix_len + consumed;
                        continue;
                    }
                } else {
                    i = start;
                    continue;
                }
            } else {
                let end_idx = after_prefix
                    .char_indices()
                    .find(|&(_, ch)| is_mention_terminator(ch))
                    .map_or(after_prefix.len(), |(idx, _)| idx);
                // Strip trailing sentence punctuation and closing Markdown
                // emphasis delimiters (`**`, `~~`, `:`, `.`, or single `~`
                // when opened with an unescaped `~`) without stripping literal `~`.
                let value = trim_unquoted_mention_tail(
                    &after_prefix[..end_idx],
                    opened_with_unescaped_tilde(&text[..i]),
                );
                (value.to_owned(), end_idx, value.len())
            };
        let prefix_len = rest.len() - after_prefix.len();
        if !raw_value.is_empty() {
            let raw_end = start + prefix_len + trimmed_end_offset;
            let raw_token = text[i..raw_end].to_owned();
            let token = match scope {
                ScopeFilter::Dbt => ParsedToken::Dbt(raw_value),
                ScopeFilter::Tab => ParsedToken::Tab(raw_value),
                ScopeFilter::All | ScopeFilter::Table => ParsedToken::Table(raw_value),
            };
            out.push(ParsedSpan {
                range: i..raw_end,
                raw_token,
                token,
            });
        }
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

fn resolve_table_name<'a>(
    catalog: &'a crate::catalog::Catalog,
    settings: &crate::model::CatalogSettings,
    default_schema: &str,
    raw: &str,
) -> Option<(&'a str, &'a str, &'a crate::catalog::Relation)> {
    // Try every dot split so dotted schema names (e.g. `catalog.schema.table`)
    // resolve unambiguously against the cached catalog.
    for (dot, _) in raw.match_indices('.') {
        let schema = &raw[..dot];
        let relation = &raw[dot + 1..];
        if !schema.is_empty()
            && !relation.is_empty()
            && let Some(found) = find_visible_relation(catalog, settings, schema, relation)
        {
            return Some(found);
        }
    }
    find_visible_relation(catalog, settings, default_schema, raw)
}

fn fnv1a_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn fnv1a_str(hash: u64, value: &str) -> u64 {
    fnv1a_bytes(fnv1a_bytes(hash, value.as_bytes()), &[0xff])
}

fn rendered_from_recorded(
    qrow: &Qrow,
    current_profile_id: Option<Uuid>,
    mention: &ComposerMention,
    parsed_tab_raw: Option<&str>,
) -> RenderedMention {
    let (icon, label, detail) = match &mention.kind {
        MentionKind::Table { schema, relation } => {
            (AssetIconName::Table2, format!("{schema}.{relation}"), None)
        }
        MentionKind::DbtModel { name, .. } => (AssetIconName::Layers, name.clone(), None),
        MentionKind::Tab { tab_id, title } => {
            let mut label = if !mention.label.is_empty() {
                mention.label.clone()
            } else {
                title.clone()
            };
            let detail = if !mention.detail.is_empty() {
                Some(mention.detail.clone())
            } else if let Some(tab) = qrow.tabs.iter().find(|tab| tab.saved.id == *tab_id) {
                let same_conn =
                    current_profile_id.is_some() && tab.saved.profile == current_profile_id;
                if same_conn {
                    None
                } else {
                    let connection = tab
                        .saved
                        .profile
                        .and_then(|id| qrow.profiles.iter().find(|profile| profile.id == id))
                        .map_or("No connection", |profile| profile.name.as_str());
                    Some(connection.to_owned())
                }
            } else if let Some(raw) = parsed_tab_raw
                && let Some(suffix) = raw.strip_prefix(title.as_str())
                && let Some(inner) = suffix
                    .strip_prefix(" (")
                    .and_then(|rest| rest.strip_suffix(')'))
                && !inner.is_empty()
            {
                if inner.chars().all(|ch| ch.is_ascii_digit()) {
                    label = raw.to_owned();
                    None
                } else {
                    Some(inner.to_owned())
                }
            } else {
                None
            };
            (AssetIconName::FileCode, label, detail)
        }
    };
    let accessible_label = match &detail {
        Some(detail) => format!("{label} · {detail}"),
        None => label.clone(),
    };
    RenderedMention {
        raw_token: mention.token.clone(),
        icon,
        label,
        detail,
        accessible_label,
    }
}

/// Resolves display metadata for `@` references inside a sent user message so
/// the transcript can render them as inline chips while leaving plain prose
/// (such as `@username`, unresolved references, or text inside code spans)
/// untouched.
pub(super) fn resolve_rendered_mentions(
    qrow: &Qrow,
    thread_id: Option<&str>,
    entry: &TranscriptEntry,
) -> RenderedMentions {
    let text = entry.shown_text();
    if !text.contains('@') {
        return RenderedMentions::default();
    }

    let profile = active_conversation_profile(qrow, thread_id);
    let current_profile_id = profile.map(|profile| profile.id);
    let catalog = profile
        .filter(|profile| profile.catalog.browses())
        .and_then(|profile| qrow.catalog.catalog(profile.id));
    let catalog_settings =
        profile.map(|profile| crate::model::effective_catalog(profile, &qrow.shared_catalogs));
    let dbt_project = profile.and_then(|profile| {
        let state = profile.dbt.as_ref().and(qrow.dbt.state(profile.id))?;
        qrow.dbt_project(profile, Some(state))
    });
    let mut tab_entries: Option<Vec<TabMentionEntry>> = None;

    let parsed_spans = parse_inline_mentions(text);
    if parsed_spans.is_empty() {
        return RenderedMentions::default();
    }

    let mut spans: Vec<(Range<usize>, RenderedMention)> = Vec::new();
    // Drive rendering from the exact same `parse_inline_mentions` spans as the
    // send path so chips never misrepresent what context the assistant received,
    // and carry exact source byte ranges so duplicate or decoded spellings
    // never collide across occurrences.
    for span in parsed_spans {
        let resolved = if let Some(mention) = entry
            .mentions()
            .iter()
            .rfind(|mention| mention.token == span.raw_token)
        {
            let parsed_tab_raw = match &span.token {
                ParsedToken::Tab(raw) => Some(raw.as_str()),
                _ => None,
            };
            Some(rendered_from_recorded(
                qrow,
                current_profile_id,
                mention,
                parsed_tab_raw,
            ))
        } else {
            let resolved = match span.token {
                ParsedToken::Tab(raw) => {
                    let entries =
                        tab_entries.get_or_insert_with(|| tab_mention_entries(qrow, profile));
                    let mut matches = entries
                        .iter()
                        .filter(|entry| entry.token_name.eq_ignore_ascii_case(&raw));
                    match (matches.next(), matches.next()) {
                        (Some(found), None) => Some((
                            AssetIconName::FileCode,
                            found.label.clone(),
                            (!found.detail.is_empty()).then(|| found.detail.clone()),
                        )),
                        _ => None,
                    }
                }
                ParsedToken::Dbt(raw) => dbt_project.as_ref().and_then(|project| {
                    let pos = project.resolve(&raw).ok()?;
                    let entry = project.index.entry(pos);
                    Some((AssetIconName::Layers, entry.name.to_string(), None))
                }),
                ParsedToken::Table(raw) => catalog.and_then(|catalog| {
                    let settings = catalog_settings.as_ref()?;
                    let default_schema = profile.map_or("", Profile::default_schema);
                    resolve_table_name(catalog, settings, default_schema, &raw)
                        .map(|(s, r, _)| (AssetIconName::Table2, format!("{s}.{r}"), None))
                }),
            };
            resolved.map(|(icon, label, detail)| {
                let accessible_label = match &detail {
                    Some(detail) => format!("{label} · {detail}"),
                    None => label.clone(),
                };
                RenderedMention {
                    raw_token: span.raw_token,
                    icon,
                    label,
                    detail,
                    accessible_label,
                }
            })
        };

        if let Some(rendered) = resolved {
            spans.push((span.range, rendered));
        }
    }

    if spans.is_empty() {
        return RenderedMentions::default();
    }

    let mut hash: u64 = 0xcbf29ce484222325;
    for (range, item) in &spans {
        let icon_tag = match item.icon {
            AssetIconName::Table2 => b't',
            AssetIconName::Layers => b'd',
            AssetIconName::FileCode => b'q',
            _ => b'o',
        };
        hash = fnv1a_bytes(hash, &(range.start as u64).to_le_bytes());
        hash = fnv1a_bytes(hash, &(range.end as u64).to_le_bytes());
        hash = fnv1a_str(hash, &item.raw_token);
        hash = fnv1a_bytes(hash, &[icon_tag]);
        hash = fnv1a_str(hash, &item.label);
        if let Some(detail) = &item.detail {
            hash = fnv1a_str(hash, detail);
        }
    }

    RenderedMentions {
        spans,
        revision: hash | 1,
    }
}

/// Resolves mentions present in `message_text` (from recorded popup picks and
/// any manually typed `@...` tokens) into a bounded [`MentionedContext`].
///
/// When `profile_override` is `Some(opt_id)`, catalog and dbt mentions resolve
/// against `opt_id` instead of looking up the conversation's tab profile (so a
/// detached conversation with no saved profile never silently resolves catalog
/// items from an unrelated active workspace connection).
pub(super) fn resolve_mentions(
    qrow: &Qrow,
    thread_id: Option<&str>,
    profile_override: Option<Option<Uuid>>,
    message_text: &str,
    recorded: &[ComposerMention],
    cx: &App,
) -> Option<MentionedContext> {
    let parsed_spans = parse_inline_mentions(message_text);
    if parsed_spans.is_empty() {
        return None;
    }

    let mut kinds: Vec<MentionKind> = Vec::new();
    let mut seen: std::collections::HashSet<MentionKind> = std::collections::HashSet::new();
    let mut covered = vec![false; parsed_spans.len()];

    // Match recorded popup picks strictly against exact parsed token spans so
    // edited tokens (e.g. `@tab:Sales` -> `@tab:Salesforce`) never match and
    // duplicate-titled tabs never get double-resolved by title.
    for (span_idx, span) in parsed_spans.iter().enumerate() {
        if let Some(mention) = recorded
            .iter()
            .rfind(|mention| mention.token == span.raw_token)
        {
            covered[span_idx] = true;
            if seen.insert(mention.kind.clone()) {
                kinds.push(mention.kind.clone());
            }
        }
    }

    let profile = match profile_override {
        Some(id) => id.and_then(|id| qrow.profiles.iter().find(|profile| profile.id == id)),
        None => active_conversation_profile(qrow, thread_id),
    };
    let catalog = profile
        .filter(|profile| profile.catalog.browses())
        .and_then(|profile| qrow.catalog.catalog(profile.id));
    let catalog_settings =
        profile.map(|profile| crate::model::effective_catalog(profile, &qrow.shared_catalogs));
    let dbt_project = profile.and_then(|profile| {
        let state = profile.dbt.as_ref().and(qrow.dbt.state(profile.id))?;
        qrow.dbt_project(profile, Some(state))
    });
    let dbt_lookup = profile.and_then(|profile| qrow.dbt_lookup(profile.id));

    // Resolve uncovered manually typed `@...` tokens.
    for (span_idx, span) in parsed_spans.into_iter().enumerate() {
        if covered[span_idx] {
            continue;
        }
        let resolved = match span.token {
            ParsedToken::Table(raw) => catalog.and_then(|catalog| {
                let settings = catalog_settings.as_ref()?;
                let default_schema = profile.map_or("", Profile::default_schema);
                resolve_table_name(catalog, settings, default_schema, &raw).map(|(s, r, _)| {
                    MentionKind::Table {
                        schema: s.to_owned(),
                        relation: r.to_owned(),
                    }
                })
            }),
            ParsedToken::Dbt(raw) => dbt_project.as_ref().and_then(|project| {
                let pos = project.resolve(&raw).ok()?;
                let entry = project.index.entry(pos);
                Some(MentionKind::DbtModel {
                    unique_id: entry.unique_id.to_string(),
                    name: entry.name.to_string(),
                })
            }),
            ParsedToken::Tab(raw) => {
                // Match against all open query tabs (within and across connections)
                // using the same human-readable token names as the popup.
                let entries = tab_mention_entries(qrow, profile);
                let mut matches = entries
                    .into_iter()
                    .filter(|entry| entry.token_name.eq_ignore_ascii_case(&raw));
                match (matches.next(), matches.next()) {
                    (Some(entry), None) => Some(MentionKind::Tab {
                        tab_id: entry.tab_id,
                        title: entry.title,
                    }),
                    _ => None,
                }
            }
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
    let mut seen_dbt_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let build_dbt_model =
        |project: &crate::assistant::dbt::Project<'_>, pos: u32| -> MentionedDbtModel {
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
            MentionedDbtModel {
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
            }
        };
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
                let dbt_pos = dbt_lookup
                    .as_ref()
                    .and_then(|lookup| lookup.entry_index(schema_name, relation_name));
                let dbt_model = dbt_pos.and_then(|pos| {
                    let project = dbt_project.as_ref()?;
                    let unique_id = project.index.entry(pos).unique_id.to_string();
                    if seen_dbt_ids.insert(unique_id.clone()) {
                        context.dbt_models.push(build_dbt_model(project, pos));
                    }
                    Some(unique_id)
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
                if seen_dbt_ids.insert(unique_id) {
                    context.dbt_models.push(build_dbt_model(project, pos));
                }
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
    use crate::catalog::{Catalog, Relation, Schema};
    use crate::model::CatalogSettings;
    use std::sync::Arc;

    #[::core::prelude::v1::test]
    fn active_mention_query_detects_tokens_extends_mid_token_and_ignores_emails() {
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
        // Trailing space or terminator punctuation closes the active mention.
        assert_eq!(active_mention_query("@public.orders ", 15), None);
        assert_eq!(active_mention_query("@public.orders?", 15), None);
        // Email address does not trigger a mention popup.
        assert_eq!(active_mention_query("user@example.com", 16), None);
        // Mid-token caret filters by prefix up to caret but replaces the whole token.
        assert_eq!(
            active_mention_query("Join @public.ord_tail with users", 16),
            Some(ActiveMention {
                range: 5..21,
                query: "public.ord".into(),
            })
        );
        // Caret right before a quoted title replaces the whole quoted token.
        assert_eq!(
            active_mention_query("Check @tab:\"Old Title\" next", 11),
            Some(ActiveMention {
                range: 6..22,
                query: "tab:".into(),
            })
        );
    }

    #[::core::prelude::v1::test]
    fn parse_inline_mentions_handles_case_insensitive_prefixes_and_boundaries() {
        let sample = "Compare @table:public.orders with @DBT:mart_orders and @TAB:\"Monthly Sales\" (not a@b.com).";
        let parsed = parse_inline_mentions(sample);
        assert_eq!(
            parsed,
            vec![
                ParsedSpan {
                    range: 8..28,
                    raw_token: "@table:public.orders".into(),
                    token: ParsedToken::Table("public.orders".into()),
                },
                ParsedSpan {
                    range: 34..50,
                    raw_token: "@DBT:mart_orders".into(),
                    token: ParsedToken::Dbt("mart_orders".into()),
                },
                ParsedSpan {
                    range: 55..75,
                    raw_token: "@TAB:\"Monthly Sales\"".into(),
                    token: ParsedToken::Tab("Monthly Sales".into()),
                },
            ]
        );
        for span in &parsed {
            assert_eq!(&sample[span.range.clone()], span.raw_token);
        }
        // Edited token `@tab:Salesforce` does not produce raw_token `@tab:Sales`.
        let edited = parse_inline_mentions("Check @tab:Salesforce and contact@public.analytics.io");
        assert_eq!(edited.len(), 1);
        assert_eq!(edited[0].raw_token, "@tab:Salesforce");
        // Quoted token with trailing non-terminator suffix is rejected and its
        // inner text is skipped instead of exposing an embedded mention.
        assert!(parse_inline_mentions("Check @tab:\"Monthly @tab:Other\"suffix").is_empty());
        // Sentence-ending period after a closing quote stays valid.
        assert_eq!(
            parse_inline_mentions("Check @tab:\"Monthly Sales\"."),
            vec![ParsedSpan {
                range: 6..26,
                raw_token: "@tab:\"Monthly Sales\"".into(),
                token: ParsedToken::Tab("Monthly Sales".into()),
            }]
        );
        // Special terminator characters in tab names round-trip via quoting.
        let token = format_tab_token("Sales?");
        assert_eq!(token, "@tab:\"Sales?\"");
        assert_eq!(
            parse_inline_mentions(&format!("Check {token} please")),
            vec![ParsedSpan {
                range: 6..19,
                raw_token: "@tab:\"Sales?\"".into(),
                token: ParsedToken::Tab("Sales?".into()),
            }]
        );
        // Quoted tokens must not span newlines, and inner `@...` text inside a
        // rejected multiline quote (before or after the newline) must not be
        // re-scanned as a separate mention.
        assert!(parse_inline_mentions("Check @tab:\"Line1\nLine2\" please").is_empty());
        assert!(parse_inline_mentions("Check @tab:\"Draft @public.orders\ncontinued\"").is_empty());
        assert!(parse_inline_mentions("Check @tab:\"Draft\nsee @public.orders\"").is_empty());
        // Literal punctuation like `~` (mid-token or single trailing `~`) stays
        // intact, while trailing Markdown emphasis (`**`, `~~`) and colons
        // (`**See @public.orders**`, `**@tab:Orders**:`) resolve cleanly.
        assert_eq!(
            parse_inline_mentions(
                "Check @tab:Orders~Archive, @tab:Orders~, ~@tab:Orders~, **See @public.orders**, **@tab:Orders**:, and ~~@public.orders~~."
            ),
            vec![
                ParsedSpan {
                    range: 6..25,
                    raw_token: "@tab:Orders~Archive".into(),
                    token: ParsedToken::Tab("Orders~Archive".into()),
                },
                ParsedSpan {
                    range: 27..39,
                    raw_token: "@tab:Orders~".into(),
                    token: ParsedToken::Tab("Orders~".into()),
                },
                ParsedSpan {
                    range: 42..53,
                    raw_token: "@tab:Orders".into(),
                    token: ParsedToken::Tab("Orders".into()),
                },
                ParsedSpan {
                    range: 62..76,
                    raw_token: "@public.orders".into(),
                    token: ParsedToken::Table("public.orders".into()),
                },
                ParsedSpan {
                    range: 82..93,
                    raw_token: "@tab:Orders".into(),
                    token: ParsedToken::Tab("Orders".into()),
                },
                ParsedSpan {
                    range: 104..118,
                    raw_token: "@public.orders".into(),
                    token: ParsedToken::Table("public.orders".into()),
                },
            ]
        );
        // Active mention autocomplete preserves closing `**`, keeps the scope
        // prefix colon inside the replacement range (`@|tab:`), and never eats
        // subsequent lines of an invalid/multiline quote.
        let bold_draft = "**@tab:Ord**";
        assert_eq!(
            active_mention_query(bold_draft, 10),
            Some(ActiveMention {
                range: 2..10,
                query: "tab:Ord".into(),
            })
        );
        let scope_draft = "@tab:";
        assert_eq!(
            active_mention_query(scope_draft, 1),
            Some(ActiveMention {
                range: 0..5,
                query: "".into(),
            })
        );
        let multiline_draft = "@tab:\"Draft\nKeep this line\"";
        assert_eq!(
            active_mention_query(multiline_draft, 5),
            Some(ActiveMention {
                range: 0..5,
                query: "tab:".into(),
            })
        );
        // Exact source-to-decoded mapping never shifts onto an earlier escaped
        // mention or drops mentions followed by a colon after HTML entities.
        let map_one_opts =
            |src: &str, raw: &str, norm: &str, escaped: bool, target: Range<usize>| {
                gpui_kit::component::text::MarkdownParseContext::map_markdown_source_ranges(
                    src,
                    raw,
                    norm,
                    escaped,
                    std::slice::from_ref(&target),
                )
                .into_iter()
                .next()
                .flatten()
            };
        let map_one =
            |src: &str, dec: &str, target: Range<usize>| map_one_opts(src, dec, dec, false, target);
        let escaped_src = r"\@tab:Orders and @tab:Orders";
        let escaped_dec = "@tab:Orders and @tab:Orders";
        assert_eq!(map_one(escaped_src, escaped_dec, 17..28), Some(16..27));
        let entity_src = "See &amp; @tab:Orders:";
        let entity_dec = "See & @tab:Orders:";
        assert_eq!(map_one(entity_src, entity_dec, 10..21), Some(6..17));
        let quote_src = r#"Compare @tab:"Sales" yesterday" with @tab:"Sales\" yesterday""#;
        let quote_dec = r#"Compare @tab:"Sales" yesterday" with @tab:"Sales" yesterday""#;
        assert_eq!(
            gpui_kit::component::text::MarkdownParseContext::map_markdown_source_ranges(
                quote_src,
                quote_dec,
                quote_dec,
                false,
                &[8..20, 37..61],
            ),
            vec![Some(8..20), Some(37..60)]
        );
        // Indented list continuations, blockquote markers, deeply nested list
        // + blockquote continuations, `&amp;amp;`, and two-scalar entities all
        // synchronize in one linear pass without entity guessing.
        let list_src = "See this\n  @tab:Orders";
        let list_dec = "See this\n@tab:Orders";
        assert_eq!(map_one(list_src, list_dec, 11..22), Some(9..20));
        let bq_src = "See this\n> @tab:Orders";
        let bq_dec = "See this\n@tab:Orders";
        assert_eq!(map_one(bq_src, bq_dec, 11..22), Some(9..20));
        let nested_bq_src = "See this\n      > @tab:Orders";
        let nested_bq_dec = "See this\n@tab:Orders";
        assert_eq!(map_one(nested_bq_src, nested_bq_dec, 17..28), Some(9..20));
        let trailing_ws_src = "See this \n  @tab:Orders";
        let trailing_ws_raw = "See this\n@tab:Orders";
        let trailing_ws_norm = "See this @tab:Orders";
        assert_eq!(
            map_one_opts(
                trailing_ws_src,
                trailing_ws_raw,
                trailing_ws_norm,
                false,
                12..23
            ),
            Some(9..20)
        );
        let nested_entity_src = "See &amp;amp; @tab:Orders";
        let nested_entity_dec = "See &amp; @tab:Orders";
        assert_eq!(
            map_one(nested_entity_src, nested_entity_dec, 14..25),
            Some(10..21)
        );
        // Long two-scalar entity runs (`&NotEqualTilde;` x 181) map deterministically.
        let two_scalar_src = format!("{} @tab:Orders", "&NotEqualTilde;".repeat(181));
        let two_scalar_dec = format!("{} @tab:Orders", "\u{2242}\u{0338}".repeat(181));
        let two_scalar_start = two_scalar_src.len() - 11;
        assert_eq!(
            map_one(
                &two_scalar_src,
                &two_scalar_dec,
                two_scalar_start..two_scalar_src.len()
            ),
            Some(906..917)
        );
        // Entity-encoded lookalike never steals a chip from the literal mention.
        let lookalike_src = format!(
            "{}&#32;&#64;&#116;&#97;&#98;&#58;&#79;&#114;&#100;&#101;&#114;&#115; @tab:Orders",
            "&fjlig;".repeat(12)
        );
        let lookalike_dec = format!("{} @tab:Orders @tab:Orders", "fj".repeat(12));
        let lookalike_start = lookalike_src.len() - 11;
        assert_eq!(
            map_one(
                &lookalike_src,
                &lookalike_dec,
                lookalike_start..lookalike_src.len()
            ),
            Some(37..48)
        );
        // Large bare `&` run + 1,000 mentions maps in one linear O(N + M) pass.
        let mut torture_src = format!("&amp; {}{}", "a".repeat(4_100), "&".repeat(45_000));
        let mut torture_dec = format!("& {}{}", "a".repeat(4_100), "&".repeat(45_000));
        let mut torture_targets = Vec::with_capacity(1_000);
        let mut expected_ranges = Vec::with_capacity(1_000);
        for _ in 0..1_000 {
            torture_src.push(' ');
            let s_start = torture_src.len();
            torture_src.push_str("@tab:Orders");
            torture_targets.push(s_start..torture_src.len());
            torture_dec.push(' ');
            let d_start = torture_dec.len();
            torture_dec.push_str("@tab:Orders");
            expected_ranges.push(Some(d_start..torture_dec.len()));
        }
        assert_eq!(
            gpui_kit::component::text::MarkdownParseContext::map_markdown_source_ranges(
                &torture_src,
                &torture_dec,
                &torture_dec,
                false,
                &torture_targets,
            ),
            expected_ranges
        );
        // Large entity runs (3,000 `&amp;`) and long ordinary prose (5,000+ chars
        // after an entity) map linearly without stack overflow or dropping chips.
        let many_src = format!("{} @tab:Orders", "&amp;".repeat(3_000));
        let many_dec = format!("{} @tab:Orders", "&".repeat(3_000));
        let many_start = many_src.len() - 11;
        assert_eq!(
            map_one(&many_src, &many_dec, many_start..many_src.len()),
            Some(3_001..3_012)
        );
        let long_prose_src = format!("&amp;{} @tab:Orders", "a".repeat(5_000));
        let long_prose_dec = format!("&{} @tab:Orders", "a".repeat(5_000));
        let long_start = long_prose_src.len() - 11;
        assert_eq!(
            map_one(
                &long_prose_src,
                &long_prose_dec,
                long_start..long_prose_src.len()
            ),
            Some(5_002..5_013)
        );
        let bq_gt_src = "See this\n> &gt; @tab:Orders";
        let bq_gt_dec = "See this\n> @tab:Orders";
        assert_eq!(map_one(bq_gt_src, bq_gt_dec, 16..27), Some(11..22));
        // Leading already-escaped punctuation (`\&amp; &lt; @tab:Orders` and
        // `\\&amp; @tab:Orders`) where `markdown-rs` starts `Node::Text` after `\`.
        assert_eq!(
            map_one_opts(
                "&amp; &lt; @tab:Orders",
                "&amp; < @tab:Orders",
                "&amp; < @tab:Orders",
                true,
                11..22
            ),
            Some(8..19)
        );
        assert_eq!(
            map_one_opts(
                r"\&amp; @tab:Orders",
                r"\& @tab:Orders",
                r"\& @tab:Orders",
                true,
                7..18
            ),
            Some(3..14)
        );
        // Entity CR/LF combinations (`&#13;&#10;`, `&#13;\n`, and raw `\r` + `&#10;`).
        assert_eq!(
            map_one_opts(
                "a&#13;&#10;@tab:Orders",
                "a\r\n@tab:Orders",
                "a\n@tab:Orders",
                false,
                11..22
            ),
            Some(2..13)
        );
        assert_eq!(
            map_one_opts(
                "a&#13;\n  @tab:Orders",
                "a\r\n@tab:Orders",
                "a\n@tab:Orders",
                false,
                9..20
            ),
            Some(2..13)
        );
        let raw_cr_lf_src = "See @tab:Orders\r&#10; @tab:Orders";
        let raw_cr_lf_raw = "See @tab:Orders\r\n @tab:Orders";
        let raw_cr_lf_norm = "See @tab:Orders\n @tab:Orders";
        assert_eq!(
            gpui_kit::component::text::MarkdownParseContext::map_markdown_source_ranges(
                raw_cr_lf_src,
                raw_cr_lf_raw,
                raw_cr_lf_norm,
                false,
                &[4..15, raw_cr_lf_src.len() - 11..raw_cr_lf_src.len()],
            ),
            vec![Some(4..15), Some(17..28)]
        );
        // Long literal `>` runs on list+blockquote continuation lines (both 17
        // and 65,000 `>`s, including nested list+blockquote) map in O(N) time.
        let gt17_src = format!(
            "intro @tab:Orders\n     >     {}text @tab:Orders",
            ">".repeat(17)
        );
        let gt17_dec = format!("intro @tab:Orders\n{}text @tab:Orders", ">".repeat(17));
        assert_eq!(
            gpui_kit::component::text::MarkdownParseContext::map_markdown_source_ranges(
                &gt17_src,
                &gt17_dec,
                &gt17_dec,
                false,
                &[6..17, gt17_src.len() - 11..gt17_src.len()],
            ),
            vec![Some(6..17), Some(gt17_dec.len() - 11..gt17_dec.len())]
        );
        let gt65k_src = format!(
            "intro @tab:Orders\n     >   >     {} text @tab:Orders",
            ">".repeat(65_000)
        );
        let gt65k_dec = format!("intro @tab:Orders\n{} text @tab:Orders", ">".repeat(65_000));
        assert_eq!(
            gpui_kit::component::text::MarkdownParseContext::map_markdown_source_ranges(
                &gt65k_src,
                &gt65k_dec,
                &gt65k_dec,
                false,
                &[6..17, gt65k_src.len() - 11..gt65k_src.len()],
            ),
            vec![Some(6..17), Some(gt65k_dec.len() - 11..gt65k_dec.len())]
        );
        // Bare CR followed by literal `>` and `&#10;` (does NOT merge CRLF)
        // and flattened line breaks (`keeps_line_breaks = false`) with
        // consecutive `>`-starting continuation lines.
        let cr_gt_lf_src = "intro @tab:Orders\r>      >     >&#10; @tab:Orders";
        let cr_gt_lf_raw = "intro @tab:Orders\r>\n @tab:Orders";
        let cr_gt_lf_norm = "intro @tab:Orders\n>\n @tab:Orders";
        assert_eq!(
            gpui_kit::component::text::MarkdownParseContext::map_markdown_source_ranges(
                cr_gt_lf_src,
                cr_gt_lf_raw,
                cr_gt_lf_norm,
                false,
                &[6..17, cr_gt_lf_src.len() - 11..cr_gt_lf_src.len()],
            ),
            vec![
                Some(6..17),
                Some(cr_gt_lf_norm.len() - 11..cr_gt_lf_norm.len()),
            ]
        );
        let cr_gt_lf_flat_norm = "intro @tab:Orders >  @tab:Orders";
        assert_eq!(
            gpui_kit::component::text::MarkdownParseContext::map_markdown_source_ranges(
                cr_gt_lf_src,
                cr_gt_lf_raw,
                cr_gt_lf_flat_norm,
                false,
                &[6..17, cr_gt_lf_src.len() - 11..cr_gt_lf_src.len()],
            ),
            vec![
                Some(6..17),
                Some(cr_gt_lf_flat_norm.len() - 11..cr_gt_lf_flat_norm.len()),
            ]
        );
        let flat_gt_only_src = "intro @tab:Orders\n>      >     >\n>      >     > @tab:Orders";
        let flat_gt_only_raw = "intro @tab:Orders\n>\n> @tab:Orders";
        let flat_gt_only_norm = "intro @tab:Orders > > @tab:Orders";
        assert_eq!(
            gpui_kit::component::text::MarkdownParseContext::map_markdown_source_ranges(
                flat_gt_only_src,
                flat_gt_only_raw,
                flat_gt_only_norm,
                false,
                &[6..17, flat_gt_only_src.len() - 11..flat_gt_only_src.len()],
            ),
            vec![Some(6..17), Some(22..33)]
        );
        // Retained leading tab/space after blockquote `>` on a continuation line.
        let bq_tab_src = "x @tab:Orders\n>\t@tab:Orders";
        let bq_tab_dec = "x @tab:Orders\n\t@tab:Orders";
        assert_eq!(
            gpui_kit::component::text::MarkdownParseContext::map_markdown_source_ranges(
                bq_tab_src,
                bq_tab_dec,
                bq_tab_dec,
                false,
                &[2..13, bq_tab_src.len() - 11..bq_tab_src.len()],
            ),
            vec![Some(2..13), Some(15..26)]
        );
        let bq_nested_tab_src = "s\n>\t   >\t >\t&#13;\n>\t   >\t  @tab:Orders";
        let bq_nested_tab_raw = "s\n >\t\r\n@tab:Orders";
        let bq_nested_tab_norm = "s  >\t @tab:Orders";
        assert_eq!(
            gpui_kit::component::text::MarkdownParseContext::map_markdown_source_ranges(
                bq_nested_tab_src,
                bq_nested_tab_raw,
                bq_nested_tab_norm,
                false,
                std::slice::from_ref(&(bq_nested_tab_src.len() - 11..bq_nested_tab_src.len())),
            ),
            vec![Some(6..17)]
        );
        // Escaped opening tilde (`\~@tab:Orders~`) keeps the literal trailing `~`.
        assert_eq!(
            parse_inline_mentions(r"\~@tab:Orders~"),
            vec![ParsedSpan {
                range: 2..14,
                raw_token: "@tab:Orders~".into(),
                token: ParsedToken::Tab("Orders~".into()),
            }]
        );
        assert_eq!(
            active_mention_query(r"\~@tab:Orders~", 10),
            Some(ActiveMention {
                range: 2..14,
                query: "tab:Ord".into(),
            })
        );
    }

    #[::core::prelude::v1::test]
    fn stored_mention_preserves_tab_connection_detail() {
        let tab_id = Uuid::new_v4();
        let mention = ComposerMention {
            token: "@tab:\"Query 1 (spire (dev))\"".into(),
            label: "Query 1".into(),
            detail: "spire (dev)".into(),
            kind: MentionKind::Tab {
                tab_id,
                title: "Query 1".into(),
            },
        };
        let stored = mention.stored();
        assert_eq!(stored.detail.as_deref(), Some("spire (dev)"));
        let json = serde_json::to_string(&stored).expect("serialize stored mention");
        let restored_stored: StoredMention =
            serde_json::from_str(&json).expect("deserialize stored mention");
        let restored = ComposerMention::from_stored(restored_stored);
        assert_eq!(restored, mention);
    }

    #[::core::prelude::v1::test]
    fn resolve_table_name_supports_dotted_schemas_and_respects_visibility() {
        let mut catalog = Catalog::empty(Uuid::new_v4(), None);
        let mut relations = BTreeMap::new();
        relations.insert(
            "orders".into(),
            Arc::new(Relation {
                kind: RelationKind::Table,
                comment: None,
                fetched_at: None,
                error: None,
                error_member: None,
                error_id: None,
                columns: None,
            }),
        );
        catalog.schemas.insert(
            "prod.analytics".into(),
            Arc::new(Schema {
                relations: Some(relations.clone()),
                ..Schema::default()
            }),
        );
        catalog.schemas.insert(
            "secret".into(),
            Arc::new(Schema {
                relations: Some(relations),
                ..Schema::default()
            }),
        );
        let settings = CatalogSettings {
            exclude: vec!["secret".into()],
            ..CatalogSettings::default()
        };

        let found = resolve_table_name(&catalog, &settings, "", "prod.analytics.orders")
            .expect("dotted schema should resolve");
        assert_eq!(found.0, "prod.analytics");
        assert_eq!(found.1, "orders");
        assert!(resolve_table_name(&catalog, &settings, "", "secret.orders").is_none());
    }

    #[::core::prelude::v1::test]
    fn format_tokens_quote_titles_with_spaces_or_punctuation() {
        assert_eq!(format_tab_token("Query 1"), "@tab:\"Query 1\"");
        assert_eq!(
            format_tab_token("Query 1 (trino)"),
            "@tab:\"Query 1 (trino)\""
        );
        assert_eq!(format_tab_token("orders"), "@tab:orders");
        assert_eq!(format_tab_token("Sales?"), "@tab:\"Sales?\"");
        assert_eq!(format_table_token("public", "orders"), "@public.orders");
    }
}
