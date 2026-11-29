//! JSON objects serialized one row at a time, preserving decimal digits.
use super::{
    Table, check_cancelled,
    value::{self, Kind, Value},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{
    io::{self, Write},
    sync::atomic::AtomicBool,
};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct Options {
    pub pretty: bool,
    pub typed: bool,
    pub decimals_as_numbers: bool,
    /// Last selected JSON style when another export format is active.
    pub lines: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            pretty: true,
            typed: true,
            decimals_as_numbers: false,
            lines: false,
        }
    }
}

pub fn write(
    out: &mut impl Write,
    table: &Table<'_>,
    options: &Options,
    lines: bool,
    cancel: &AtomicBool,
) -> io::Result<usize> {
    super::validate_table(table)?;
    check_cancelled(cancel)?;
    // A transposed table names its output columns itself. Each line takes
    // the type of its result column in `batch`.
    let transposed: Vec<_> = if table.transposed {
        table
            .export_columns()
            .into_iter()
            .map(|column| crate::model::Column {
                name: column.name,
                data_type: String::new(),
            })
            .collect()
    } else {
        vec![]
    };
    let columns: Vec<_> = if table.transposed {
        transposed.iter().collect()
    } else {
        table
            .column_indices
            .clone()
            .map(|index| &table.columns[index])
            .collect()
    };
    let mut writer = Stream::new(out, columns.into_iter(), options, lines)?;
    writer.batch(table, 0, cancel)?;
    writer.finish(cancel)
}

pub(crate) struct Stream<'a, W> {
    out: &'a mut W,
    names: Vec<String>,
    cached_keys: Option<CachedKeys>,
    kinds: Vec<Kind>,
    options: &'a Options,
    lines: bool,
    count: usize,
    _memory: std::sync::Arc<super::budget::Allowance>,
}

struct CachedKeys {
    data: Vec<u8>,
    ranges: Vec<std::ops::Range<usize>>,
    _allocation: super::budget::Allocation,
}

const MAX_CACHED_KEYS_BYTES: usize = 4 * super::budget::MIB;

impl<'a, W: Write> Stream<'a, W> {
    pub(crate) fn new<'b>(
        out: &'a mut W,
        columns: impl Iterator<Item = &'b crate::model::Column>,
        options: &'a Options,
        lines: bool,
    ) -> io::Result<Self> {
        let memory = super::budget::GLOBAL.allowance(64 * super::budget::MIB)?;
        let columns: Vec<_> = columns.collect();
        let names = value::column_names(columns.iter().map(|column| column.name.as_str()));
        let pretty = options.pretty && !lines;
        let cached_keys = build_key_prefixes(&names, pretty, &memory)?;
        let kinds = columns
            .iter()
            .map(|column| Kind::of(&column.data_type))
            .collect();
        if !lines {
            out.write_all(b"[")?;
        }
        Ok(Self {
            out,
            names,
            cached_keys,
            kinds,
            options,
            lines,
            count: 0,
            _memory: memory,
        })
    }

    pub(crate) fn batch(
        &mut self,
        table: &Table<'_>,
        row_offset: usize,
        cancel: &AtomicBool,
    ) -> io::Result<()> {
        let out = &mut *self.out;
        let options = self.options;
        let lines = self.lines;
        let pretty = options.pretty && !lines;
        for row in table.lines() {
            check_cancelled(cancel)?;
            let line_kind = table
                .line_column(row)
                .map(|column| Kind::of(&column.data_type));
            if !lines {
                if self.count > 0 {
                    out.write_all(b",")?;
                }
                if pretty {
                    out.write_all(b"\n  ")?;
                }
            }
            out.write_all(b"{")?;
            for (column, text) in table.values(row).enumerate() {
                if let Some(keys) = &self.cached_keys {
                    out.write_all(&keys.data[keys.ranges[column].clone()])?;
                } else {
                    if column > 0 {
                        out.write_all(b",")?;
                    }
                    if pretty {
                        out.write_all(b"\n    ")?;
                    }
                    serde_json::to_writer(&mut *out, &self.names[column])?;
                    out.write_all(if pretty { b": " } else { b":" })?;
                }
                let kind = match line_kind {
                    // The column names of a transposed table are text.
                    Some(_) if column == 0 => Kind::Text,
                    Some(kind) => kind,
                    None => self.kinds[column],
                };
                let result = write_value(out, kind, text, options, pretty, cancel);
                result.map_err(|error| {
                    if error
                        .get_ref()
                        .is_some_and(|source| source.is::<super::Cancelled>())
                    {
                        return error;
                    }
                    // Name the result cell, also for a transposed line.
                    let (name, number) = match table.line_column(row) {
                        Some(source) => (source.name.as_str(), table.row_indices.start + column),
                        None => (self.names[column].as_str(), row_offset + row + 1),
                    };
                    io::Error::new(
                        error.kind(),
                        format!(
                            "Column {name}, row {number}, value {:?}: {error}",
                            text.map(|text| text.chars().take(100).collect::<String>())
                        ),
                    )
                })?;
            }
            if pretty {
                out.write_all(b"\n  ")?;
            }
            out.write_all(b"}")?;
            if lines {
                out.write_all(b"\n")?;
            }
            self.count += 1;
        }
        Ok(())
    }

    pub(crate) fn finish(self, cancel: &AtomicBool) -> io::Result<usize> {
        if !self.lines {
            if self.options.pretty && self.count > 0 {
                self.out.write_all(b"\n")?;
            }
            self.out.write_all(b"]\n")?;
        }
        self.out.flush()?;
        check_cancelled(cancel)?;
        Ok(self.count)
    }
}

fn build_key_prefixes(
    names: &[String],
    pretty: bool,
    memory: &std::sync::Arc<super::budget::Allowance>,
) -> io::Result<Option<CachedKeys>> {
    let ranges_bytes = names
        .len()
        .checked_mul(std::mem::size_of::<std::ops::Range<usize>>());
    let Some(ranges_bytes) = ranges_bytes else {
        return Ok(None);
    };
    let mut worst_data = 0usize;
    for name in names {
        // Worst-case JSON string escape is 6x (control characters -> \uXXXX),
        // plus comma, indentation, quotes, and colon.
        let Some(entry) = name.len().checked_mul(6).and_then(|n| n.checked_add(16)) else {
            return Ok(None);
        };
        let Some(next) = worst_data.checked_add(entry) else {
            return Ok(None);
        };
        worst_data = next;
        if ranges_bytes.saturating_add(worst_data) > MAX_CACHED_KEYS_BYTES {
            return Ok(None);
        }
    }
    let reserved = ranges_bytes.saturating_add(worst_data);
    let Ok(allocation) = memory.acquire(reserved) else {
        return Ok(None);
    };
    let mut data = Vec::with_capacity(worst_data);
    let mut ranges = Vec::with_capacity(names.len());
    for (column, name) in names.iter().enumerate() {
        let start = data.len();
        if column > 0 {
            data.push(b',');
        }
        if pretty {
            data.extend_from_slice(b"\n    ");
        }
        serde_json::to_writer(&mut data, name)?;
        data.extend_from_slice(if pretty { b": " } else { b":" });
        ranges.push(start..data.len());
    }
    Ok(Some(CachedKeys {
        data,
        ranges,
        _allocation: allocation,
    }))
}

fn write_value(
    out: &mut impl Write,
    kind: Kind,
    text: Option<&str>,
    options: &Options,
    pretty: bool,
    cancel: &AtomicBool,
) -> io::Result<()> {
    if !options.typed {
        serde_json::to_writer(out, &text)?;
        return Ok(());
    }
    match value::normalize(kind, text)? {
        Value::Null => out.write_all(b"null")?,
        Value::Boolean(value) => out.write_all(if value { b"true" } else { b"false" })?,
        Value::Integer(value) => serde_json::to_writer(out, &value)?,
        Value::Float(value) if value.is_finite() => serde_json::to_writer(out, &value)?,
        Value::Float(_) => serde_json::to_writer(out, &text)?,
        Value::Decimal(value) if options.decimals_as_numbers && !special(value) => {
            if !is_json_number(value) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid JSON number: {value}"),
                ));
            }
            out.write_all(value.as_bytes())?;
        }
        Value::Decimal(value) | Value::Text(value) => serde_json::to_writer(out, &value)?,
        Value::Bytes(value) => write_base64_string(out, &value, cancel)?,
        Value::Nested(value) => write_nested(out, value.get(), pretty, cancel)?,
    }
    Ok(())
}

/// Validates RFC 8259 Section 6 JSON number syntax without allocating.
fn is_json_number(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut i = 0;
    if bytes.get(i) == Some(&b'-') {
        i += 1;
    }
    match bytes.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => {
            i += 1;
            while matches!(bytes.get(i), Some(b'0'..=b'9')) {
                i += 1;
            }
        }
        _ => return false,
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        if !matches!(bytes.get(i), Some(b'0'..=b'9')) {
            return false;
        }
        while matches!(bytes.get(i), Some(b'0'..=b'9')) {
            i += 1;
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !matches!(bytes.get(i), Some(b'0'..=b'9')) {
            return false;
        }
        while matches!(bytes.get(i), Some(b'0'..=b'9')) {
            i += 1;
        }
    }
    i == bytes.len()
}

/// Writes `bytes` as a Base64-encoded JSON string without allocating a whole-cell buffer.
/// Standard Base64 uses only `[A-Za-z0-9+/=]`, which require no JSON escaping.
fn write_base64_string(out: &mut impl Write, bytes: &[u8], cancel: &AtomicBool) -> io::Result<()> {
    // 3 KiB input encodes to exact 4 KiB chunks with no mid-stream padding.
    const CHUNK_IN: usize = 3 * 1024;
    const CHUNK_OUT: usize = 4 * 1024;
    out.write_all(b"\"")?;
    let mut encoded = [0u8; CHUNK_OUT];
    for chunk in bytes.chunks(CHUNK_IN) {
        check_cancelled(cancel)?;
        let written = STANDARD
            .encode_slice(chunk, &mut encoded)
            .map_err(|error| io::Error::other(error.to_string()))?;
        out.write_all(&encoded[..written])?;
    }
    out.write_all(b"\"")
}

/// The fragment is already validated by RawValue. Copy spans directly, removing
/// only insignificant ASCII whitespace. This keeps JSON Lines on one line and
/// avoids an owned tree or another whole-cell buffer.
fn write_nested(
    out: &mut impl Write,
    text: &str,
    pretty: bool,
    cancel: &AtomicBool,
) -> io::Result<()> {
    if pretty {
        return out.write_all(text.as_bytes());
    }
    let mut quoted = false;
    let mut escaped = false;
    let mut start = 0;
    for (index, byte) in text.bytes().enumerate() {
        if index.is_multiple_of(4096) {
            check_cancelled(cancel)?;
            out.write_all(&text.as_bytes()[start..index])?;
            start = index;
        }
        if quoted {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted = false;
            }
        } else if byte == b'"' {
            quoted = true;
        } else if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
            out.write_all(&text.as_bytes()[start..index])?;
            start = index + 1;
        }
    }
    out.write_all(&text.as_bytes()[start..])
}
fn special(value: &str) -> bool {
    matches!(
        value,
        "NaN" | "Infinity" | "+Infinity" | "-Infinity" | "inf" | "-inf"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{export::Rows, model::Column};
    fn table<'a>(columns: &'a [Column], rows: &'a Rows) -> Table<'a> {
        Table {
            columns,
            rows,
            row_indices: 0..rows.len(),
            column_indices: 0..=columns.len() - 1,
            transposed: false,
        }
    }
    #[test]
    fn typed_json_keeps_exact_decimal_digits_special_numbers_and_unique_keys() {
        let columns: Vec<_> = [
            ("id", "int8"),
            ("id", "numeric"),
            ("id_2", "bool"),
            ("special", "double"),
            ("nested", "jsonb"),
            ("absent", "text"),
        ]
        .into_iter()
        .map(|(name, data_type)| Column {
            name: name.into(),
            data_type: data_type.into(),
        })
        .collect();
        let rows: Rows = vec![vec![
            Some("9223372036854775807".into()),
            Some("12345678901234567890.123456789".into()),
            Some("t".into()),
            Some("NaN".into()),
            Some("[1,null,{\"k\":true}]".into()),
            None,
        ]]
        .into();
        for pretty in [false, true] {
            for lines in [false, true] {
                let mut out = Vec::new();
                let options = Options {
                    pretty,
                    ..Options::default()
                };
                write(
                    &mut out,
                    &table(&columns, &rows),
                    &options,
                    lines,
                    &AtomicBool::new(false),
                )
                .unwrap();
                let parsed: serde_json::Value = serde_json::from_slice(&out).unwrap();
                let row = if lines { &parsed } else { &parsed[0] };
                assert_eq!(row["id"].as_i64(), Some(i64::MAX));
                assert_eq!(row["id_3"], "12345678901234567890.123456789");
                assert_eq!(row["id_2"], true);
                assert_eq!(row["special"], "NaN");
                assert!(row["nested"].is_array());
                assert!(row["absent"].is_null());
            }
        }
        let options = Options {
            pretty: false,
            decimals_as_numbers: true,
            ..Options::default()
        };
        let mut out = Vec::new();
        write(
            &mut out,
            &table(&columns, &rows),
            &options,
            false,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(
            String::from_utf8(out)
                .unwrap()
                .contains("\"id_3\":12345678901234567890.123456789")
        );
    }
    #[test]
    fn typed_binary_is_base64_and_text_mode_preserves_server_values() {
        let columns: Vec<_> = [
            ("hive", "BINARY"),
            ("postgres", "bytea"),
            ("trino", "varbinary"),
        ]
        .into_iter()
        .map(|(name, data_type)| Column {
            name: name.into(),
            data_type: data_type.into(),
        })
        .collect();
        let rows: Rows = vec![vec![
            Some("0x005cff".into()),
            Some("\\x005cff".into()),
            Some("AFz/".into()),
        ]]
        .into();
        for typed in [false, true] {
            let mut out = Vec::new();
            write(
                &mut out,
                &table(&columns, &rows),
                &Options {
                    typed,
                    ..Options::default()
                },
                false,
                &AtomicBool::new(false),
            )
            .unwrap();
            let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
            assert_eq!(json[0]["hive"], if typed { "AFz/" } else { "0x005cff" });
            assert_eq!(
                json[0]["postgres"],
                if typed { "AFz/" } else { "\\x005cff" }
            );
            assert_eq!(json[0]["trino"], "AFz/");
        }
    }
    #[test]
    fn nested_json_whitespace_cannot_split_json_lines() {
        let columns = vec![Column {
            name: "nested".into(),
            data_type: "json".into(),
        }];
        let nested = "[\r\n 1,\n {\"value\":\"space \\n newline and \\\"quote\\\"\"}\r\n]";
        let rows: Rows = vec![
            vec![Some(nested.into())],
            vec![Some(" { \"a\" : [ true, null ] } ".into())],
        ]
        .into();
        for lines in [false, true] {
            let mut out = Vec::new();
            write(
                &mut out,
                &table(&columns, &rows),
                &Options {
                    pretty: false,
                    ..Options::default()
                },
                lines,
                &AtomicBool::new(false),
            )
            .unwrap();
            let text = String::from_utf8(out).unwrap();
            assert_eq!(text.lines().count(), if lines { 2 } else { 1 });
            let first: serde_json::Value = if lines {
                serde_json::from_str(text.lines().next().unwrap()).unwrap()
            } else {
                serde_json::from_str::<serde_json::Value>(&text).unwrap()[0].clone()
            };
            assert_eq!(
                first["nested"],
                serde_json::from_str::<serde_json::Value>(nested).unwrap()
            );
            if lines {
                for line in text.lines() {
                    serde_json::from_str::<serde_json::Value>(line).unwrap();
                }
            }
        }
    }

    #[test]
    fn empty_results_lines_newlines_and_cancelled_output_are_valid() {
        let columns = vec![Column {
            name: "text".into(),
            data_type: "text".into(),
        }];
        let rows = Rows::default();
        let mut out = Vec::new();
        write(
            &mut out,
            &table(&columns, &rows),
            &Options::default(),
            false,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(out, b"[]\n");
        let rows: Rows = vec![vec![Some("a\nb".into())], vec![None]].into();
        out.clear();
        write(
            &mut out,
            &table(&columns, &rows),
            &Options::default(),
            true,
            &AtomicBool::new(false),
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(text.lines().next().unwrap()).unwrap()["text"],
            "a\nb"
        );
        assert!(
            write(
                &mut Vec::new(),
                &table(&columns, &rows),
                &Options::default(),
                false,
                &AtomicBool::new(true)
            )
            .is_err()
        );
    }

    #[test]
    fn rfc_8259_json_number_validation_and_chunked_base64() {
        for valid in [
            "0",
            "-0",
            "42",
            "-42",
            "0.0",
            "-0.125",
            "123456789012345678901234567890.123456789",
            "1e10",
            "1E+10",
            "-2.5e-3",
        ] {
            assert!(is_json_number(valid), "expected valid: {valid}");
        }
        for invalid in [
            "", "+", "-", "+1", "01", "-01", ".5", "1.", "1e", "1e+", "1e-", "NaN", "Infinity",
            " 1", "1 ", "1.2.3", "0x10",
        ] {
            assert!(!is_json_number(invalid), "expected invalid: {invalid}");
        }
        let payload: Vec<u8> = (0..10_000).map(|i| (i % 251) as u8).collect();
        let mut out = Vec::new();
        write_base64_string(&mut out, &payload, &AtomicBool::new(false)).unwrap();
        let decoded: String = serde_json::from_slice(&out).unwrap();
        assert_eq!(decoded, STANDARD.encode(&payload));

        // Cancelling mid-cell during Base64 streaming must preserve Cancelled.
        struct CancelAfterFirstChunk<'a> {
            cancel: &'a AtomicBool,
            chunks: usize,
        }
        impl Write for CancelAfterFirstChunk<'_> {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if buf.len() == 4 * 1024 {
                    self.chunks += 1;
                    self.cancel
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let cancel = AtomicBool::new(false);
        let columns = vec![Column {
            name: "blob".into(),
            data_type: "varbinary".into(),
        }];
        let rows: Rows = vec![vec![Some(STANDARD.encode(&payload))]].into();
        let mut sink = CancelAfterFirstChunk {
            cancel: &cancel,
            chunks: 0,
        };
        let error = write(
            &mut sink,
            &table(&columns, &rows),
            &Options::default(),
            false,
            &cancel,
        )
        .unwrap_err();
        assert_eq!(sink.chunks, 1);
        assert!(
            error
                .get_ref()
                .is_some_and(|source| source.is::<super::super::Cancelled>()),
            "expected Cancelled error, got: {error}"
        );
    }
}
