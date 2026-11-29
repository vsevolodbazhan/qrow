//! Find the catalog relation of each dbt resource of a connection.
//!
//! The schema mapping of the connection changes the dbt schema into a
//! catalog schema. Then the schema and the alias or identifier must name a
//! relation in the catalog. Letter case does not matter, like in Spark. The
//! database of a resource does not count: Spark has no database level above
//! schemas.

use super::{Entry, Index, Kind};
use crate::{catalog::Catalog, model::DbtProject};
use std::collections::HashMap;

/// Case-insensitive identities with case-distinct names excluded.
fn unique_names(names: impl IntoIterator<Item = String>) -> HashMap<String, String> {
    let mut unique: HashMap<String, Option<String>> = HashMap::new();
    for name in names {
        unique
            .entry(name.to_lowercase())
            .and_modify(|known| {
                if known.as_ref().is_some_and(|old| old != &name) {
                    *known = None;
                }
            })
            .or_insert(Some(name));
    }
    unique
        .into_iter()
        .filter_map(|(key, name)| name.map(|name| (key, name)))
        .collect()
}

/// The schema and relation names of a catalog, in lowercase, for lookups
/// without regard to letter case.
pub struct CatalogNames {
    /// The lowercase schema name, its name, and the lowercase names of its
    /// relations if the catalog has them.
    schemas: HashMap<String, (String, Option<HashMap<String, String>>)>,
}

impl CatalogNames {
    pub fn of(catalog: &Catalog) -> Self {
        let schemas = unique_names(catalog.schemas.keys().cloned())
            .into_iter()
            .map(|(key, name)| {
                let schema = &catalog.schemas[&name];
                let relations = schema
                    .relations
                    .as_ref()
                    .map(|relations| unique_names(relations.keys().cloned()));
                (key, (name, relations))
            })
            .collect();
        Self { schemas }
    }
}

/// Where the catalog has a dbt resource.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Match {
    /// The names of the relation in the catalog.
    Relation { schema: String, relation: String },
    /// The catalog has no schema with the mapped name.
    NoSchema,
    /// The schema has no relation with the name.
    NoRelation,
    /// The catalog has the schema, but not its relations yet.
    NotLoaded,
    /// The resource is not a relation, like an ephemeral model.
    NotARelation,
}

/// The catalog schema of `entry`, after the schema mapping.
pub fn mapped_schema(index: &Index, entry: &Entry, project: &DbtProject) -> String {
    project.map_schema(index.symbol(entry.schema)).into_owned()
}

/// Find the relation of `entry` in the catalog.
pub fn find(index: &Index, entry: &Entry, project: &DbtProject, names: &CatalogNames) -> Match {
    if is_ephemeral(entry) {
        return Match::NotARelation;
    }
    let schema = mapped_schema(index, entry, project);
    let schema_lower = schema.to_lowercase();
    let identifier_lower = entry.identifier.to_lowercase();
    if entry_for_lower(index, project, &schema_lower, &identifier_lower).is_none() {
        return Match::NoRelation;
    }
    find_catalog_lower(&schema_lower, &identifier_lower, names)
}

fn find_catalog_lower(schema_lower: &str, identifier_lower: &str, names: &CatalogNames) -> Match {
    let Some((schema_name, relations)) = names.schemas.get(schema_lower) else {
        return Match::NoSchema;
    };
    let Some(relations) = relations else {
        return Match::NotLoaded;
    };
    match relations.get(identifier_lower) {
        Some(relation) => Match::Relation {
            schema: schema_name.clone(),
            relation: relation.clone(),
        },
        None => Match::NoRelation,
    }
}

fn is_ephemeral(entry: &Entry) -> bool {
    entry.kind == Kind::Model && entry.relation_name.is_none()
}

/// Cached schema mappings per unique [`super::Symbol`], plus which lowercase
/// mapped schema names are unambiguous across all non-ephemeral entries.
struct SchemaCache {
    /// `symbol -> (mapped, mapped_lower, is_unique_case)`.
    by_symbol: HashMap<u32, (String, String, bool)>,
}

impl SchemaCache {
    fn build(index: &Index, project: &DbtProject) -> Self {
        let mut mapped_by_symbol: HashMap<u32, (String, String)> = HashMap::new();
        for entry in index.entries() {
            if is_ephemeral(entry) {
                continue;
            }
            mapped_by_symbol.entry(entry.schema.0).or_insert_with(|| {
                let mapped = mapped_schema(index, entry, project);
                let lower = mapped.to_lowercase();
                (mapped, lower)
            });
        }
        let mut unique: HashMap<String, Option<String>> =
            HashMap::with_capacity(mapped_by_symbol.len());
        for (mapped, lower) in mapped_by_symbol.values() {
            unique
                .entry(lower.clone())
                .and_modify(|known| {
                    if known.as_ref().is_some_and(|old| old != mapped) {
                        *known = None;
                    }
                })
                .or_insert_with(|| Some(mapped.clone()));
        }
        let by_symbol = mapped_by_symbol
            .into_iter()
            .map(|(symbol, (mapped, lower))| {
                let is_unique = unique.get(&lower).is_some_and(Option::is_some);
                (symbol, (mapped, lower, is_unique))
            })
            .collect();
        Self { by_symbol }
    }
}

/// How many dbt resources of a connection match catalog relations.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Summary {
    /// The models, seeds, snapshots, and sources that are relations.
    pub total: usize,
    pub matched: usize,
    /// The resources whose schema has no loaded relations.
    pub not_loaded: usize,
    /// The resources without a match, with their mapped schema and the
    /// reason, in the order of the index.
    pub unmatched: Vec<(u32, String, Match)>,
}

pub fn summary(index: &Index, project: &DbtProject, names: &CatalogNames) -> Summary {
    let mut summary = Summary::default();
    let cache = SchemaCache::build(index, project);
    let identities = relations_with_cache(index, &cache);
    for (position, entry) in index.entries().iter().enumerate() {
        if is_ephemeral(entry) {
            continue;
        }
        let (mapped, schema_lower, is_unique) = &cache.by_symbol[&entry.schema.0];
        let identifier_lower = entry.identifier.to_lowercase();
        let found = if !*is_unique
            || !identities.contains_key(&(schema_lower.clone(), identifier_lower.clone()))
        {
            Match::NoRelation
        } else {
            find_catalog_lower(schema_lower, &identifier_lower, names)
        };
        match found {
            Match::NotARelation => continue,
            Match::Relation { .. } => summary.matched += 1,
            Match::NotLoaded => summary.not_loaded += 1,
            Match::NoSchema | Match::NoRelation => {
                summary
                    .unmatched
                    .push((position as u32, mapped.clone(), found));
            }
        }
        summary.total += 1;
    }
    summary
}

/// The dbt resource of the catalog relation `relation` in `schema`. A model
/// comes before a snapshot, a seed, and a source of the same relation.
pub fn entry_for(index: &Index, project: &DbtProject, schema: &str, relation: &str) -> Option<u32> {
    entry_for_lower(
        index,
        project,
        &schema.to_lowercase(),
        &relation.to_lowercase(),
    )
}

fn entry_for_lower(
    index: &Index,
    project: &DbtProject,
    want_schema: &str,
    want_relation: &str,
) -> Option<u32> {
    // Cache mapped schema per symbol; only symbols matching `want_schema` matter,
    // and if two distinct mapped strings fold to `want_schema` the schema is ambiguous.
    let mut seen_symbols: HashMap<u32, Option<String>> = HashMap::new();
    let mut canonical_schema: Option<String> = None;
    let mut found: Option<(&str, u32)> = None;
    let ascii_relation = want_relation.is_ascii();
    for (position, entry) in index.entries().iter().enumerate() {
        if is_ephemeral(entry) {
            continue;
        }
        let mapped = seen_symbols.entry(entry.schema.0).or_insert_with(|| {
            let mapped = mapped_schema(index, entry, project);
            let matches = if want_schema.is_ascii() && mapped.is_ascii() {
                mapped.eq_ignore_ascii_case(want_schema)
            } else {
                mapped.to_lowercase() == want_schema
            };
            matches.then_some(mapped)
        });
        let Some(mapped) = mapped.as_deref() else {
            continue;
        };
        match &canonical_schema {
            None => canonical_schema = Some(mapped.to_owned()),
            Some(prev) if prev != mapped => return None,
            Some(_) => {}
        }
        let ident_matches = if ascii_relation && entry.identifier.is_ascii() {
            entry.identifier.eq_ignore_ascii_case(want_relation)
        } else {
            entry.identifier.to_lowercase() == want_relation
        };
        if !ident_matches {
            continue;
        }
        let position = position as u32;
        match found {
            None => found = Some((&entry.identifier, position)),
            Some((prev_ident, _)) if prev_ident != &*entry.identifier => return None,
            Some((_, ref mut best)) => {
                if rank(entry.kind) < rank(index.entry(*best).kind) {
                    *best = position;
                }
            }
        }
    }
    found.map(|(_, position)| position)
}

fn rank(kind: Kind) -> u8 {
    match kind {
        Kind::Model => 0,
        Kind::Snapshot => 1,
        Kind::Seed => 2,
        Kind::Source => 3,
    }
}

/// The dbt resource of each catalog relation, by lowercase schema and
/// relation, for many lookups. It chooses like [`entry_for`].
pub fn relations(index: &Index, project: &DbtProject) -> HashMap<(String, String), u32> {
    let cache = SchemaCache::build(index, project);
    relations_with_cache(index, &cache)
}

fn relations_with_cache(index: &Index, cache: &SchemaCache) -> HashMap<(String, String), u32> {
    type Identity = (String, String);
    let mut relations: HashMap<Identity, Option<(&str, &str, u32)>> = HashMap::new();
    for (position, entry) in index.entries().iter().enumerate() {
        if is_ephemeral(entry) {
            continue;
        }
        let (mapped, schema_lower, is_unique) = &cache.by_symbol[&entry.schema.0];
        if !*is_unique {
            continue;
        }
        let key = (schema_lower.clone(), entry.identifier.to_lowercase());
        let position = position as u32;
        relations
            .entry(key)
            .and_modify(|known| {
                if let Some((prev_schema, prev_ident, known_position)) = known {
                    if *prev_schema != mapped.as_str() || *prev_ident != &*entry.identifier {
                        *known = None;
                    } else if rank(entry.kind) < rank(index.entry(*known_position).kind) {
                        *known_position = position;
                    }
                }
            })
            .or_insert(Some((mapped.as_str(), &entry.identifier, position)));
    }
    relations
        .into_iter()
        .filter_map(|(key, entry)| entry.map(|(_, _, position)| (key, position)))
        .collect()
}
