//! The parser of `manifest.json`. It reads the file in one pass with typed
//! structs that borrow from the input, and it skips the large parts that Qrow
//! does not need, like macros, without allocation.

use super::{
    Column, Entry, Exposure, Index, Kind, MANIFEST_SCHEMA_VERSION, Metric, SemanticModel,
    SemanticPart, Span, Symbols, Test,
};
use serde::{
    Deserialize, Deserializer,
    de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{borrow::Cow, collections::HashMap, fmt};

/// The largest JSON text of test arguments or metric parameters that the
/// index keeps.
const MAX_JSON_FIELD_BYTES: usize = 4 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    /// The file is a manifest of another schema version.
    UnsupportedVersion(String),
    /// The file is not a valid manifest.
    Invalid(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(version) => write!(
                formatter,
                "Unsupported manifest version {version}: Qrow reads manifest v{MANIFEST_SCHEMA_VERSION} (dbt 1.8 and later)"
            ),
            Self::Invalid(message) => write!(formatter, "The manifest is not valid: {message}"),
        }
    }
}

impl std::error::Error for ParseError {}

/// The marker of an unsupported version in a serde error, so that the error
/// survives the JSON parser.
const VERSION_MARKER: &str = "qrow-unsupported-manifest-version:";

/// Parse a manifest. `bytes` is the complete file.
pub fn parse(bytes: &[u8]) -> Result<Index, ParseError> {
    let mut builder = Builder::default();
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let result = ManifestSeed {
        builder: &mut builder,
        base: bytes.as_ptr() as usize,
    }
    .deserialize(&mut deserializer)
    .and_then(|()| deserializer.end());
    if let Err(error) = result {
        let message = error.to_string();
        return Err(match message.strip_prefix(VERSION_MARKER) {
            Some(rest) => ParseError::UnsupportedVersion(
                rest.split(" at line").next().unwrap_or(rest).to_owned(),
            ),
            None => ParseError::Invalid(message),
        });
    }
    builder.finish()
}

/// A string that borrows from the input when it has no escapes.
#[derive(Deserialize)]
#[serde(transparent)]
struct Str<'a>(#[serde(borrow)] Cow<'a, str>);

impl Str<'_> {
    fn boxed(&self) -> Box<str> {
        self.0.as_ref().into()
    }
}

fn boxed(text: &Option<Str<'_>>) -> Option<Box<str>> {
    text.as_ref()
        .map(Str::boxed)
        .filter(|text| !text.is_empty())
}

#[derive(Deserialize)]
struct Metadata<'a> {
    #[serde(borrow, default)]
    dbt_schema_version: Option<Str<'a>>,
    #[serde(borrow, default)]
    dbt_version: Option<Str<'a>>,
    #[serde(borrow, default)]
    generated_at: Option<Str<'a>>,
    #[serde(borrow, default)]
    project_name: Option<Str<'a>>,
    #[serde(borrow, default)]
    adapter_type: Option<Str<'a>>,
}

#[derive(Default, Deserialize)]
struct Config<'a> {
    #[serde(borrow, default)]
    materialized: Option<Str<'a>>,
    #[serde(default)]
    enabled: Option<bool>,
}

#[derive(Default, Deserialize)]
struct DependsOn<'a> {
    #[serde(borrow, default)]
    nodes: Vec<Str<'a>>,
}

#[derive(Deserialize)]
struct RawColumn<'a> {
    #[serde(borrow)]
    name: Str<'a>,
    #[serde(borrow, default)]
    description: Option<Str<'a>>,
    #[serde(borrow, default)]
    data_type: Option<Str<'a>>,
}

#[derive(Deserialize)]
struct TestMetadata<'a> {
    #[serde(borrow)]
    name: Str<'a>,
    #[serde(borrow, default, deserialize_with = "map_entries")]
    kwargs: Vec<(Str<'a>, &'a RawValue)>,
}

/// The fields of a node that Qrow reads. serde skips the other fields.
#[derive(Deserialize)]
struct RawNode<'a> {
    #[serde(borrow)]
    unique_id: Str<'a>,
    #[serde(borrow)]
    resource_type: Str<'a>,
    #[serde(borrow, default)]
    name: Option<Str<'a>>,
    #[serde(borrow, default)]
    package_name: Option<Str<'a>>,
    #[serde(borrow, default)]
    database: Option<Str<'a>>,
    #[serde(borrow, default)]
    schema: Option<Str<'a>>,
    #[serde(borrow, default)]
    alias: Option<Str<'a>>,
    #[serde(borrow, default)]
    identifier: Option<Str<'a>>,
    #[serde(borrow, default)]
    relation_name: Option<Str<'a>>,
    #[serde(borrow, default)]
    description: Option<Str<'a>>,
    #[serde(borrow, default)]
    tags: Tags<'a>,
    #[serde(borrow, default)]
    config: Config<'a>,
    #[serde(borrow, default, deserialize_with = "map_values")]
    columns: Vec<RawColumn<'a>>,
    #[serde(borrow, default)]
    depends_on: DependsOn<'a>,
    #[serde(borrow, default)]
    original_file_path: Option<Str<'a>>,
    #[serde(borrow, default)]
    compiled_path: Option<Str<'a>>,
    #[serde(borrow, default)]
    raw_code: Option<&'a RawValue>,
    #[serde(borrow, default)]
    compiled_code: Option<&'a RawValue>,
    #[serde(borrow, default)]
    source_name: Option<Str<'a>>,
    #[serde(borrow, default)]
    loader: Option<Str<'a>>,
    #[serde(borrow, default)]
    attached_node: Option<Str<'a>>,
    #[serde(borrow, default)]
    column_name: Option<Str<'a>>,
    #[serde(borrow, default)]
    test_metadata: Option<TestMetadata<'a>>,
}

/// Tags: a list, or one string in some older files.
#[derive(Default)]
struct Tags<'a>(Vec<Str<'a>>);

impl<'de: 'a, 'a> Deserialize<'de> for Tags<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TagsVisitor<'a>(std::marker::PhantomData<&'a ()>);

        impl<'de: 'a, 'a> Visitor<'de> for TagsVisitor<'a> {
            type Value = Tags<'a>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a tag string, list of tag strings, or null")
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(Tags(Vec::new()))
            }

            fn visit_borrowed_str<E: de::Error>(self, value: &'de str) -> Result<Self::Value, E> {
                Ok(Tags(vec![Str(Cow::Borrowed(value))]))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(Tags(vec![Str(Cow::Owned(value.to_owned()))]))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(Tags(vec![Str(Cow::Owned(value))]))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut tags = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(tag) = seq.next_element::<Str<'de>>()? {
                    tags.push(tag);
                }
                Ok(Tags(tags))
            }
        }

        deserializer.deserialize_any(TagsVisitor(std::marker::PhantomData))
    }
}

#[derive(Deserialize)]
struct RawPart<'a> {
    #[serde(borrow)]
    name: Str<'a>,
    #[serde(borrow, default, rename = "type")]
    kind: Option<Str<'a>>,
    #[serde(borrow, default)]
    agg: Option<Str<'a>>,
    #[serde(borrow, default)]
    expr: Option<Str<'a>>,
    #[serde(borrow, default)]
    description: Option<Str<'a>>,
}

#[derive(Default, Deserialize)]
struct Defaults<'a> {
    #[serde(borrow, default)]
    agg_time_dimension: Option<Str<'a>>,
}

#[derive(Deserialize)]
struct RawSemanticModel<'a> {
    #[serde(borrow)]
    name: Str<'a>,
    #[serde(borrow, default)]
    description: Option<Str<'a>>,
    #[serde(borrow, default)]
    defaults: Option<Defaults<'a>>,
    #[serde(borrow, default)]
    entities: Vec<RawPart<'a>>,
    #[serde(borrow, default)]
    dimensions: Vec<RawPart<'a>>,
    #[serde(borrow, default)]
    measures: Vec<RawPart<'a>>,
    #[serde(borrow, default)]
    depends_on: DependsOn<'a>,
}

#[derive(Deserialize)]
struct RawMetric<'a> {
    #[serde(borrow)]
    name: Str<'a>,
    #[serde(borrow, default)]
    label: Option<Str<'a>>,
    #[serde(borrow, default)]
    description: Option<Str<'a>>,
    #[serde(borrow, default, rename = "type")]
    kind: Option<Str<'a>>,
    #[serde(borrow, default)]
    type_params: Option<&'a RawValue>,
    #[serde(borrow, default)]
    filter: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Owner<'a> {
    #[serde(borrow, default)]
    name: Option<Str<'a>>,
    #[serde(borrow, default)]
    email: Option<Str<'a>>,
}

#[derive(Deserialize)]
struct RawExposure<'a> {
    #[serde(borrow)]
    name: Str<'a>,
    #[serde(borrow, default, rename = "type")]
    kind: Option<Str<'a>>,
    #[serde(borrow, default)]
    label: Option<Str<'a>>,
    #[serde(borrow, default)]
    description: Option<Str<'a>>,
    #[serde(borrow, default)]
    owner: Option<Owner<'a>>,
    #[serde(borrow, default)]
    url: Option<Str<'a>>,
    #[serde(borrow, default)]
    depends_on: DependsOn<'a>,
}

/// The values of a JSON object, in order, without its keys.
fn map_values<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Values<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Values<T> {
        type Value = Vec<T>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object")
        }
        fn visit_unit<E: de::Error>(self) -> Result<Vec<T>, E> {
            Ok(Vec::new())
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Vec<T>, A::Error> {
            let mut values = Vec::with_capacity(map.size_hint().unwrap_or(0));
            while let Some((IgnoredAny, value)) = map.next_entry::<IgnoredAny, T>()? {
                values.push(value);
            }
            Ok(values)
        }
    }
    deserializer.deserialize_any(Values(std::marker::PhantomData))
}

/// The entries of a JSON object, in order.
fn map_entries<'de, D, K, V>(deserializer: D) -> Result<Vec<(K, V)>, D::Error>
where
    D: Deserializer<'de>,
    K: Deserialize<'de>,
    V: Deserialize<'de>,
{
    struct Entries<K, V>(std::marker::PhantomData<(K, V)>);
    impl<'de, K: Deserialize<'de>, V: Deserialize<'de>> Visitor<'de> for Entries<K, V> {
        type Value = Vec<(K, V)>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object")
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0));
            while let Some(entry) = map.next_entry()? {
                entries.push(entry);
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_any(Entries(std::marker::PhantomData))
}

/// An entry before the index knows the positions of the other entries.
struct Pending<'a> {
    entry: Entry,
    parents: Vec<Cow<'a, str>>,
}

struct PendingTest<'a> {
    test: Test,
    attached: Option<Cow<'a, str>>,
    depends_on: Vec<Cow<'a, str>>,
    model_text: Option<Cow<'a, str>>,
}

#[derive(Default)]
struct Builder<'a> {
    symbols: Symbols,
    project: Option<Box<str>>,
    dbt_version: Box<str>,
    generated_at: Box<str>,
    adapter: Box<str>,
    saw_metadata: bool,
    has_compiled_code: bool,
    entries: Vec<Pending<'a>>,
    tests: Vec<PendingTest<'a>>,
    semantic_models: Vec<(SemanticModel, Vec<Cow<'a, str>>)>,
    metrics: Vec<Metric>,
    exposures: Vec<(Exposure, Vec<Cow<'a, str>>)>,
}

fn parse_json_str<'a>(raw: &'a RawValue) -> Option<Cow<'a, str>> {
    let text = raw.get();
    let inner = text.strip_prefix('"')?.strip_suffix('"')?;
    if !inner.as_bytes().contains(&b'\\') {
        Some(Cow::Borrowed(inner))
    } else {
        serde_json::from_str::<String>(text).ok().map(Cow::Owned)
    }
}

fn needs_json_value_normalization(text: &str) -> bool {
    let first = text.as_bytes().first().copied();
    matches!(first, Some(b'{' | b'['))
        || (first == Some(b'"') && text.as_bytes().contains(&b'\\'))
        || (matches!(first, Some(b'-' | b'0'..=b'9'))
            && (text == "-0"
                || text
                    .as_bytes()
                    .iter()
                    .any(|&b| matches!(b, b'e' | b'E' | b'.'))))
}

fn parse_accepted_values(raw: &RawValue) -> Vec<Box<str>> {
    struct ValuesVisitor;
    impl<'de> Visitor<'de> for ValuesVisitor {
        type Value = Vec<Box<str>>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a sequence of accepted values")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut values = Vec::with_capacity(seq.size_hint().unwrap_or(0));
            while let Some(raw) = seq.next_element::<&'de RawValue>()? {
                let text = raw.get();
                if text.starts_with('"') {
                    let s =
                        parse_json_str(raw).ok_or_else(|| de::Error::custom("invalid string"))?;
                    values.push(s.as_ref().into());
                } else if needs_json_value_normalization(text) {
                    let value: serde_json::Value =
                        serde_json::from_str(text).map_err(de::Error::custom)?;
                    values.push(value.to_string().into());
                } else {
                    values.push(text.into());
                }
            }
            Ok(values)
        }
    }
    let mut de = serde_json::Deserializer::from_str(raw.get());
    de.deserialize_seq(ValuesVisitor).unwrap_or_default()
}

fn push_json_key(out: &mut String, key: &str) {
    if !key
        .as_bytes()
        .iter()
        .any(|&b| b < 0x20 || b == b'"' || b == b'\\')
    {
        out.push('"');
        out.push_str(key);
        out.push('"');
    } else if let Ok(encoded) = serde_json::to_string(key) {
        out.push_str(&encoded);
    }
}

fn format_other_kwargs(entries: &[(&str, &RawValue)]) -> Option<Box<str>> {
    let mut out = String::new();
    out.push('{');
    let mut written = 0usize;
    for (key, raw) in entries.iter() {
        let text = raw.get();
        let formatted = if needs_json_value_normalization(text) {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
                continue;
            };
            Cow::Owned(value.to_string())
        } else {
            Cow::Borrowed(text)
        };
        if written > 0 {
            out.push(',');
        }
        push_json_key(&mut out, key);
        out.push(':');
        out.push_str(&formatted);
        written += 1;
        if out.len() >= MAX_JSON_FIELD_BYTES {
            return None;
        }
    }
    if written == 0 {
        return None;
    }
    out.push('}');
    (out.len() <= MAX_JSON_FIELD_BYTES).then(|| out.into())
}

impl<'a> Builder<'a> {
    fn metadata(&mut self, metadata: Metadata<'_>) -> Result<(), String> {
        let version = metadata
            .dbt_schema_version
            .as_ref()
            .map(|version| version.0.as_ref())
            .unwrap_or_default();
        let number = version
            .rsplit('/')
            .next()
            .and_then(|file| file.strip_suffix(".json"))
            .and_then(|file| file.strip_prefix('v'));
        if !version.contains("/manifest/") || number.is_none() {
            return Err(format!(
                "{VERSION_MARKER}{}",
                if version.is_empty() {
                    "unknown"
                } else {
                    version
                }
            ));
        }
        if number != Some(&MANIFEST_SCHEMA_VERSION.to_string()) {
            return Err(format!("{VERSION_MARKER}v{}", number.unwrap_or_default()));
        }
        self.saw_metadata = true;
        self.project = metadata.project_name.as_ref().map(Str::boxed);
        self.dbt_version = metadata
            .dbt_version
            .as_ref()
            .map(Str::boxed)
            .unwrap_or_default();
        self.generated_at = metadata
            .generated_at
            .as_ref()
            .map(Str::boxed)
            .unwrap_or_default();
        self.adapter = metadata
            .adapter_type
            .as_ref()
            .map(Str::boxed)
            .unwrap_or_default();
        Ok(())
    }

    fn node(&mut self, node: RawNode<'a>, base: usize) {
        let kind = match node.resource_type.0.as_ref() {
            "model" => Kind::Model,
            "seed" => Kind::Seed,
            "snapshot" => Kind::Snapshot,
            "source" => Kind::Source,
            "test" => return self.test(node),
            _ => return,
        };
        if node.config.enabled == Some(false) {
            return;
        }
        let span = |raw: Option<&RawValue>| {
            raw.filter(|raw| raw.get().starts_with('"') && raw.get().len() > 2)
                .map(|raw| Span {
                    start: (raw.get().as_ptr() as usize - base) as u64,
                    len: raw.get().len() as u32,
                })
        };
        let compiled_code = span(node.compiled_code);
        self.has_compiled_code |= compiled_code.is_some();
        let symbols = &mut self.symbols;
        let identifier = match kind {
            Kind::Source => node.identifier.as_ref().or(node.name.as_ref()),
            _ => node.alias.as_ref().or(node.name.as_ref()),
        };
        let entry = Entry {
            unique_id: node.unique_id.boxed(),
            kind,
            name: node.name.as_ref().map(Str::boxed).unwrap_or_default(),
            package: symbols.intern(node.package_name.as_ref().map_or("", |p| &p.0)),
            database: node
                .database
                .as_ref()
                .filter(|database| !database.0.is_empty())
                .map(|database| symbols.intern(&database.0)),
            schema: symbols.intern(node.schema.as_ref().map_or("", |s| &s.0)),
            identifier: identifier.map(Str::boxed).unwrap_or_default(),
            relation_name: boxed(&node.relation_name),
            materialized: match kind {
                Kind::Source => None,
                _ => node
                    .config
                    .materialized
                    .as_ref()
                    .map(|m| symbols.intern(&m.0)),
            },
            description: node
                .description
                .as_ref()
                .map(Str::boxed)
                .unwrap_or_default(),
            tags: node
                .tags
                .0
                .iter()
                .map(|tag| symbols.intern(&tag.0))
                .collect(),
            columns: node
                .columns
                .iter()
                .map(|column| Column {
                    name: column.name.boxed(),
                    description: column
                        .description
                        .as_ref()
                        .map(Str::boxed)
                        .unwrap_or_default(),
                    data_type: column
                        .data_type
                        .as_ref()
                        .filter(|data_type| !data_type.0.is_empty())
                        .map(|data_type| symbols.intern(&data_type.0)),
                })
                .collect(),
            parents: Vec::new(),
            path: node
                .original_file_path
                .as_ref()
                .map(Str::boxed)
                .unwrap_or_default(),
            compiled_path: boxed(&node.compiled_path),
            source_name: node.source_name.as_ref().map(|s| symbols.intern(&s.0)),
            loader: node
                .loader
                .as_ref()
                .filter(|loader| !loader.0.is_empty())
                .map(|loader| symbols.intern(&loader.0)),
            raw_code: span(node.raw_code),
            compiled_code,
        };
        self.entries.push(Pending {
            entry,
            parents: node.depends_on.nodes.into_iter().map(|s| s.0).collect(),
        });
    }

    fn test(&mut self, node: RawNode<'a>) {
        let Some(metadata) = node.test_metadata else {
            // A singular test has no metadata about its meaning.
            return;
        };
        if node.config.enabled == Some(false) {
            return;
        }
        let mut test = Test {
            name: self.symbols.intern(&metadata.name.0),
            entry: 0,
            column: boxed(&node.column_name),
            values: Vec::new(),
            to: None,
            to_text: None,
            field: None,
            arguments: None,
        };
        let mut model_text = None;
        let mut others: Vec<(&str, &RawValue)> = Vec::new();
        let mut other_index: Option<HashMap<&str, usize>> = None;
        let mut other_min_bytes: usize = 1; // "{" + "}" minus one comma
        let mut others_oversized = false;
        for (key, value) in &metadata.kwargs {
            match key.0.as_ref() {
                "model" => model_text = parse_json_str(value),
                "column_name" => {}
                "values" => test.values = parse_accepted_values(value),
                "to" => test.to_text = parse_json_str(value).map(|s| s.as_ref().into()),
                "field" => test.field = parse_json_str(value).map(|s| s.as_ref().into()),
                key => {
                    if others_oversized {
                        continue;
                    }
                    let text = value.get();
                    // Skip values that fail JSON decoding (e.g. lone surrogates),
                    // matching serde_json::Value parsing without overwriting a prior valid entry.
                    if needs_json_value_normalization(text)
                        && serde_json::from_str::<serde_json::Value>(text).is_err()
                    {
                        continue;
                    }
                    if let Some(index_map) = &mut other_index {
                        if let Some(&idx) = index_map.get(key) {
                            others[idx].1 = *value;
                        } else {
                            let idx = others.len();
                            others.push((key, *value));
                            index_map.insert(key, idx);
                            other_min_bytes += key.len() + 5;
                            if other_min_bytes > MAX_JSON_FIELD_BYTES {
                                others_oversized = true;
                                others.clear();
                                other_index = None;
                            }
                        }
                    } else if let Some((_, existing)) = others.iter_mut().find(|(k, _)| *k == key) {
                        *existing = *value;
                    } else {
                        others.push((key, *value));
                        other_min_bytes += key.len() + 5;
                        if other_min_bytes > MAX_JSON_FIELD_BYTES {
                            others_oversized = true;
                            others.clear();
                        } else if others.len() == 16 {
                            other_index = Some(
                                others
                                    .iter()
                                    .enumerate()
                                    .map(|(i, (k, _))| (*k, i))
                                    .collect(),
                            );
                        }
                    }
                }
            }
        }
        if !others_oversized && !others.is_empty() {
            test.arguments = format_other_kwargs(&others);
        }
        self.tests.push(PendingTest {
            test,
            attached: node.attached_node.map(|s| s.0).filter(|s| !s.is_empty()),
            depends_on: node.depends_on.nodes.into_iter().map(|s| s.0).collect(),
            model_text,
        });
    }

    fn semantic_model(&mut self, model: RawSemanticModel<'a>) {
        let symbols = &mut self.symbols;
        let mut part = |part: &RawPart<'_>| SemanticPart {
            name: part.name.boxed(),
            kind: part
                .agg
                .as_ref()
                .or(part.kind.as_ref())
                .map(|kind| symbols.intern(&kind.0)),
            expr: boxed(&part.expr),
            description: boxed(&part.description),
        };
        let semantic = SemanticModel {
            name: model.name.boxed(),
            description: model
                .description
                .as_ref()
                .map(Str::boxed)
                .unwrap_or_default(),
            entry: None,
            agg_time_dimension: model
                .defaults
                .as_ref()
                .and_then(|defaults| boxed(&defaults.agg_time_dimension)),
            entities: model.entities.iter().map(&mut part).collect(),
            dimensions: model.dimensions.iter().map(&mut part).collect(),
            measures: model.measures.iter().map(&mut part).collect(),
        };
        let parents = model.depends_on.nodes.into_iter().map(|s| s.0).collect();
        self.semantic_models.push((semantic, parents));
    }

    fn metric(&mut self, metric: RawMetric<'_>) {
        let small = |raw: Option<&RawValue>| {
            raw.map(RawValue::get)
                .filter(|text| *text != "null" && text.len() <= MAX_JSON_FIELD_BYTES)
                .map(Box::from)
        };
        self.metrics.push(Metric {
            name: metric.name.boxed(),
            label: boxed(&metric.label),
            description: metric
                .description
                .as_ref()
                .map(Str::boxed)
                .unwrap_or_default(),
            kind: metric
                .kind
                .as_ref()
                .map(|kind| self.symbols.intern(&kind.0)),
            type_params: small(metric.type_params),
            filter: small(metric.filter),
        });
    }

    fn exposure(&mut self, exposure: RawExposure<'a>) {
        let owner = exposure
            .owner
            .as_ref()
            .and_then(|owner| boxed(&owner.name).or_else(|| boxed(&owner.email)));
        let value = Exposure {
            name: exposure.name.boxed(),
            kind: exposure
                .kind
                .as_ref()
                .map(|kind| self.symbols.intern(&kind.0)),
            label: boxed(&exposure.label),
            description: exposure
                .description
                .as_ref()
                .map(Str::boxed)
                .unwrap_or_default(),
            owner,
            url: boxed(&exposure.url),
            parents: Vec::new(),
        };
        let parents = exposure.depends_on.nodes.into_iter().map(|s| s.0).collect();
        self.exposures.push((value, parents));
    }

    fn finish(mut self) -> Result<Index, ParseError> {
        if !self.saw_metadata {
            return Err(ParseError::Invalid(
                "it has no metadata. Select the manifest.json file that dbt writes.".into(),
            ));
        }
        self.entries
            .sort_unstable_by(|a, b| a.entry.unique_id.cmp(&b.entry.unique_id));
        self.entries
            .dedup_by(|a, b| a.entry.unique_id == b.entry.unique_id);
        let positions: HashMap<&str, u32> = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, pending)| (&*pending.entry.unique_id, index as u32))
            .collect();
        let resolve = |ids: &[Cow<'a, str>]| -> Vec<u32> {
            let mut found: Vec<u32> = ids
                .iter()
                .filter_map(|id| positions.get(id.as_ref()).copied())
                .collect();
            found.sort_unstable();
            found.dedup();
            found
        };
        let parents: Vec<Vec<u32>> = self
            .entries
            .iter()
            .map(|pending| resolve(&pending.parents))
            .collect();
        let mut children = vec![Vec::new(); self.entries.len()];
        for (index, entry_parents) in parents.iter().enumerate() {
            for parent in entry_parents {
                children[*parent as usize].push(index as u32);
            }
        }
        let mut tests = Vec::with_capacity(self.tests.len());
        for pending in self.tests {
            let mut test = pending.test;
            let candidates = resolve(&pending.depends_on);
            let symbols = &self.symbols.list;
            // The dependency that a reference names, preferably not
            // `except`. A dynamic reference names the only dependency other
            // than `except`, or `except` when it is the only dependency.
            let named = |text: Option<&str>, except: Option<u32>| {
                let others = candidates.iter().copied().filter(|&c| Some(c) != except);
                match text.and_then(reference)? {
                    Reference::Dynamic => {
                        let others: Vec<u32> = others.collect();
                        match others.as_slice() {
                            [only] => Some(*only),
                            [] => except.filter(|except| candidates.contains(except)),
                            _ => None,
                        }
                    }
                    reference => {
                        let names = |&candidate: &u32| {
                            reference.names(&self.entries[candidate as usize].entry, symbols)
                        };
                        others.clone().find(names).or_else(|| except.filter(names))
                    }
                }
            };
            let attached = pending
                .attached
                .as_deref()
                .and_then(|id| positions.get(id).copied())
                .or_else(|| {
                    // Tests of sources have no attached node: the tested
                    // entry is the dependency that the model argument names.
                    named(pending.model_text.as_deref(), None).or(match candidates.as_slice() {
                        [only] => Some(*only),
                        _ => None,
                    })
                });
            let Some(attached) = attached else {
                continue;
            };
            test.entry = attached;
            // The target of a relationship, when it is a `ref()` or a
            // `source()` of the project. It is the tested entry itself when
            // the relationship refers to its own table.
            test.to = named(test.to_text.as_deref(), Some(attached));
            tests.push(test);
        }
        tests.sort_by_key(|test| test.entry);
        let semantic_models = self
            .semantic_models
            .into_iter()
            .map(|(mut model, parents)| {
                model.entry = resolve(&parents).first().copied();
                model
            })
            .collect();
        let exposures = self
            .exposures
            .into_iter()
            .map(|(mut exposure, parents)| {
                exposure.parents = resolve(&parents);
                exposure
            })
            .collect();
        drop(positions);
        let entries = self
            .entries
            .into_iter()
            .zip(parents)
            .map(|(pending, parents)| Entry {
                parents,
                ..pending.entry
            })
            .collect();
        Ok(Index {
            project: self.project.unwrap_or_default(),
            dbt_version: self.dbt_version,
            generated_at: self.generated_at,
            adapter: self.adapter,
            has_compiled_code: self.has_compiled_code,
            symbols: self.symbols.list,
            entries,
            tests,
            children,
            semantic_models,
            metrics: self.metrics,
            exposures,
        })
    }
}

/// A `ref()` or `source()` call in the text of a test argument.
#[derive(Debug, PartialEq)]
enum Reference<'a> {
    Model {
        package: Option<&'a str>,
        name: &'a str,
        version: Option<&'a str>,
    },
    Source(&'a str, &'a str),
    /// A call with arguments that are not literal text, like
    /// `ref(var('model'))`.
    Dynamic,
}

impl Reference<'_> {
    fn names(&self, entry: &Entry, symbols: &[Box<str>]) -> bool {
        let symbol = |symbol: super::Symbol| &*symbols[symbol.0 as usize];
        match *self {
            Self::Model {
                package,
                name,
                version,
            } => {
                entry.kind != Kind::Source
                    && &*entry.name == name
                    && package.is_none_or(|package| symbol(entry.package) == package)
                    && version.is_none_or(|version| {
                        entry
                            .unique_id
                            .strip_suffix(version)
                            .is_some_and(|id| id.ends_with(".v"))
                    })
            }
            Self::Source(source, table) => {
                entry.kind == Kind::Source
                    && &*entry.name == table
                    && entry.source_name.is_some_and(|name| symbol(name) == source)
            }
            Self::Dynamic => false,
        }
    }
}

/// The first `ref()` or `source()` call in `text`, for example in
/// `{{ get_where_subquery(source('raw', 'orders')) }}`. `ref('package',
/// 'model', v=2)` names version 2 of the model in the package.
fn reference(text: &str) -> Option<Reference<'_>> {
    for (open, _) in text.match_indices('(') {
        let head = text[..open].trim_end();
        let start = head
            .char_indices()
            .rev()
            .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_'))
            .map_or(0, |(at, c)| at + c.len_utf8());
        let function = &head[start..];
        if function != "ref" && function != "source" {
            continue;
        }
        let mut arguments = Vec::new();
        let mut version = None;
        let mut rest = text[open + 1..].trim_start();
        loop {
            let keyword = ["version", "v"].iter().find_map(|key| {
                let after = rest.strip_prefix(key)?.trim_start();
                after
                    .strip_prefix('=')
                    .filter(|after| !after.starts_with('='))
            });
            let (value, after) = match keyword.unwrap_or(rest).trim_start() {
                text if text.starts_with(['\'', '"']) => {
                    let quote = &text[..1];
                    let Some(end) = text[1..].find(quote) else {
                        break;
                    };
                    (&text[1..1 + end], &text[2 + end..])
                }
                // A number. A variable makes the call dynamic.
                text if keyword.is_some() => {
                    let end = text
                        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                        .unwrap_or(text.len());
                    if end == 0 {
                        break;
                    }
                    (&text[..end], &text[end..])
                }
                _ => break,
            };
            match keyword {
                Some(_) => version = Some(value),
                None => arguments.push(value),
            }
            rest = after.trim_start();
            match rest.strip_prefix(',') {
                Some(next) => rest = next.trim_start(),
                None => break,
            }
        }
        if !rest.starts_with(')') {
            return Some(Reference::Dynamic);
        }
        return Some(match (function, arguments.as_slice()) {
            ("ref", [name]) => Reference::Model {
                package: None,
                name,
                version,
            },
            ("ref", [package, name]) => Reference::Model {
                package: Some(package),
                name,
                version,
            },
            ("source", [source, table]) => Reference::Source(source, table),
            _ => Reference::Dynamic,
        });
    }
    None
}

struct ManifestSeed<'b, 'a> {
    builder: &'b mut Builder<'a>,
    base: usize,
}

impl<'de> DeserializeSeed<'de> for ManifestSeed<'_, 'de> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for ManifestSeed<'_, 'de> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a dbt manifest object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let builder = self.builder;
        while let Some(key) = map.next_key::<Str<'de>>()? {
            match key.0.as_ref() {
                "metadata" => {
                    let metadata: Metadata<'de> = map.next_value()?;
                    builder.metadata(metadata).map_err(de::Error::custom)?;
                }
                "nodes" | "sources" => map.next_value_seed(Each {
                    builder: &mut *builder,
                    base: self.base,
                    resource: std::marker::PhantomData,
                    visit: |builder: &mut Builder<'de>, node: RawNode<'de>, base| {
                        builder.node(node, base)
                    },
                })?,
                "semantic_models" => map.next_value_seed(Each {
                    builder: &mut *builder,
                    base: self.base,
                    resource: std::marker::PhantomData,
                    visit: |builder: &mut Builder<'de>, model: RawSemanticModel<'de>, _| {
                        builder.semantic_model(model)
                    },
                })?,
                "metrics" => map.next_value_seed(Each {
                    builder: &mut *builder,
                    base: self.base,
                    resource: std::marker::PhantomData,
                    visit: |builder: &mut Builder<'de>, metric: RawMetric<'de>, _| {
                        builder.metric(metric)
                    },
                })?,
                "exposures" => map.next_value_seed(Each {
                    builder: &mut *builder,
                    base: self.base,
                    resource: std::marker::PhantomData,
                    visit: |builder: &mut Builder<'de>, exposure: RawExposure<'de>, _| {
                        builder.exposure(exposure)
                    },
                })?,
                // Macros, docs, the parent and child maps, disabled nodes,
                // and other parts that the index does not use.
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(())
    }
}

/// Visits the values of an object of resources one at a time, so that only
/// one resource is in memory at a time.
struct Each<'b, 'a, F, T> {
    builder: &'b mut Builder<'a>,
    base: usize,
    visit: F,
    resource: std::marker::PhantomData<fn() -> T>,
}

impl<'de, T, F> DeserializeSeed<'de> for Each<'_, 'de, F, T>
where
    T: Deserialize<'de>,
    F: FnMut(&mut Builder<'de>, T, usize),
{
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de, T, F> Visitor<'de> for Each<'_, 'de, F, T>
where
    T: Deserialize<'de>,
    F: FnMut(&mut Builder<'de>, T, usize),
{
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an object of dbt resources")
    }

    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let Self {
            builder,
            base,
            mut visit,
            ..
        } = self;
        while let Some(value) = seq.next_element::<T>()? {
            visit(builder, value, base);
        }
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let Self {
            builder,
            base,
            mut visit,
            ..
        } = self;
        while let Some((IgnoredAny, value)) = map.next_entry::<IgnoredAny, T>()? {
            visit(builder, value, base);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Reference, reference};

    #[test]
    fn references_name_a_model_or_a_source() {
        let model = |package, name, version| {
            Some(Reference::Model {
                package,
                name,
                version,
            })
        };
        let cases = [
            ("ref('orders')", model(None, "orders", None)),
            (
                "ref(\"lake\", \"orders\", v=2)",
                model(Some("lake"), "orders", Some("2")),
            ),
            (
                "ref('orders', version='3')",
                model(None, "orders", Some("3")),
            ),
            ("ref('orders', v = 2)", model(None, "orders", Some("2"))),
            (
                "ref('orders', version= 1.5 )",
                model(None, "orders", Some("1.5")),
            ),
            ("ref('orders', v=selected)", Some(Reference::Dynamic)),
            (
                "{{ get_where_subquery(source('raw', 'orders')) }}",
                Some(Reference::Source("raw", "orders")),
            ),
            (
                "{{ get_where_subquery(ref( 'orders' )) }}",
                model(None, "orders", None),
            ),
            ("filtré(ref('orders'))", model(None, "orders", None)),
            ("ref(var('customers_model'))", Some(Reference::Dynamic)),
            ("source('raw')", Some(Reference::Dynamic)),
            ("ref(", Some(Reference::Dynamic)),
            ("raw.customers", None),
            ("prefer(ref)", None),
        ];
        for (text, expected) in cases {
            assert_eq!(reference(text), expected, "{text}");
        }
    }

    #[test]
    fn test_kwargs_invalid_unicode_escape_and_oversized_kwargs() {
        let manifest = r#"{
            "metadata": {"dbt_schema_version": "https://schemas.getdbt.com/dbt/manifest/v12.json"},
            "nodes": {
                "model.p.m": {
                    "unique_id": "model.p.m",
                    "resource_type": "model",
                    "name": "m",
                    "schema": "s",
                    "database": "d"
                },
                "test.p.t1": {
                    "unique_id": "test.p.t1",
                    "resource_type": "test",
                    "name": "t1",
                    "attached_node": "model.p.m",
                    "column_name": "c",
                    "test_metadata": {
                        "name": "custom",
                        "kwargs": {"good": true, "bad": "\uD800", "values": ["ok", "\uD800"]}
                    }
                }
            }
        }"#;
        let index = super::parse(manifest.as_bytes()).expect("parse manifest");
        assert_eq!(index.tests.len(), 1);
        assert_eq!(index.tests[0].arguments.as_deref(), Some("{\"good\":true}"));
        assert!(index.tests[0].values.is_empty());

        let mut large_kwargs = String::from("{");
        for i in 0..2000 {
            if i > 0 {
                large_kwargs.push(',');
            }
            large_kwargs.push_str(&format!("\"k{i}\":{i}"));
        }
        large_kwargs.push('}');
        let oversized = format!(
            r#"{{
                "metadata": {{"dbt_schema_version": "https://schemas.getdbt.com/dbt/manifest/v12.json"}},
                "nodes": {{
                    "model.p.m": {{"unique_id": "model.p.m", "resource_type": "model", "name": "m", "schema": "s", "database": "d"}},
                    "test.p.t2": {{
                        "unique_id": "test.p.t2",
                        "resource_type": "test",
                        "name": "t2",
                        "attached_node": "model.p.m",
                        "test_metadata": {{"name": "custom", "kwargs": {large_kwargs}}}
                    }}
                }}
            }}"#
        );
        let index = super::parse(oversized.as_bytes()).expect("parse oversized");
        assert_eq!(index.tests.len(), 1);
        assert!(index.tests[0].arguments.is_none());

        let ordered = r#"{
            "metadata": {"dbt_schema_version": "https://schemas.getdbt.com/dbt/manifest/v12.json"},
            "nodes": {
                "model.p.m": {"unique_id": "model.p.m", "resource_type": "model", "name": "m", "schema": "s", "database": "d"},
                "test.p.t3": {
                    "unique_id": "test.p.t3",
                    "resource_type": "test",
                    "name": "t3",
                    "attached_node": "model.p.m",
                    "test_metadata": {"name": "custom", "kwargs": {"z": 1, "a": 2, "values": [-0, 1E2]}}
                }
            }
        }"#;
        let index = super::parse(ordered.as_bytes()).expect("parse ordered");
        assert_eq!(index.tests.len(), 1);
        assert_eq!(
            index.tests[0].arguments.as_deref(),
            Some("{\"z\":1,\"a\":2}")
        );
        let expected_vals: Vec<Box<str>> =
            serde_json::from_str::<Vec<serde_json::Value>>("[-0, 1E2]")
                .unwrap()
                .into_iter()
                .map(|v| v.to_string().into())
                .collect();
        assert_eq!(index.tests[0].values, expected_vals);
    }
}
