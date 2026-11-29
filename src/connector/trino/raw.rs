//! Decode bounded schemas and one row from a raw Trino JSON page at a time.
use crate::{
    export::budget,
    model::{Column, Row},
};
use anyhow::{Context, Result};
use serde::{
    Deserialize,
    de::{self, DeserializeSeed, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use std::fmt;

const MAX_COLUMNS: usize = 4096;
const MAX_SCHEMA_BYTES: usize = budget::MIB;

pub(super) fn optional_text<'de, D: de::Deserializer<'de>, const LIMIT: usize>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    struct Optional<const LIMIT: usize>;
    impl<'de, const LIMIT: usize> Visitor<'de> for Optional<LIMIT> {
        type Value = Option<String>;
        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("optional bounded Trino text")
        }
        fn visit_none<E: de::Error>(self) -> std::result::Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_some<D: de::Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> std::result::Result<Self::Value, D::Error> {
            text::<D, LIMIT>(deserializer).map(Some)
        }
    }
    deserializer.deserialize_option(Optional::<LIMIT>)
}

pub(super) fn text<'de, D: de::Deserializer<'de>, const LIMIT: usize>(
    deserializer: D,
) -> std::result::Result<String, D::Error> {
    struct Text<const LIMIT: usize>;
    impl<'de, const LIMIT: usize> Visitor<'de> for Text<LIMIT> {
        type Value = String;
        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("bounded Trino text")
        }
        fn visit_str<E: de::Error>(self, value: &str) -> std::result::Result<String, E> {
            if value.len() > LIMIT {
                return Err(E::custom("Trino text exceeds its size limit"));
            }
            Ok(value.to_owned())
        }
    }
    deserializer.deserialize_str(Text::<LIMIT>)
}

#[derive(Deserialize)]
struct Descriptor {
    #[serde(deserialize_with = "text::<_, 1024>")]
    name: String,
    #[serde(rename = "type", deserialize_with = "text::<_, 4096>")]
    data_type: String,
}

pub(super) fn columns(raw: &RawValue) -> Result<Vec<Column>> {
    struct Schema;
    impl<'de> Visitor<'de> for Schema {
        type Value = Vec<Column>;
        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("bounded Trino columns")
        }
        fn visit_seq<A: SeqAccess<'de>>(
            self,
            mut sequence: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut columns = Vec::new();
            let mut bytes = 0usize;
            loop {
                if columns.len() == MAX_COLUMNS {
                    if sequence.next_element::<de::IgnoredAny>()?.is_some() {
                        return Err(de::Error::custom("Trino schema exceeds 4096 columns"));
                    }
                    break;
                }
                let Some(column) = sequence.next_element::<Descriptor>()? else {
                    break;
                };
                bytes += column.name.capacity() + column.data_type.capacity();
                if bytes > MAX_SCHEMA_BYTES {
                    return Err(de::Error::custom("Trino schema exceeds 1 MiB"));
                }
                columns.push(Column {
                    name: column.name,
                    data_type: column.data_type,
                });
            }
            Ok(columns)
        }
    }
    let mut deserializer = serde_json::Deserializer::from_str(raw.get());
    let columns = de::Deserializer::deserialize_seq(&mut deserializer, Schema)?;
    deserializer.end()?;
    Ok(columns)
}

enum RawSource {
    Raw(Box<RawValue>),
    Owned(String),
}

impl RawSource {
    fn as_str(&self) -> &str {
        match self {
            Self::Raw(raw) => raw.get(),
            Self::Owned(text) => text.as_str(),
        }
    }
}

pub(super) struct Rows {
    source: RawSource,
    offset: usize,
    validate_end: bool,
    has_read_row: bool,
    finished: bool,
}

#[inline]
fn is_json_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

fn trim_json_start(text: &str) -> &str {
    text.trim_start_matches([' ', '\t', '\r', '\n'])
}

impl Rows {
    pub fn new(raw: Box<RawValue>) -> Result<Self> {
        let trimmed = trim_json_start(raw.get());
        anyhow::ensure!(trimmed.starts_with('['), "Trino data is not an array");
        let offset = raw.get().len() - trimmed.len() + 1;
        Ok(Self {
            source: RawSource::Raw(raw),
            offset,
            validate_end: false,
            has_read_row: false,
            finished: false,
        })
    }

    /// Takes ownership of a JSON array payload without copying it into a second
    /// `Box<RawValue>` buffer. Syntax is validated as rows are decoded.
    pub fn from_json_bytes(bytes: Vec<u8>) -> Result<Self> {
        let text = String::from_utf8(bytes).context("Trino segment is not valid UTF-8")?;
        let trimmed = trim_json_start(&text);
        anyhow::ensure!(trimmed.starts_with('['), "Trino data is not an array");
        let offset = text.len() - trimmed.len() + 1;
        Ok(Self {
            source: RawSource::Owned(text),
            offset,
            validate_end: true,
            has_read_row: false,
            finished: false,
        })
    }

    pub fn next(&mut self, width: usize, direct: bool) -> Result<Option<Row>> {
        if self.finished {
            return Ok(None);
        }
        let source = self.source.as_str();
        while source
            .as_bytes()
            .get(self.offset)
            .copied()
            .is_some_and(is_json_whitespace)
        {
            self.offset += 1;
        }
        if source.as_bytes().get(self.offset) == Some(&b']') {
            if self.validate_end {
                anyhow::ensure!(
                    trim_json_start(&source[self.offset + 1..]).is_empty(),
                    "Unexpected trailing Trino JSON data"
                );
            }
            self.finished = true;
            return Ok(None);
        }
        if self.has_read_row {
            anyhow::ensure!(
                source.as_bytes().get(self.offset) == Some(&b','),
                "Expected ',' between Trino JSON rows"
            );
            self.offset += 1;
            while source
                .as_bytes()
                .get(self.offset)
                .copied()
                .is_some_and(is_json_whitespace)
            {
                self.offset += 1;
            }
            anyhow::ensure!(
                source.as_bytes().get(self.offset) != Some(&b']'),
                "Unexpected trailing comma in Trino JSON rows"
            );
        }
        let mut sequence =
            serde_json::Deserializer::from_str(&source[self.offset..]).into_iter::<&RawValue>();
        let raw = sequence.next().context("Incomplete Trino data")??;
        self.offset += sequence.byte_offset();
        let mut deserializer = serde_json::Deserializer::from_str(raw.get());
        let row = RowSeed { width, direct }.deserialize(&mut deserializer)?;
        deserializer.end()?;
        self.has_read_row = true;
        Ok(Some(row))
    }
}

struct RowSeed {
    width: usize,
    direct: bool,
}
impl<'de> DeserializeSeed<'de> for RowSeed {
    type Value = Row;
    fn deserialize<D: de::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> std::result::Result<Row, D::Error> {
        deserializer.deserialize_seq(self)
    }
}
impl<'de> Visitor<'de> for RowSeed {
    type Value = Row;
    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("one bounded Trino row")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> std::result::Result<Row, A::Error> {
        let mut row = Vec::with_capacity(self.width);
        let mut bytes = self.width * std::mem::size_of::<Option<String>>();
        while let Some(raw) = sequence.next_element::<&RawValue>()? {
            if row.len() == self.width {
                return Err(de::Error::custom("Trino row has too many columns"));
            }
            let value = raw.get();
            let value = if value == "null" {
                None
            } else if value.starts_with('"') {
                let inner = &value[1..value.len() - 1];
                let remaining = budget::MAX_ROW_BYTES.saturating_sub(bytes);
                let decoded = if !inner.as_bytes().contains(&b'\\') {
                    // Fast path for unescaped JSON strings: validate bounds directly
                    // without spawning a third serde_json::Deserializer.
                    if self.direct && inner.len() > budget::MAX_CELL_BYTES {
                        return Err(de::Error::custom("Trino export cell exceeds 8 MiB"));
                    }
                    if self.direct && inner.len() > remaining {
                        return Err(de::Error::custom("Trino export row exceeds 16 MiB"));
                    }
                    if inner.len() > budget::MAX_ROW_BYTES {
                        return Err(de::Error::custom("Trino cell exceeds 16 MiB"));
                    }
                    inner.to_owned()
                } else {
                    let mut deserializer = serde_json::Deserializer::from_str(value);
                    de::Deserializer::deserialize_str(
                        &mut deserializer,
                        CellText {
                            direct: self.direct,
                            remaining,
                        },
                    )
                    .map_err(de::Error::custom)?
                };
                Some(decoded)
            } else {
                if self.direct && value.len() > budget::MAX_CELL_BYTES {
                    return Err(de::Error::custom("Trino export cell exceeds 8 MiB"));
                }
                if self.direct && value.len() > budget::MAX_ROW_BYTES.saturating_sub(bytes) {
                    return Err(de::Error::custom("Trino export row exceeds 16 MiB"));
                }
                Some(value.to_owned())
            };
            bytes += value.as_ref().map_or(0, String::capacity);
            if self.direct && bytes > budget::MAX_ROW_BYTES {
                return Err(de::Error::custom("Trino export row exceeds 16 MiB"));
            }
            row.push(value);
        }
        if row.len() != self.width {
            return Err(de::Error::custom("Trino row has too few columns"));
        }
        Ok(row)
    }
}

struct CellText {
    direct: bool,
    remaining: usize,
}
impl<'de> Visitor<'de> for CellText {
    type Value = String;
    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("bounded Trino cell")
    }
    fn visit_str<E: de::Error>(self, value: &str) -> std::result::Result<String, E> {
        if self.direct && value.len() > budget::MAX_CELL_BYTES {
            return Err(E::custom("Trino export cell exceeds 8 MiB"));
        }
        if self.direct && value.len() > self.remaining {
            return Err(E::custom("Trino export row exceeds 16 MiB"));
        }
        if value.len() > budget::MAX_ROW_BYTES {
            return Err(E::custom("Trino cell exceeds 16 MiB"));
        }
        Ok(value.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_rows_preserve_decimal_lexemes_null_empty_and_nested_text() -> Result<()> {
        let mut rows = Rows::new(serde_json::from_str(
            r#"[[12345678901234567890.123450000,null,"",[1,2],"α🦀"],[1.2300e-5,null,"null",{},"next"]]"#,
        )?)?;
        assert_eq!(
            rows.next(5, true)?,
            Some(vec![
                Some("12345678901234567890.123450000".into()),
                None,
                Some(String::new()),
                Some("[1,2]".into()),
                Some("α🦀".into())
            ])
        );
        assert_eq!(
            rows.next(5, true)?,
            Some(vec![
                Some("1.2300e-5".into()),
                None,
                Some("null".into()),
                Some("{}".into()),
                Some("next".into())
            ])
        );
        assert!(rows.next(5, true)?.is_none());
        Ok(())
    }

    #[test]
    fn direct_decoder_rejects_cell_row_and_width_before_ownership() -> Result<()> {
        let oversized = "x".repeat(budget::MAX_CELL_BYTES + 1);
        let mut rows = Rows::new(serde_json::value::to_raw_value(&vec![vec![oversized]])?)?;
        assert!(
            rows.next(1, true)
                .unwrap_err()
                .to_string()
                .contains("8 MiB")
        );
        let cell = "x".repeat(budget::MAX_CELL_BYTES);
        let mut rows = Rows::new(serde_json::value::to_raw_value(&vec![vec![&cell, &cell]])?)?;
        assert!(
            rows.next(2, true)
                .unwrap_err()
                .to_string()
                .contains("16 MiB")
        );
        for (data, width) in [("[[1,2]]", 1), ("[[1]]", 2)] {
            let mut rows = Rows::new(serde_json::from_str(data)?)?;
            assert!(rows.next(width, true).is_err());
        }
        Ok(())
    }

    #[test]
    fn schema_limits_count_columns_and_owned_text() -> Result<()> {
        let descriptors = vec![serde_json::json!({"name":"x","type":"bigint"}); MAX_COLUMNS];
        assert_eq!(
            columns(&serde_json::value::to_raw_value(&descriptors)?)?.len(),
            MAX_COLUMNS
        );
        let mut extra = descriptors;
        extra.push(serde_json::json!({"name":"overflow","type":"bigint"}));
        assert!(columns(&serde_json::value::to_raw_value(&extra)?).is_err());
        let wide = vec![serde_json::json!({"name":"x".repeat(1024),"type":"varchar"}); 1024];
        assert!(columns(&serde_json::value::to_raw_value(&wide)?).is_err());
        for descriptor in [
            serde_json::json!({"name":"x".repeat(1025),"type":"bigint"}),
            serde_json::json!({"name":"x","type":"t".repeat(4097)}),
        ] {
            assert!(columns(&serde_json::value::to_raw_value(&vec![descriptor])?).is_err());
        }
        Ok(())
    }

    #[test]
    fn large_pages_decode_and_check_row_width_on_demand() -> Result<()> {
        let page = format!("[{}]", "[null],".repeat(100_000).trim_end_matches(','));
        let mut rows = Rows::new(serde_json::from_str(&page)?)?;
        assert_eq!(rows.next(1, true)?, Some(vec![None]));
        assert!(rows.next(2, true).is_err());
        Ok(())
    }

    #[test]
    fn from_json_bytes_rejects_malformed_row_separators() -> Result<()> {
        for bad in [
            "[[1][2]]",
            "[[1],]",
            "[,]",
            "[[1]], [2]",
            "[[1]] extra",
            "[[1]]\u{00A0}",
            "[[1]\x0c,[2]]",
        ] {
            let mut rows = Rows::from_json_bytes(bad.as_bytes().to_vec())?;
            let mut outcome = Ok(());
            loop {
                match rows.next(1, true) {
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(err) => {
                        outcome = Err(err);
                        break;
                    }
                }
            }
            assert!(
                outcome.is_err(),
                "expected error for malformed JSON {bad:?}"
            );
        }
        assert!(Rows::from_json_bytes("\u{00A0}[[1]]".as_bytes().to_vec()).is_err());
        let mut empty = Rows::from_json_bytes(b" [ ] ".to_vec())?;
        assert_eq!(empty.next(1, true)?, None);
        assert_eq!(empty.next(1, true)?, None);
        let mut valid = Rows::from_json_bytes(b"[[1], [2]]".to_vec())?;
        assert_eq!(valid.next(1, true)?, Some(vec![Some("1".into())]));
        assert_eq!(valid.next(1, true)?, Some(vec![Some("2".into())]));
        assert_eq!(valid.next(1, true)?, None);
        Ok(())
    }
}
