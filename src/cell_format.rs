//! Formatting and structure detection for individual query result cells.
//!
//! Used by the Cell Value Inspector drawer to present JSON, Spark/Trino/Postgres
//! nested types (`STRUCT`, `MAP`, `ARRAY`, `ROW`), and long text cleanly without
//! blocking the UI on oversized payloads.

/// Maximum raw byte length formatted automatically. Larger values stay in raw
/// mode so the inspector opens immediately.
pub const MAX_FORMAT_BYTES: usize = 1024 * 1024;

/// Maximum formatted byte length that receives tree-sitter syntax highlighting.
pub const MAX_HIGHLIGHT_BYTES: usize = 256 * 1024;

/// Indentation added at each nesting level when pretty-printing nested values.
const INDENT: &str = "  ";

/// Maximum nesting depth indented by the JSON and nested formatters.
const MAX_NESTING_DEPTH: usize = 64;

/// Maximum formatted output byte length before falling back to raw text so
/// deeply indented payloads cannot allocate excessive memory.
const MAX_FORMATTED_BYTES: usize = 4 * 1024 * 1024;

/// The structural kind detected for a cell value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectedFormat {
    Null,
    Json,
    Nested(NestedKind),
    PlainText,
}

impl DetectedFormat {
    /// Short human-readable label for the inspector format tag.
    pub fn label(self) -> &'static str {
        match self {
            Self::Null => "NULL",
            Self::Json => "JSON",
            Self::Nested(kind) => kind.label(),
            Self::PlainText => "Text",
        }
    }

    /// Whether the formatted text should receive JSON syntax highlighting.
    pub fn is_json(self) -> bool {
        matches!(self, Self::Json)
    }
}

/// Specific nested SQL collection/composite kind when known from the column type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NestedKind {
    Struct,
    Map,
    Array,
    Row,
    Nested,
}

impl NestedKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Struct => "Struct",
            Self::Map => "Map",
            Self::Array => "Array",
            Self::Row => "Row",
            Self::Nested => "Nested",
        }
    }
}

/// Prepared representations and metadata for one inspected cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormattedCell {
    pub format: DetectedFormat,
    /// Exact raw value (`""` for `NULL`).
    pub raw: String,
    /// Pretty-printed text when structured formatting applies and differs from
    /// or enhances `raw`.
    pub formatted: Option<String>,
    /// True when the raw value exceeded [`MAX_FORMAT_BYTES`] and structured
    /// formatting was skipped.
    pub formatting_skipped_for_size: bool,
    pub byte_len: usize,
    pub char_len: usize,
    pub raw_line_count: usize,
}

impl FormattedCell {
    /// Analyze and format `value` using optional SQL `data_type` hints.
    pub fn new(value: Option<&str>, data_type: &str) -> Self {
        let Some(raw) = value else {
            return Self {
                format: DetectedFormat::Null,
                raw: String::new(),
                formatted: None,
                formatting_skipped_for_size: false,
                byte_len: 0,
                char_len: 0,
                raw_line_count: 0,
            };
        };

        let byte_len = raw.len();
        let char_len = raw.chars().count();
        let raw_line_count = count_lines(raw);
        let type_hint = classify_type(data_type);

        if byte_len > MAX_FORMAT_BYTES {
            let format = match type_hint {
                TypeHint::Json => DetectedFormat::Json,
                TypeHint::Nested(kind) => DetectedFormat::Nested(kind),
                TypeHint::Other => DetectedFormat::PlainText,
            };
            return Self {
                format,
                raw: raw.to_owned(),
                formatted: None,
                formatting_skipped_for_size: true,
                byte_len,
                char_len,
                raw_line_count,
            };
        }

        let trimmed = raw.trim();

        // 1. Try strict JSON first when the column is JSON/nested or the value
        //    looks like a JSON object or array.
        let try_json = matches!(type_hint, TypeHint::Json | TypeHint::Nested(_))
            || starts_like_json_container(trimmed);
        if try_json && let Some(pretty) = pretty_json(trimmed, matches!(type_hint, TypeHint::Json))
        {
            return Self {
                format: DetectedFormat::Json,
                raw: raw.to_owned(),
                formatted: Some(pretty),
                formatting_skipped_for_size: false,
                byte_len,
                char_len,
                raw_line_count,
            };
        }

        // 2. Fallback to Spark / Hive / Trino / Postgres nested formatter.
        let nested_kind = match type_hint {
            TypeHint::Nested(kind) => Some(kind),
            TypeHint::Json | TypeHint::Other => looks_like_nested_literal(trimmed),
        };
        if let Some(kind) = nested_kind {
            let allow_kv = matches!(
                kind,
                NestedKind::Struct | NestedKind::Map | NestedKind::Nested
            );
            let pg_array_delim = if kind == NestedKind::Array && trimmed.starts_with('{') {
                let lower = data_type.trim().to_ascii_lowercase();
                if lower == "box[]" || lower == "_box" {
                    Some(';')
                } else {
                    Some(',')
                }
            } else {
                None
            };
            if let Some(pretty) = pretty_nested_inner(trimmed, allow_kv, pg_array_delim) {
                return Self {
                    format: DetectedFormat::Nested(kind),
                    raw: raw.to_owned(),
                    formatted: Some(pretty),
                    formatting_skipped_for_size: false,
                    byte_len,
                    char_len,
                    raw_line_count,
                };
            }
        }

        Self {
            format: DetectedFormat::PlainText,
            raw: raw.to_owned(),
            formatted: None,
            formatting_skipped_for_size: false,
            byte_len,
            char_len,
            raw_line_count,
        }
    }

    /// True when the cell is SQL `NULL`.
    pub fn is_null(&self) -> bool {
        self.format == DetectedFormat::Null
    }

    /// True when a structured formatted view is available.
    pub fn has_formatted(&self) -> bool {
        self.formatted.is_some()
    }

    /// Size facts for the inspector tags, such as `["4.2 KB", "128 lines"]`
    /// or `["18 B", "18 chars"]`. Empty for `NULL`.
    pub fn size_tags(&self, formatted_mode: bool) -> Vec<String> {
        if self.is_null() {
            return Vec::new();
        }
        let lines = if formatted_mode {
            self.formatted
                .as_deref()
                .map_or(self.raw_line_count, count_lines)
        } else {
            self.raw_line_count
        };
        let size = format_bytes(self.byte_len);
        let count = if lines > 1 {
            format!("{} lines", crate::logs::group_digits(lines))
        } else {
            format!(
                "{} {}",
                crate::logs::group_digits(self.char_len),
                if self.char_len == 1 { "char" } else { "chars" }
            )
        };
        vec![size, count]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TypeHint {
    Json,
    Nested(NestedKind),
    Other,
}

fn classify_type(data_type: &str) -> TypeHint {
    let lower = data_type.trim().to_ascii_lowercase();
    let base = lower
        .split(['(', '<', '['])
        .next()
        .unwrap_or_default()
        .trim();
    if lower.ends_with("[]") || base == "array" || (base.starts_with('_') && base.len() > 1) {
        return TypeHint::Nested(NestedKind::Array);
    }
    match base {
        "json" | "jsonb" => TypeHint::Json,
        "struct" => TypeHint::Nested(NestedKind::Struct),
        "map" => TypeHint::Nested(NestedKind::Map),
        "row" | "record" => TypeHint::Nested(NestedKind::Row),
        _ => TypeHint::Other,
    }
}

fn starts_like_json_container(trimmed: &str) -> bool {
    (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
}

fn pretty_json(trimmed: &str, allow_scalar: bool) -> Option<String> {
    if trimmed.is_empty() {
        return None;
    }
    // Validate strict RFC 8259 JSON without constructing a map that silently
    // deduplicates duplicate object keys.
    serde_json::from_str::<serde::de::IgnoredAny>(trimmed).ok()?;
    let is_container = matches!(trimmed.as_bytes().first(), Some(b'{' | b'['));
    if !allow_scalar && !is_container {
        return None;
    }
    format_valid_json(trimmed)
}

/// Format an already-validated JSON document while preserving exact key order,
/// duplicate object keys, and exact numeric literals.
///
/// Returns `None` if nesting exceeds [`MAX_NESTING_DEPTH`] or formatted output
/// would exceed [`MAX_FORMATTED_BYTES`].
fn format_valid_json(valid_json: &str) -> Option<String> {
    let mut out = String::with_capacity((valid_json.len() + valid_json.len() / 4).min(64 * 1024));
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut chars = valid_json.chars().peekable();

    while let Some(ch) = chars.next() {
        if out.len() > MAX_FORMATTED_BYTES {
            return None;
        }
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }

        match ch {
            '"' => {
                in_string = true;
                out.push(ch);
            }
            '{' | '[' => {
                let closing = matching_close(ch);
                let mut lookahead = chars.clone();
                while matches!(lookahead.peek(), Some(' ' | '\t' | '\n' | '\r')) {
                    lookahead.next();
                }
                if lookahead.peek() == Some(&closing) {
                    out.push(ch);
                    out.push(closing);
                    for next in chars.by_ref() {
                        if next == closing {
                            break;
                        }
                    }
                } else {
                    if depth >= MAX_NESTING_DEPTH {
                        return None;
                    }
                    depth += 1;
                    out.push(ch);
                    out.push('\n');
                    push_indent(&mut out, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                out.push('\n');
                push_indent(&mut out, depth);
                out.push(ch);
            }
            ',' => {
                out.push(',');
                out.push('\n');
                push_indent(&mut out, depth);
            }
            ':' => {
                out.push_str(": ");
            }
            ' ' | '\t' | '\n' | '\r' => {}
            _ => out.push(ch),
        }
    }

    (out.len() <= MAX_FORMATTED_BYTES).then_some(out)
}

/// Detect Spark/Postgres/Trino nested literals when the column type is generic
/// (e.g. `STRING` or `VARCHAR`). Requires balanced outer delimiters and at
/// least one structured delimiter inside so ordinary prose like `(note)` is not
/// misclassified.
fn looks_like_nested_literal(trimmed: &str) -> Option<NestedKind> {
    if trimmed.len() < 4 {
        return None;
    }
    let (open, close, kind) = match (trimmed.as_bytes().first()?, trimmed.as_bytes().last()?) {
        (b'{', b'}') => ('{', '}', NestedKind::Nested),
        (b'[', b']') => ('[', ']', NestedKind::Array),
        (b'(', b')') => ('(', ')', NestedKind::Row),
        _ => return None,
    };
    if !outer_delimiters_span_whole_value(trimmed, open, close) {
        return None;
    }
    // Require a clear structural cue (`=`, `->`, `:`, `,`, or nested brackets)
    // outside quoted strings so `(hello world)` stays PlainText.
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut at_token_start = true;
    let mut has_separator = false;
    let mut chars = trimmed.chars().peekable();
    let _ = chars.next(); // outer open
    while let Some(ch) = chars.next() {
        if chars.peek().is_none() {
            break; // outer close
        }
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                if q == '\'' && chars.peek() == Some(&'\'') {
                    let _ = chars.next();
                } else {
                    quote = None;
                    at_token_start = false;
                }
            }
            continue;
        }
        match ch {
            '"' => {
                quote = Some(ch);
                at_token_start = false;
            }
            '\'' if at_token_start => {
                quote = Some(ch);
                at_token_start = false;
            }
            '=' | ',' | '{' | '[' => {
                has_separator = true;
                break;
            }
            '-' if chars.peek() == Some(&'>') => {
                has_separator = true;
                break;
            }
            c if c.is_whitespace() || matches!(c, '(' | ')') => {
                at_token_start = true;
            }
            _ => {
                at_token_start = false;
            }
        }
    }
    has_separator.then_some(kind)
}

fn outer_delimiters_span_whole_value(trimmed: &str, open: char, close: char) -> bool {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut at_token_start = true;
    let mut iter = trimmed.char_indices().peekable();
    while let Some((_, ch)) = iter.next() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                if q == '\'' && matches!(iter.peek(), Some(&(_, '\''))) {
                    let _ = iter.next();
                } else {
                    quote = None;
                    at_token_start = false;
                }
            }
            continue;
        }
        match ch {
            '"' => {
                quote = Some(ch);
                at_token_start = false;
            }
            '\'' if at_token_start => {
                quote = Some(ch);
                at_token_start = false;
            }
            c if c == open => {
                depth += 1;
                at_token_start = true;
            }
            c if c == close => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
                at_token_start = false;
                if depth == 0 {
                    return iter.peek().is_none();
                }
            }
            ',' | '=' | '{' | '[' | '(' => {
                at_token_start = true;
            }
            '-' if matches!(iter.peek(), Some(&(_, '>'))) => {
                let _ = iter.next();
                at_token_start = true;
            }
            c if c.is_whitespace() => {
                at_token_start = true;
            }
            _ => {
                at_token_start = false;
            }
        }
    }
    false
}

/// Pretty-print Spark structs/maps/arrays (`{a=1, b=[2, 3]}`, `{k -> v}`),
/// Postgres arrays (`{{1,2},{3,4}}`), and Postgres/Trino composites
/// (`(foo,"bar,baz",123)`).
///
/// Returns `None` if delimiters are unbalanced, nesting exceeds the depth limit,
/// or formatted output exceeds the formatted size limit.
pub fn pretty_nested(input: &str) -> Option<String> {
    pretty_nested_inner(input, true, None)
}

fn pretty_nested_inner(
    input: &str,
    allow_kv: bool,
    pg_array_delim: Option<char>,
) -> Option<String> {
    let pg_array = pg_array_delim.is_some();
    let elem_delim = pg_array_delim.unwrap_or(',');
    let trimmed = input.trim();
    let first = trimmed.chars().next()?;
    if !matches!(first, '{' | '[' | '(') {
        return None;
    }

    // Track `(open_delimiter, expected_close, entry_has_kv)` per container level.
    let mut stack: Vec<(char, char, bool)> = Vec::new();
    let mut out = String::with_capacity((trimmed.len() + trimmed.len() / 4).min(64 * 1024));
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut at_token_start = true;
    let mut chars = trimmed.chars().peekable();

    while let Some(ch) = chars.next() {
        if out.len() > MAX_FORMATTED_BYTES {
            return None;
        }
        if let Some(q) = quote {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                if q == '\'' && chars.peek() == Some(&'\'') {
                    out.push(chars.next().unwrap());
                } else {
                    quote = None;
                    at_token_start = false;
                }
            }
            continue;
        }

        match ch {
            '"' => {
                quote = Some(ch);
                at_token_start = false;
                out.push(ch);
            }
            '\'' if !pg_array && at_token_start => {
                quote = Some(ch);
                at_token_start = false;
                out.push(ch);
            }
            '{' | '[' | '(' if !pg_array || ch == '{' => {
                let closing = matching_close(ch);
                // Keep empty containers compact: `{}`, `[]`, `()`.
                let mut lookahead = chars.clone();
                while matches!(lookahead.peek(), Some(c) if c.is_whitespace()) {
                    lookahead.next();
                }
                if lookahead.peek() == Some(&closing) {
                    out.push(ch);
                    out.push(closing);
                    // Consume through the closing delimiter.
                    for next in chars.by_ref() {
                        if next == closing {
                            break;
                        }
                    }
                    at_token_start = false;
                } else {
                    if stack.len() >= MAX_NESTING_DEPTH {
                        return None;
                    }
                    stack.push((ch, closing, false));
                    out.push(ch);
                    out.push('\n');
                    push_indent(&mut out, stack.len());
                    skip_horizontal_ws(&mut chars);
                    at_token_start = true;
                }
            }
            '}' | ']' | ')' if !pg_array || ch == '}' => {
                let (_, expected, _) = stack.pop()?;
                if expected != ch {
                    return None;
                }
                trim_trailing_horizontal_ws(&mut out);
                out.push('\n');
                push_indent(&mut out, stack.len());
                out.push(ch);
                at_token_start = false;
            }
            c if c == elem_delim && !stack.is_empty() => {
                trim_trailing_horizontal_ws(&mut out);
                out.push(c);
                out.push('\n');
                push_indent(&mut out, stack.len());
                skip_horizontal_ws(&mut chars);
                if let Some(top) = stack.last_mut() {
                    top.2 = false;
                }
                at_token_start = true;
            }
            '=' if allow_kv
                && stack
                    .last()
                    .is_some_and(|&(open, _, has_kv)| open == '{' && !has_kv) =>
            {
                let next = chars.peek().copied();
                let is_kv_separator = !matches!(next, None | Some('=' | ',' | '}' | ']' | ')'))
                    && current_line_looks_like_field_key(&out);
                if is_kv_separator {
                    if !out.ends_with(' ') && !out.ends_with('\n') {
                        out.push(' ');
                    }
                    out.push('=');
                    out.push(' ');
                    skip_horizontal_ws(&mut chars);
                    if let Some(top) = stack.last_mut() {
                        top.2 = true;
                    }
                    at_token_start = true;
                } else {
                    out.push('=');
                    while matches!(chars.peek(), Some('=')) {
                        out.push(chars.next().unwrap());
                    }
                    at_token_start = false;
                }
            }
            '-' if allow_kv
                && stack
                    .last()
                    .is_some_and(|&(open, _, has_kv)| open == '{' && !has_kv)
                && chars.peek() == Some(&'>') =>
            {
                chars.next();
                if !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
                out.push_str("-> ");
                skip_horizontal_ws(&mut chars);
                if let Some(top) = stack.last_mut() {
                    top.2 = true;
                }
                at_token_start = true;
            }
            c if c == '\n' || c == '\r' => {
                // Normalize embedded newlines outside quotes into spaces so
                // indentation stays clean.
                if !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
                at_token_start = true;
            }
            c if c.is_whitespace() => {
                out.push(c);
                at_token_start = true;
            }
            _ => {
                out.push(ch);
                at_token_start = false;
            }
        }
    }

    if quote.is_some() || !stack.is_empty() || out.len() > MAX_FORMATTED_BYTES {
        return None;
    }

    Some(out)
}

/// True when the current line prefix before `=` looks like a Spark struct/map
/// key (non-empty and free of URL/query punctuation such as `/` or `?`).
fn current_line_looks_like_field_key(out: &str) -> bool {
    let line = out.rsplit('\n').next().unwrap_or(out).trim();
    !line.is_empty()
        && !line
            .chars()
            .any(|c| matches!(c, '/' | '?' | '&' | ':' | '"' | '\''))
}

fn matching_close(open: char) -> char {
    match open {
        '{' => '}',
        '[' => ']',
        '(' => ')',
        other => other,
    }
}

fn push_indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str(INDENT);
    }
}

fn skip_horizontal_ws(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while matches!(chars.peek(), Some(' ' | '\t')) {
        chars.next();
    }
}

fn trim_trailing_horizontal_ws(out: &mut String) {
    while out.ends_with(' ') || out.ends_with('\t') {
        out.pop();
    }
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    text.bytes().filter(|&b| b == b'\n').count() + 1
}

/// Format a byte length cleanly (`42 B`, `4.2 KB`, `1.5 MB`).
pub fn format_bytes(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes < 1024 {
        format!("{} B", crate::logs::group_digits(bytes))
    } else if (bytes as f64) < MB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else {
        format!("{:.2} MB", bytes as f64 / MB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_cell_reports_null_format() {
        let cell = FormattedCell::new(None, "STRING");
        assert!(cell.is_null());
        assert_eq!(cell.format, DetectedFormat::Null);
        assert!(!cell.has_formatted());
        assert!(cell.size_tags(false).is_empty());
    }

    #[test]
    fn size_tags_name_bytes_and_lines_or_characters() {
        let json = FormattedCell::new(Some(r#"{"a":1,"b":[2,3]}"#), "string");
        assert_eq!(json.size_tags(false), ["17 B", "17 chars"]);
        assert_eq!(json.size_tags(true), ["17 B", "7 lines"]);
        let one = FormattedCell::new(Some("x"), "string");
        assert_eq!(one.size_tags(false), ["1 B", "1 char"]);
    }

    #[test]
    fn json_object_in_string_column_is_pretty_printed_with_order_and_precision() {
        let raw = r#"{"z":1,"a":9007199254740993,"nested":[true,null]}"#;
        let cell = FormattedCell::new(Some(raw), "STRING");
        assert_eq!(cell.format, DetectedFormat::Json);
        let formatted = cell.formatted.as_deref().expect("pretty JSON");
        assert!(formatted.contains("\"z\": 1"));
        assert!(formatted.contains("\"a\": 9007199254740993"));
        assert!(formatted.find("\"z\"").unwrap() < formatted.find("\"a\"").unwrap());
    }

    #[test]
    fn spark_struct_and_map_literals_are_formatted_cleanly() {
        let raw = r#"{id=42, tags=[alpha, beta], meta={city="New York, US", active=true}}"#;
        let cell = FormattedCell::new(Some(raw), "STRUCT<id:BIGINT,tags:ARRAY<STRING>>");
        assert_eq!(cell.format, DetectedFormat::Nested(NestedKind::Struct));
        let formatted = cell.formatted.as_deref().expect("pretty struct");
        assert_eq!(
            formatted,
            "{\n  id = 42,\n  tags = [\n    alpha,\n    beta\n  ],\n  meta = {\n    city = \"New York, US\",\n    active = true\n  }\n}"
        );
    }

    #[test]
    fn postgres_array_and_composite_are_formatted() {
        let array = FormattedCell::new(Some(r#"{"a,b","c",""}"#), "text[]");
        assert_eq!(array.format, DetectedFormat::Nested(NestedKind::Array));
        assert_eq!(
            array.formatted.as_deref().unwrap(),
            "{\n  \"a,b\",\n  \"c\",\n  \"\"\n}"
        );

        let composite = FormattedCell::new(Some(r#"(10,"hello, world",true)"#), "record");
        assert_eq!(composite.format, DetectedFormat::Nested(NestedKind::Row));
        assert_eq!(
            composite.formatted.as_deref().unwrap(),
            "(\n  10,\n  \"hello, world\",\n  true\n)"
        );
    }

    #[test]
    fn spark_arrow_map_and_empty_containers_stay_compact() {
        let raw = "{a -> {}, b -> [], c -> 1}";
        let cell = FormattedCell::new(Some(raw), "MAP<STRING,STRING>");
        assert_eq!(cell.format, DetectedFormat::Nested(NestedKind::Map));
        assert_eq!(
            cell.formatted.as_deref().unwrap(),
            "{\n  a -> {},\n  b -> [],\n  c -> 1\n}"
        );
    }

    #[test]
    fn plain_prose_in_parentheses_stays_plain_text() {
        let cell = FormattedCell::new(Some("(preliminary estimate)"), "STRING");
        assert_eq!(cell.format, DetectedFormat::PlainText);
        assert!(!cell.has_formatted());
    }

    #[test]
    fn unbalanced_nested_value_falls_back_to_plain_text() {
        let cell = FormattedCell::new(Some("{a=1, b=[2, 3}"), "STRUCT<a:INT>");
        assert_eq!(cell.format, DetectedFormat::PlainText);
        assert!(!cell.has_formatted());
    }

    #[test]
    fn oversized_json_skips_formatting_without_stalling() {
        let big = format!(r#"{{"payload":"{}"}}"#, "x".repeat(MAX_FORMAT_BYTES + 16));
        let cell = FormattedCell::new(Some(&big), "JSONB");
        assert_eq!(cell.format, DetectedFormat::Json);
        assert!(cell.formatting_skipped_for_size);
        assert!(!cell.has_formatted());
    }

    #[test]
    fn unicode_and_cyrillic_char_counts_are_exact() {
        let cell = FormattedCell::new(Some("Привет 🌍"), "STRING");
        assert_eq!(cell.format, DetectedFormat::PlainText);
        assert_eq!(cell.char_len, 8);
        assert!(cell.byte_len > cell.char_len);
        assert_eq!(cell.raw_line_count, 1);
    }

    #[test]
    fn json_preserves_duplicate_object_keys_and_empty_containers() {
        let raw = r#"{"status":"pending","status":"done","empty":{},"arr":[]}"#;
        let cell = FormattedCell::new(Some(raw), "JSON");
        assert_eq!(cell.format, DetectedFormat::Json);
        assert_eq!(
            cell.formatted.as_deref().unwrap(),
            "{\n  \"status\": \"pending\",\n  \"status\": \"done\",\n  \"empty\": {},\n  \"arr\": []\n}"
        );
    }

    #[test]
    fn nested_preserves_double_equals_and_mid_word_apostrophes() {
        let raw =
            "{token=abc==, name=O'Brien, note=don't, other=won't, quoted='a, b', esc='O''Brien'}";
        let cell = FormattedCell::new(Some(raw), "STRING");
        assert_eq!(cell.format, DetectedFormat::Nested(NestedKind::Nested));
        assert_eq!(
            cell.formatted.as_deref().unwrap(),
            "{\n  token = abc==,\n  name = O'Brien,\n  note = don't,\n  other = won't,\n  quoted = 'a, b',\n  esc = 'O''Brien'\n}"
        );
    }

    #[test]
    fn deeply_nested_json_falls_back_to_raw_without_memory_blowup() {
        let deep = format!("{}{}", "[".repeat(10_000), "]".repeat(10_000));
        assert!(deep.len() < MAX_FORMAT_BYTES);
        let cell = FormattedCell::new(Some(&deep), "JSONB");
        assert!(!cell.has_formatted());
        assert_eq!(cell.raw, deep);
    }

    #[test]
    fn postgres_composite_and_array_preserve_equals_signs_verbatim() {
        let composite = FormattedCell::new(Some("(YWI=,7)"), "record");
        assert_eq!(composite.format, DetectedFormat::Nested(NestedKind::Row));
        assert_eq!(
            composite.formatted.as_deref().unwrap(),
            "(\n  YWI=,\n  7\n)"
        );

        let pg_array = FormattedCell::new(Some("{https://x?a=b,https://y?c=d}"), "text[]");
        assert_eq!(pg_array.format, DetectedFormat::Nested(NestedKind::Array));
        assert_eq!(
            pg_array.formatted.as_deref().unwrap(),
            "{\n  https://x?a=b,\n  https://y?c=d\n}"
        );

        let pg_oid_array = FormattedCell::new(Some("{a=b,c}"), "_text");
        assert_eq!(
            pg_oid_array.format,
            DetectedFormat::Nested(NestedKind::Array)
        );
        assert_eq!(
            pg_oid_array.formatted.as_deref().unwrap(),
            "{\n  a=b,\n  c\n}"
        );

        let pg_arrow_array = FormattedCell::new(Some("{a->b,c}"), "_text");
        assert_eq!(
            pg_arrow_array.format,
            DetectedFormat::Nested(NestedKind::Array)
        );
        assert_eq!(
            pg_arrow_array.formatted.as_deref().unwrap(),
            "{\n  a->b,\n  c\n}"
        );

        let pg_paren_array = FormattedCell::new(Some("{a(b),foo(integer),don't,x[0]}"), "text[]");
        assert_eq!(
            pg_paren_array.format,
            DetectedFormat::Nested(NestedKind::Array)
        );
        assert_eq!(
            pg_paren_array.formatted.as_deref().unwrap(),
            "{\n  a(b),\n  foo(integer),\n  don't,\n  x[0]\n}"
        );

        let pg_box_array = FormattedCell::new(Some("{(1,2),(3,4);(5,6),(7,8)}"), "box[]");
        assert_eq!(
            pg_box_array.format,
            DetectedFormat::Nested(NestedKind::Array)
        );
        assert_eq!(
            pg_box_array.formatted.as_deref().unwrap(),
            "{\n  (1,2),(3,4);\n  (5,6),(7,8)\n}"
        );

        let untyped_url = FormattedCell::new(Some("{https://x?a=b,https://y?c=d}"), "STRING");
        assert_eq!(
            untyped_url.formatted.as_deref().unwrap(),
            "{\n  https://x?a=b,\n  https://y?c=d\n}"
        );

        let spark_struct = FormattedCell::new(
            Some("{token=YWI=, url=https://x?a=b&c=d}"),
            "STRUCT<token:STRING>",
        );
        assert_eq!(
            spark_struct.formatted.as_deref().unwrap(),
            "{\n  token = YWI=,\n  url = https://x?a=b&c=d\n}"
        );
    }
}
