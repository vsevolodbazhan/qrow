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

/// Maximum nesting depth indented by the structured fallback formatter.
const MAX_NESTING_DEPTH: usize = 64;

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
        if let Some(kind) = nested_kind
            && let Some(pretty) = pretty_nested(trimmed)
        {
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

    /// Human-readable size summary such as `4.2 KB · 128 lines` or `18 chars`.
    pub fn size_summary(&self, formatted_mode: bool) -> String {
        if self.is_null() {
            return String::new();
        }
        let lines = if formatted_mode {
            self.formatted
                .as_deref()
                .map_or(self.raw_line_count, count_lines)
        } else {
            self.raw_line_count
        };
        let size = format_bytes(self.byte_len);
        if lines > 1 {
            format!("{size} · {} lines", crate::logs::group_digits(lines))
        } else {
            format!(
                "{size} · {} {}",
                crate::logs::group_digits(self.char_len),
                if self.char_len == 1 { "char" } else { "chars" }
            )
        }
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
    if lower.ends_with("[]") || base == "array" {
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
    let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    if !allow_scalar
        && !matches!(
            value,
            serde_json::Value::Object(_) | serde_json::Value::Array(_)
        )
    {
        return None;
    }
    serde_json::to_string_pretty(&value).ok()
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
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '=' | ',' | '{' | '[' => {
                has_separator = true;
                break;
            }
            '-' if chars.peek() == Some(&'>') => {
                has_separator = true;
                break;
            }
            _ => {}
        }
    }
    has_separator.then_some(kind)
}

fn outer_delimiters_span_whole_value(trimmed: &str, open: char, close: char) -> bool {
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut iter = trimmed.char_indices().peekable();
    while let Some((_, ch)) = iter.next() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            c if c == open => depth += 1,
            c if c == close => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
                if depth == 0 {
                    return iter.peek().is_none();
                }
            }
            _ => {}
        }
    }
    false
}

/// Pretty-print Spark structs/maps/arrays (`{a=1, b=[2, 3]}`, `{k -> v}`),
/// Postgres arrays (`{{1,2},{3,4}}`), and Postgres/Trino composites
/// (`(foo,"bar,baz",123)`).
///
/// Returns `None` if delimiters are unbalanced or no container is present.
pub fn pretty_nested(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let first = trimmed.chars().next()?;
    if !matches!(first, '{' | '[' | '(') {
        return None;
    }

    let mut stack: Vec<char> = Vec::new();
    let mut out = String::with_capacity(trimmed.len() + trimmed.len() / 4);
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut chars = trimmed.chars().peekable();

    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }

        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                out.push(ch);
            }
            '{' | '[' | '(' => {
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
                } else {
                    if stack.len() >= MAX_NESTING_DEPTH {
                        return None;
                    }
                    stack.push(closing);
                    out.push(ch);
                    out.push('\n');
                    push_indent(&mut out, stack.len());
                    skip_horizontal_ws(&mut chars);
                }
            }
            '}' | ']' | ')' => {
                let expected = stack.pop()?;
                if expected != ch {
                    return None;
                }
                trim_trailing_horizontal_ws(&mut out);
                out.push('\n');
                push_indent(&mut out, stack.len());
                out.push(ch);
            }
            ',' if !stack.is_empty() => {
                trim_trailing_horizontal_ws(&mut out);
                out.push(',');
                out.push('\n');
                push_indent(&mut out, stack.len());
                skip_horizontal_ws(&mut chars);
            }
            '=' if !stack.is_empty() && !matches!(chars.peek(), Some('=')) => {
                if !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
                out.push('=');
                out.push(' ');
                skip_horizontal_ws(&mut chars);
            }
            '-' if !stack.is_empty() && chars.peek() == Some(&'>') => {
                chars.next();
                if !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
                out.push_str("-> ");
                skip_horizontal_ws(&mut chars);
            }
            c if c == '\n' || c == '\r' => {
                // Normalize embedded newlines outside quotes into spaces so
                // indentation stays clean.
                if !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
            }
            _ => out.push(ch),
        }
    }

    if quote.is_some() || !stack.is_empty() {
        return None;
    }

    Some(out)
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
        assert_eq!(cell.size_summary(false), "");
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
}
