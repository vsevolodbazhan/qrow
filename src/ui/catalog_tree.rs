//! The connections sidebar. Each connection is the root of a tree of its
//! schemas, relations, and columns.
//!
//! Qrow owns the expansion state and rebuilds the tree items when a catalog,
//! the profile list, the expansion, or the search changes. Each catalog
//! worker loads the cache of its catalog on first use, so the tree does not
//! read files or open sessions at startup. Connections that share a catalog
//! use one worker and show the same data, each in its own tree.

use super::*;
use crate::catalog::{
    Catalog, CatalogConfig, CatalogIdentity, CatalogWorker, Event as CatalogEvent, RelationKind,
    Scope, Seed, Status, catalog_key,
};
use crate::model::SearchScope;
use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::base::{
    ElementExt as _, FocusableExt as _, Tree, TreeEntry, TreeEntryState, TreeEvent, TreeItem,
    TreeState,
};
use gpui_kit::component::{
    Icon, Selectable as _,
    button::ButtonCustomVariant,
    h_flex,
    menu::DropdownMenu as _,
    scroll::ScrollableElement as _,
    spinner::Spinner,
    text::{TextView, TextViewState, TextViewStyle},
    tooltip::Tooltip,
    v_flex,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
};

/// The most schemas and relations that a search shows.
pub(super) const MAX_SEARCH_MATCHES: usize = 500;
/// Separates the names in a node ID. Names cannot contain it in practice.
const SEPARATOR: char = '\u{1f}';
/// The most connections that the search scope menu shows without a scroll.
const SCOPE_MENU_CONNECTIONS: usize = 10;
/// The height of every tree row. The virtual list needs one height for all rows.
const ROW_HEIGHT: f32 = 30.;
/// The gap between the columns of a tree row, in pixels at UI scale 1.
const ROW_GAP: f32 = 4.;
/// The trailing lane shared by catalog status icons and the header action.
pub(super) const STATUS_SLOT_WIDTH: f32 = 28.;
/// The opacity of the accent fill of the current connection row.
const CURRENT_CONNECTION_FILL: f32 = 0.18;
/// The key of the width that all tree rows share.
const ROW_WIDTH_KEY: &str = "tree-row-width";
/// The most label widths that the tree keeps between frames.
const MAX_LABEL_WIDTHS: usize = 4096;

#[derive(Clone)]
struct DragConnection {
    id: Uuid,
    name: String,
    database_type: crate::model::DatabaseType,
}

impl Render for DragConnection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .gap_2()
            .px_3()
            .py_1()
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .child(
                Icon::default()
                    .path(crate::assets::connection_icon(self.database_type))
                    .size_4(),
            )
            .child(self.name.clone())
    }
}

fn connection_drop_target(id: Uuid, after: bool, weak: WeakEntity<Qrow>) -> impl IntoElement {
    div()
        .id(SharedString::from(format!(
            "connection-drop-{}-{id}",
            if after { "after" } else { "before" }
        )))
        .test_support()
        .absolute()
        .left_0()
        .w_full()
        .h(relative(0.5))
        .map(|el| if after { el.bottom_0() } else { el.top_0() })
        .drag_over::<DragConnection>(move |style, drag, _, cx| {
            if drag.id == id {
                return style;
            }
            let style = style.border_color(cx.theme().primary);
            if after {
                style.border_b_2()
            } else {
                style.border_t_2()
            }
        })
        .on_drop(move |drag: &DragConnection, _, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.reorder_connection(drag.id, id, after, cx)
            });
        })
}

/// What a tree row shows. The tree item ID is the key of its node.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Node {
    Connection(Uuid),
    Schema {
        profile: Uuid,
        name: String,
        relations: Option<usize>,
        loading: bool,
        error: Option<String>,
        error_id: Option<Uuid>,
    },
    Relation {
        profile: Uuid,
        schema: String,
        name: String,
        kind: RelationKind,
        comment: Option<String>,
        loading: bool,
        error: Option<String>,
        error_id: Option<Uuid>,
        /// The dbt resource that builds the relation.
        dbt: Option<super::dbt::DbtBadge>,
    },
    Column {
        profile: Uuid,
        schema: String,
        relation: String,
        name: String,
        data_type: String,
        comment: Option<String>,
        description: Option<String>,
        description_cut: bool,
    },
    /// A row that explains the state of its parent, with an optional refresh.
    Notice {
        profile: Uuid,
        text: String,
        tone: Tone,
        refresh: Option<Scope>,
    },
}

impl Node {
    /// The name that Copy gives and the name for SQL, for a node with a name.
    /// SQL names have quotes only around the parts that need them, as in
    /// name completion.
    fn names(&self, kind: crate::model::DatabaseType, catalog: &str) -> Option<(String, String)> {
        let sql = |part: &str| crate::completion::sql_name(part, kind);
        match self {
            Node::Schema { name, .. } => Some((name.clone(), sql(name))),
            Node::Relation { schema, name, .. } => {
                let qualified = relation_in_sql(kind, catalog, schema, name, sql);
                Some((qualified.clone(), qualified))
            }
            Node::Column { name, .. } => Some((name.clone(), sql(name))),
            Node::Connection(_) | Node::Notice { .. } => None,
        }
    }
}

/// The name of the relation `name` in `schema` for SQL, with each part from
/// `part`. Trino names also start with the catalog.
fn relation_in_sql(
    kind: crate::model::DatabaseType,
    catalog: &str,
    schema: &str,
    name: &str,
    part: impl Fn(&str) -> String,
) -> String {
    let qualified = format!("{}.{}", part(schema), part(name));
    if kind == crate::model::DatabaseType::Trino {
        format!("{}.{}", part(catalog), qualified)
    } else {
        qualified
    }
}

/// The connection type and the initial catalog of a connection, which give
/// the names of its relations in SQL.
#[derive(Clone, Copy)]
struct Dialect<'a> {
    kind: crate::model::DatabaseType,
    catalog: &'a str,
}

/// The rows that Run preview query selects.
const PREVIEW_ROWS: usize = 100;

/// The SQL that selects the first rows of a relation. Each clause has its
/// own line, so a filter or an order goes between them. The name has no
/// Trino catalog: the query runs in a new tab, whose session starts in the
/// initial catalog of the connection.
fn preview_sql(
    kind: crate::model::DatabaseType,
    schema: &str,
    name: &str,
    case: crate::sql::KeywordCase,
) -> String {
    let [select, from, limit] = match case {
        crate::sql::KeywordCase::Uppercase => ["SELECT", "FROM", "LIMIT"],
        crate::sql::KeywordCase::Lowercase => ["select", "from", "limit"],
    };
    let part = |part: &str| crate::completion::sql_name(part, kind);
    let (schema, name) = (part(schema), part(name));
    format!("{select} *\n{from} {schema}.{name}\n{limit} {PREVIEW_ROWS}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    Muted,
    Loading,
}

/// The catalog of one connection, or of the connections that share it, as
/// the window knows it.
#[derive(Default)]
struct CatalogConnection {
    worker: Option<CatalogWorker>,
    catalog: Option<Arc<Catalog>>,
    status: Status,
    /// The members with a live session, as the worker last received them.
    live: HashSet<Uuid>,
    /// How many times the worker reported that it has no refresh.
    idle_reports: u64,
}

type RelationKey = (Uuid, String, String);
type RelationColumns = HashMap<RelationKey, Vec<(String, String)>>;

#[derive(Default)]
struct RelationTypesCache {
    key: Option<(Option<Pixels>, Pixels, SharedString, u64)>,
    fits: HashMap<RelationKey, bool>,
}

pub(super) struct CatalogTree {
    pub(super) state: Entity<TreeState>,
    pub(super) search: Entity<InputState>,
    expanded: HashSet<SharedString>,
    /// Rows that a search expands but that the user collapsed.
    collapsed: HashSet<SharedString>,
    /// The catalogs by their key: a profile ID or a shared catalog ID.
    connections: HashMap<Uuid, CatalogConnection>,
    /// The catalog key of each connection.
    keys: HashMap<Uuid, Uuid>,
    /// The refreshes of each connection, from the status of its catalog.
    statuses: HashMap<Uuid, Status>,
    nodes: Rc<HashMap<SharedString, Node>>,
    /// Columns of each expanded relation in the current tree, pre-grouped so
    /// row rendering does not scan all tree nodes to check column type fit.
    relation_columns: Rc<RelationColumns>,
    /// Monotonic generation incremented on every `rebuild_catalog_tree`.
    tree_generation: u64,
    /// Cross-frame cache for whether all column types of a relation fit.
    relation_types_cache: Rc<RefCell<RelationTypesCache>>,
    /// Failures acknowledged through Activity, separately for each member.
    seen_errors: Rc<HashMap<Uuid, HashSet<Uuid>>>,
    /// The laid-out width of each label in the last frame, to know which
    /// names the rows truncate.
    widths: Rc<RefCell<HashMap<SharedString, Pixels>>>,
    /// The current tooltip of each row, for its open tooltip view.
    tips: Rc<RefCell<HashMap<SharedString, RowTip>>>,
    /// The list around the tree. The tree shows its selection only while
    /// it has the focus.
    focus: FocusHandle,
    /// The local data directory of the caches. `None` keeps them in memory.
    local: Option<PathBuf>,
    /// The connections that the search looks in.
    pub(super) scope: SearchScope,
    /// The connection of the active tab when the tree was last built.
    built_for: Option<Uuid>,
}

impl CatalogTree {
    pub(super) fn new(local: Option<PathBuf>, window: &mut Window, cx: &mut App) -> Self {
        Self {
            state: cx.new(|cx| TreeState::new(cx)),
            search: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Search…")
                    .clean_on_escape()
            }),
            expanded: HashSet::new(),
            collapsed: HashSet::new(),
            connections: HashMap::new(),
            keys: HashMap::new(),
            statuses: HashMap::new(),
            nodes: Rc::new(HashMap::new()),
            relation_columns: Rc::new(HashMap::new()),
            tree_generation: 0,
            relation_types_cache: Rc::new(RefCell::new(RelationTypesCache::default())),
            seen_errors: Rc::new(HashMap::new()),
            widths: Rc::new(RefCell::new(HashMap::new())),
            tips: Rc::new(RefCell::new(HashMap::new())),
            focus: cx.focus_handle(),
            local,
            scope: SearchScope::All,
            built_for: None,
        }
    }

    /// Stop the workers. Use `wait_for_shutdown` to wait for them.
    pub(super) fn shutdown(&self) {
        for connection in self.connections.values() {
            if let Some(worker) = &connection.worker {
                worker.shutdown();
            }
        }
    }

    pub(super) fn wait_for_shutdown(&self, deadline: Instant) {
        for connection in self.connections.values() {
            if let Some(worker) = &connection.worker {
                worker.wait_for_shutdown(deadline.saturating_duration_since(Instant::now()));
            }
        }
    }

    /// The catalog key of `profile`.
    fn key(&self, profile: Uuid) -> Uuid {
        self.keys.get(&profile).copied().unwrap_or(profile)
    }

    fn connection(&self, profile: Uuid) -> Option<&CatalogConnection> {
        self.connections.get(&self.key(profile))
    }

    fn worker(&self, profile: Uuid) -> Option<&CatalogWorker> {
        self.connection(profile)?.worker.as_ref()
    }

    /// Whether the window loads or holds the metadata of `profile`.
    fn holds(&self, profile: Uuid) -> bool {
        self.connection(profile)
            .is_some_and(|connection| connection.worker.is_some() || connection.catalog.is_some())
    }

    pub(super) fn catalog(&self, profile: Uuid) -> Option<&Catalog> {
        self.connection(profile)?.catalog.as_deref()
    }

    pub(super) fn catalog_arc(&self, profile: Uuid) -> Option<Arc<Catalog>> {
        self.connection(profile)?.catalog.clone()
    }

    /// How many times the catalog worker of `profile` reported that it has no
    /// refresh. A refresh that Qrow asked for ended when this number grows.
    pub(super) fn idle_reports(&self, profile: Uuid) -> u64 {
        self.connection(profile)
            .map_or(0, |connection| connection.idle_reports)
    }

    /// Whether a refresh in progress or waiting, of any connection of the
    /// catalog of `profile`, reads `scope`.
    pub(super) fn reads(&self, profile: Uuid, scope: &Scope) -> bool {
        self.connection(profile).is_some_and(|connection| {
            let status = &connection.status;
            status
                .active
                .iter()
                .chain(status.queued.iter().map(|request| &request.scope))
                .any(|reading| reading.covers(scope))
        })
    }

    /// The refreshes that `profile` runs or waits for. The refreshes of
    /// other members of a shared catalog are not included.
    fn status(&self, profile: Uuid) -> Option<&Status> {
        self.statuses.get(&profile)
    }

    /// Give each member of the catalog `key` its part of `status`.
    fn set_status(&mut self, key: Uuid, status: Status) {
        for (member, _) in self.keys.iter().filter(|(_, k)| **k == key) {
            self.statuses.insert(*member, status.of_member(*member));
        }
        if let Some(connection) = self.connections.get_mut(&key) {
            if status.is_idle() {
                connection.idle_reports += 1;
            }
            connection.status = status;
        }
    }

    /// The error of the last connection refresh of `profile`, while it runs
    /// no connection refresh. A collapsed connection shows it too. A member
    /// of a shared catalog does not show the errors of the others.
    fn connection_error(&self, profile: Uuid) -> Option<&str> {
        let running = self
            .status(profile)
            .is_some_and(|status| status.active == Some(Scope::Connection));
        self.catalog(profile)?
            .error_for(profile)
            .filter(|_| !running)
    }

    /// Whether a refresh of the connection is in progress or waits.
    pub(super) fn is_refreshing(&self, profile: Uuid) -> bool {
        self.status(profile).is_some_and(|status| !status.is_idle())
    }

    pub(super) fn node(&self, id: &SharedString) -> Option<&Node> {
        self.nodes.get(id)
    }
}

fn connection_id(profile: Uuid) -> SharedString {
    format!("c{SEPARATOR}{profile}").into()
}

fn schema_id(profile: Uuid, schema: &str) -> SharedString {
    format!("s{SEPARATOR}{profile}{SEPARATOR}{schema}").into()
}

fn relation_id(profile: Uuid, schema: &str, relation: &str) -> SharedString {
    format!("r{SEPARATOR}{profile}{SEPARATOR}{schema}{SEPARATOR}{relation}").into()
}

fn child_id(parent: &SharedString, suffix: &str) -> SharedString {
    format!("{parent}{SEPARATOR}{suffix}").into()
}

fn column_id(relation: &SharedString, ix: usize, name: &str) -> SharedString {
    child_id(relation, &format!("{ix}{SEPARATOR}{name}"))
}

/// A catalog node to reveal, select, and scroll to in the Connections tree.
/// Shared by Quick Jump and SQL editor navigation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CatalogTarget {
    Schema {
        profile: Uuid,
        schema: String,
    },
    Relation {
        profile: Uuid,
        schema: String,
        relation: String,
    },
    Column {
        profile: Uuid,
        schema: String,
        relation: String,
        column: String,
        /// Column position in its relation when known; falls back to name lookup.
        column_ix: Option<usize>,
    },
}

/// Whether `name` contains `needle`, which is in lowercase, ignoring case
/// like `str::to_lowercase`. ASCII text needs no allocation.
fn contains_lowercase(name: &str, needle: &str) -> bool {
    if !(name.is_ascii() && needle.is_ascii()) {
        return name.to_lowercase().contains(needle);
    }
    let (name, needle) = (name.as_bytes(), needle.as_bytes());
    let Some(&first) = needle.first() else {
        return true;
    };
    name.len() >= needle.len()
        && (0..=name.len() - needle.len()).any(|start| {
            name[start].to_ascii_lowercase() == first
                && name[start..start + needle.len()].eq_ignore_ascii_case(needle)
        })
}

/// A search for a name in the tree, read once as the parts of a qualified
/// name. Dots split the parts. Backticks or double quotes around a part keep
/// its dots, and two quotes in it are one quote. A search matches a path of
/// names, like a catalog, a schema, and a table, when its parts match parts
/// in a row: the first part ends a name, the last part starts a name, and
/// the parts between are full names. A part in quotes starts or ends its
/// name at the quotes. A search with dots and without a part in quotes also
/// matches one name that contains all of its text, like the table
/// `events.v2`. The comparison ignores letter case.
struct NameSearch {
    parts: Vec<SearchPart>,
    /// All the text of a search with dots and without a part in quotes.
    whole: Option<SearchPart>,
}

struct SearchPart {
    /// The text in lowercase, without its quotes.
    text: String,
    /// Whether the name must start with the text.
    start: bool,
    /// Whether the name must end with the text.
    end: bool,
}

impl NameSearch {
    fn new(search: &str) -> Self {
        let mut parts = vec![];
        let mut text = String::new();
        let (mut opened, mut closed) = (false, false);
        let mut quote = None;
        let mut chars = search.chars().peekable();
        while let Some(c) = chars.next() {
            match quote {
                Some(q) if c == q => {
                    if chars.peek() == Some(&q) {
                        chars.next();
                        text.push(q);
                    } else {
                        quote = None;
                        closed = true;
                    }
                }
                Some(_) => text.push(c),
                None if c == '.' => {
                    parts.push((std::mem::take(&mut text), opened, closed));
                    (opened, closed) = (false, false);
                }
                None if (c == '`' || c == '"') && text.is_empty() && !opened => {
                    quote = Some(c);
                    opened = true;
                }
                None => text.push(c),
            }
        }
        parts.push((text, opened, closed));
        // A quote inside a part is a character of the name, not a quote.
        let quoted = parts.iter().any(|(_, opened, _)| *opened);
        let whole = (parts.len() > 1 && !quoted).then(|| SearchPart {
            text: fold_case(search),
            start: false,
            end: false,
        });
        let last = parts.len() - 1;
        let parts = parts
            .into_iter()
            .enumerate()
            .map(|(ix, (text, opened, closed))| SearchPart {
                text: fold_case(&text),
                start: ix > 0 || opened,
                end: ix < last || closed,
            })
            .collect();
        Self { parts, whole }
    }

    /// Whether the search matches `path`, the names of a qualified name.
    fn matches(&self, path: &[&str]) -> bool {
        if let Some(whole) = &self.whole
            && path.iter().any(|name| whole.matches(name))
        {
            return true;
        }
        let count = self.parts.len();
        count <= path.len()
            && (0..=path.len() - count).any(|first| {
                self.parts
                    .iter()
                    .zip(&path[first..])
                    .all(|(part, name)| part.matches(name))
            })
    }
}

impl SearchPart {
    fn matches(&self, name: &str) -> bool {
        let needle = self.text.as_str();
        if name.is_ascii() && needle.is_ascii() {
            let (bytes, wanted) = (name.as_bytes(), needle.as_bytes());
            return match (self.start, self.end) {
                (true, true) => bytes.eq_ignore_ascii_case(wanted),
                (true, false) => bytes
                    .get(..wanted.len())
                    .is_some_and(|head| head.eq_ignore_ascii_case(wanted)),
                (false, true) => {
                    bytes.len() >= wanted.len()
                        && bytes[bytes.len() - wanted.len()..].eq_ignore_ascii_case(wanted)
                }
                (false, false) => contains_lowercase(name, needle),
            };
        }
        let name = fold_case(name);
        match (self.start, self.end) {
            (true, true) => name == needle,
            (true, false) => name.starts_with(needle),
            (false, true) => name.ends_with(needle),
            (false, false) => name.contains(needle),
        }
    }
}

/// `text` in lowercase, one character at a time, so that the final sigma
/// and the sigma are the same letter.
fn fold_case(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| if c == 'ς' { 'σ' } else { c })
        .collect()
}

/// The names of the qualified name of a schema: the catalog on Trino, and the
/// schema.
fn schema_path<'a>(dialect: Dialect<'a>, schema: &'a str) -> ([&'a str; 3], usize) {
    let trino = dialect.kind == crate::model::DatabaseType::Trino;
    ([dialect.catalog, schema, ""], if trino { 0 } else { 1 })
}

/// Whether `search` matches the schema `schema`, also in its qualified name.
fn schema_matches(search: &NameSearch, dialect: Dialect, schema: &str) -> bool {
    let (path, first) = schema_path(dialect, schema);
    search.matches(&path[first..2])
}

/// Whether `search` matches the relation `name` in `schema`, also in its
/// qualified name. `schema_matches` tells whether the schema matches.
fn relation_matches(
    search: &NameSearch,
    dialect: Dialect,
    schema: &str,
    schema_matches: bool,
    name: &str,
) -> bool {
    if schema_matches {
        return true;
    }
    let (mut path, first) = schema_path(dialect, schema);
    path[2] = name;
    search.matches(&path[first..])
}

/// Builds the tree items and their nodes.
struct Builder<'a> {
    tree: &'a CatalogTree,
    /// The dbt resources of the tables of each connection.
    dbt: &'a HashMap<Uuid, Arc<super::dbt::DbtLookup>>,
    search: String,
    /// `search` as the parts of a qualified name.
    names: NameSearch,
    /// The connection of the active tab, for the Current connection scope.
    current: Option<Uuid>,
    nodes: HashMap<SharedString, Node>,
    relation_columns: RelationColumns,
    matches: usize,
}

impl Builder<'_> {
    fn add(&mut self, id: SharedString, label: impl Into<SharedString>, node: Node) -> TreeItem {
        self.nodes.insert(id.clone(), node);
        TreeItem::new(id, label)
    }

    /// Add a collapsed or an expanded folder. A collapsed folder gets one
    /// placeholder child so the tree shows it as a folder.
    fn folder(
        &mut self,
        item: TreeItem,
        expanded: bool,
        profile: Uuid,
        children: impl FnOnce(&mut Self) -> Vec<TreeItem>,
    ) -> TreeItem {
        if expanded {
            let children = children(self);
            if children.is_empty() {
                return item;
            }
            item.expanded(true).children(children)
        } else {
            let id = child_id(&item.id, "placeholder");
            let placeholder = self.add(
                id,
                "",
                Node::Notice {
                    profile,
                    text: String::new(),
                    tone: Tone::Muted,
                    refresh: None,
                },
            );
            item.child(placeholder)
        }
    }

    fn notice(
        &mut self,
        parent: &SharedString,
        profile: Uuid,
        text: impl Into<String>,
        tone: Tone,
        refresh: Option<Scope>,
    ) -> TreeItem {
        self.notice_keyed(parent, "notice", profile, text, tone, refresh)
    }

    fn notice_keyed(
        &mut self,
        parent: &SharedString,
        key: &str,
        profile: Uuid,
        text: impl Into<String>,
        tone: Tone,
        refresh: Option<Scope>,
    ) -> TreeItem {
        let text = text.into();
        let id = child_id(parent, key);
        self.add(
            id,
            text.clone(),
            Node::Notice {
                profile,
                text,
                tone,
                refresh,
            },
        )
    }

    fn is_expanded(&self, id: &SharedString) -> bool {
        self.tree.expanded.contains(id)
    }

    /// A search expands a row unless the user collapsed it.
    fn search_expands(&self, id: &SharedString) -> bool {
        !self.tree.collapsed.contains(id)
    }

    fn matches(&self, name: &str) -> bool {
        contains_lowercase(name, &self.search)
    }

    /// Whether the relation `name` in `schema` matches, also by its
    /// qualified names. `schema_matches` tells whether `schema` matches.
    fn matches_relation(
        &self,
        dialect: Dialect,
        schema: &str,
        schema_matches: bool,
        name: &str,
    ) -> bool {
        relation_matches(&self.names, dialect, schema, schema_matches, name)
    }

    /// Whether the schema `name` matches, also by its qualified name.
    fn matches_schema(&self, dialect: Dialect, name: &str) -> bool {
        schema_matches(&self.names, dialect, name)
    }

    /// The row of a connection, or `None` when a search hides it: the
    /// connection is outside the search scope or has no matches.
    fn connection(&mut self, profile: &Profile) -> Option<TreeItem> {
        let id = connection_id(profile.id);
        let searching = !self.search.is_empty();
        if searching && !self.tree.scope.includes(profile.id, self.current) {
            return None;
        }
        // A connection that matches by name shows all its schemas.
        let filtered = searching && !self.matches(&profile.name);
        let browses = profile.catalog.browses();
        let dialect = Dialect {
            kind: profile.database_type,
            catalog: &profile.database,
        };
        if filtered && !browses {
            return None;
        }
        // A connection without schema browsing is a row without children.
        if !browses {
            return Some(self.add(id, profile.name.clone(), Node::Connection(profile.id)));
        }
        let expanded = if filtered {
            self.search_expands(&id)
        } else {
            self.is_expanded(&id)
        };
        if filtered {
            if !expanded || self.matches >= MAX_SEARCH_MATCHES {
                let has_match = self.tree.catalog(profile.id).is_some_and(|catalog| {
                    catalog.schemas.iter().any(|(name, schema)| {
                        self.matches_schema(dialect, name)
                            || schema.relations.as_ref().is_some_and(|relations| {
                                relations
                                    .keys()
                                    .any(|r| self.matches_relation(dialect, name, false, r))
                            })
                    })
                });
                if !has_match {
                    return None;
                }
                let item = self.add(
                    id.clone(),
                    profile.name.clone(),
                    Node::Connection(profile.id),
                );
                return Some(self.folder(item, expanded, profile.id, |builder| {
                    builder.connection_children(profile.id, dialect, &id, true)
                }));
            }
            // Single-pass bottom-up build: collect matching schemas/relations
            // directly instead of scanning the catalog twice before building.
            let children = self.connection_children(profile.id, dialect, &id, true);
            if children.is_empty() {
                return None;
            }
            let item = self.add(
                id.clone(),
                profile.name.clone(),
                Node::Connection(profile.id),
            );
            return Some(item.expanded(true).children(children));
        }
        let item = self.add(
            id.clone(),
            profile.name.clone(),
            Node::Connection(profile.id),
        );
        Some(self.folder(item, expanded, profile.id, |builder| {
            builder.connection_children(profile.id, dialect, &id, false)
        }))
    }

    /// The schemas of a connection. A `filtered` connection shows only the
    /// schemas that match the search, or that contain matching relations.
    fn connection_children(
        &mut self,
        profile: Uuid,
        dialect: Dialect,
        id: &SharedString,
        filtered: bool,
    ) -> Vec<TreeItem> {
        let mut children = vec![];
        let status = self.tree.status(profile).cloned().unwrap_or_default();
        let Some(catalog) = self.tree.catalog(profile) else {
            if filtered {
                return children;
            }
            return vec![self.notice(id, profile, "Loading…", Tone::Loading, None)];
        };
        if !filtered {
            if status.active == Some(Scope::Connection) {
                let text = if status.total == 0 {
                    "Loading schemas…".to_owned()
                } else {
                    format!("Loading schemas… {}/{}", status.done, status.total)
                };
                children.push(self.notice(id, profile, text, Tone::Loading, None));
            } else if self.tree.connection_error(profile).is_some() {
                // The connection status opens Activity with the refresh error.
            } else if catalog.fetched_at.is_none() && catalog.schemas.is_empty() {
                let text = if status.includes(&Scope::Connection) {
                    "Waiting…"
                } else {
                    "Not loaded"
                };
                children.push(self.notice(
                    id,
                    profile,
                    text,
                    Tone::Muted,
                    (!status.includes(&Scope::Connection)).then_some(Scope::Connection),
                ));
            } else if catalog.schemas.is_empty() {
                children.push(self.notice(id, profile, "No schemas", Tone::Muted, None));
            }
        }
        let started_at_limit = filtered && self.matches >= MAX_SEARCH_MATCHES;
        for (name, schema) in &catalog.schemas {
            // The match limit applies only to a filtered connection.
            if filtered && self.matches >= MAX_SEARCH_MATCHES {
                break;
            }
            let schema_matches = !filtered || self.matches_schema(dialect, name);
            if schema_matches {
                if filtered {
                    self.matches += 1;
                }
                let item_id = schema_id(profile, name);
                let item = self.add(
                    item_id.clone(),
                    name.clone(),
                    Node::Schema {
                        profile,
                        name: name.clone(),
                        relations: schema.relations.as_ref().map(BTreeMap::len),
                        loading: status.includes_schema(name),
                        error: schema.error_for(profile).map(str::to_owned),
                        error_id: schema.error_id,
                    },
                );
                let expanded = self.is_expanded(&item_id);
                children.push(self.folder(item, expanded, profile, |builder| {
                    builder.schema_children(catalog, profile, dialect, name, &item_id, false)
                }));
            } else {
                let Some(relations) = schema.relations.as_ref() else {
                    continue;
                };
                let item_id = schema_id(profile, name);
                let expanded = self.search_expands(&item_id);
                if expanded {
                    let matched_children =
                        self.schema_children(catalog, profile, dialect, name, &item_id, true);
                    if matched_children.is_empty() {
                        continue;
                    }
                    let item = self.add(
                        item_id.clone(),
                        name.clone(),
                        Node::Schema {
                            profile,
                            name: name.clone(),
                            relations: Some(relations.len()),
                            loading: status.includes_schema(name),
                            error: schema.error_for(profile).map(str::to_owned),
                            error_id: schema.error_id,
                        },
                    );
                    children.push(item.expanded(true).children(matched_children));
                } else {
                    let relation_matches = relations
                        .keys()
                        .any(|r| self.matches_relation(dialect, name, false, r));
                    if !relation_matches {
                        continue;
                    }
                    let item = self.add(
                        item_id.clone(),
                        name.clone(),
                        Node::Schema {
                            profile,
                            name: name.clone(),
                            relations: Some(relations.len()),
                            loading: status.includes_schema(name),
                            error: schema.error_for(profile).map(str::to_owned),
                            error_id: schema.error_id,
                        },
                    );
                    children.push(self.folder(item, false, profile, |builder| {
                        builder.schema_children(catalog, profile, dialect, name, &item_id, true)
                    }));
                }
            }
        }
        // A filtered connection has matches, so the limit hides them all.
        if started_at_limit && children.is_empty() {
            children.push(self.notice(id, profile, "Search limit reached", Tone::Muted, None));
        }
        // Preserve refresh progress on filtered connections that still have matches.
        if filtered && !children.is_empty() && status.active == Some(Scope::Connection) {
            let text = if status.total == 0 {
                "Loading schemas…".to_owned()
            } else {
                format!("Loading schemas… {}/{}", status.done, status.total)
            };
            children.insert(
                0,
                self.notice_keyed(id, "loading", profile, text, Tone::Loading, None),
            );
        }
        children
    }

    fn schema_children(
        &mut self,
        catalog: &Catalog,
        profile: Uuid,
        dialect: Dialect,
        schema: &str,
        id: &SharedString,
        filtered: bool,
    ) -> Vec<TreeItem> {
        let node = catalog.schema(schema).unwrap();
        let status = self.tree.status(profile).cloned().unwrap_or_default();
        let schema_loading = status.includes_schema(schema);
        let mut children = vec![];
        let loading = schema_loading || status.includes(&Scope::Connection);
        match (&node.relations, node.error_for(profile)) {
            (None, _) if loading => {
                children.push(self.notice(id, profile, "Loading relations…", Tone::Loading, None))
            }
            // The status dot opens Activity; keep failures out of the child list.
            (None, Some(_)) => {}
            (None, None) => children.push(self.notice(
                id,
                profile,
                "Not loaded",
                Tone::Muted,
                Some(Scope::Schema(schema.into())),
            )),
            (Some(relations), error) => {
                if !filtered && relations.is_empty() && error.is_none() {
                    children.push(self.notice(id, profile, "No relations", Tone::Muted, None));
                }
                for (name, relation) in relations {
                    if filtered && !self.matches_relation(dialect, schema, false, name) {
                        continue;
                    }
                    if filtered {
                        if self.matches >= MAX_SEARCH_MATCHES {
                            break;
                        }
                        self.matches += 1;
                    }
                    let item_id = relation_id(profile, schema, name);
                    let item = self.add(
                        item_id.clone(),
                        name.clone(),
                        Node::Relation {
                            profile,
                            schema: schema.into(),
                            name: name.clone(),
                            kind: relation.kind,
                            comment: relation.comment.clone(),
                            loading: schema_loading || status.includes_relation(schema, name),
                            error: relation.error_for(profile).map(str::to_owned),
                            error_id: relation.error_id,
                            dbt: self.dbt.get(&profile).and_then(|lookup| {
                                lookup.badge(schema, name, relation.comment.as_deref())
                            }),
                        },
                    );
                    let expanded = self.is_expanded(&item_id);
                    children.push(self.folder(item, expanded, profile, |builder| {
                        builder.relation_children(catalog, profile, schema, name, &item_id)
                    }));
                }
            }
        }
        children
    }

    fn relation_children(
        &mut self,
        catalog: &Catalog,
        profile: Uuid,
        schema: &str,
        relation: &str,
        id: &SharedString,
    ) -> Vec<TreeItem> {
        let node = catalog.relation(schema, relation).unwrap();
        let status = self.tree.status(profile).cloned().unwrap_or_default();
        let scope = Scope::Relation(schema.into(), relation.into());
        let loading = status.includes(&scope)
            || status.includes(&Scope::Schema(schema.into()))
            || status.includes(&Scope::Connection);
        let mut children = vec![];
        let error = node.error_for(profile);
        match &node.columns {
            None if loading => {
                children.push(self.notice(id, profile, "Loading…", Tone::Loading, None))
            }
            None if error.is_none() => {
                children.push(self.notice(id, profile, "Not loaded", Tone::Muted, Some(scope)))
            }
            None => {}
            Some(columns) if columns.is_empty() => {
                children.push(self.notice(id, profile, "No columns", Tone::Muted, None))
            }
            Some(columns) => {
                let descriptions = self
                    .dbt
                    .get(&profile)
                    .map(|lookup| lookup.column_descriptions(schema, relation, columns))
                    .unwrap_or_default();
                let mut grouped = Vec::with_capacity(columns.len());
                for (ix, column) in columns.iter().enumerate() {
                    let item_id = column_id(id, ix, &column.name);
                    let data_type = display_type(&column.data_type);
                    grouped.push((column.name.clone(), data_type.clone()));
                    children.push(
                        self.add(
                            item_id,
                            format!("{} {data_type}", column.name),
                            Node::Column {
                                profile,
                                schema: schema.into(),
                                relation: relation.into(),
                                name: column.name.clone(),
                                data_type,
                                comment: column.comment.clone(),
                                description: descriptions
                                    .get(&column.name)
                                    .and_then(|(text, _)| text.clone()),
                                description_cut: descriptions
                                    .get(&column.name)
                                    .is_some_and(|(_, cut)| *cut),
                            },
                        ),
                    );
                }
                self.relation_columns
                    .insert((profile, schema.into(), relation.into()), grouped);
            }
        }
        children
    }
}

/// What a connection row shows in the current frame.
struct ConnectionRow {
    database_type: crate::model::DatabaseType,
    name: String,
    tooltip: StatusTooltip,
    running: bool,
    connecting: bool,
    refreshing: bool,
    unread_error: bool,
    /// The error of the last connection refresh.
    refresh_error: bool,
    unread_success: bool,
    connected: bool,
    status: Option<DotStatus>,
    assistant_states: Vec<assistant_view::ThreadStatus>,
    active: bool,
}

impl Qrow {
    /// Whether the window loads or holds the metadata cache of the
    /// connection `profile`. For tests.
    pub fn holds_catalog(&self, profile: Uuid) -> bool {
        self.catalog.holds(profile)
    }

    fn reorder_connection(&mut self, id: Uuid, target: Uuid, after: bool, cx: &mut Context<Self>) {
        if id == target {
            return;
        }
        let Some(source_ix) = self.profiles.iter().position(|profile| profile.id == id) else {
            return;
        };
        let Some(target_ix) = self
            .profiles
            .iter()
            .position(|profile| profile.id == target)
        else {
            return;
        };
        let destination_ix = target_ix + usize::from(after) - usize::from(source_ix < target_ix);
        if source_ix == destination_ix {
            return;
        }
        let profile = self.profiles.remove(source_ix);
        self.profiles.insert(destination_ix, profile);
        self.rebuild_catalog_tree(cx);
        self.changed(cx);
    }

    pub(super) fn move_connection(&mut self, id: Uuid, down: bool, cx: &mut Context<Self>) {
        let Some(ix) = self.profiles.iter().position(|profile| profile.id == id) else {
            return;
        };
        let target_ix = if down {
            ix.checked_add(1)
        } else {
            ix.checked_sub(1)
        };
        if let Some(target) = target_ix
            .and_then(|ix| self.profiles.get(ix))
            .map(|profile| profile.id)
        {
            self.reorder_connection(id, target, down, cx);
            if let Some(ix) = self.catalog.state.read(cx).index_of(&connection_id(id)) {
                self.catalog
                    .state
                    .read(cx)
                    .scroll_handle()
                    .scroll_to_item(ix, ScrollStrategy::Nearest);
            }
        }
    }

    fn move_selected_connection(&mut self, down: bool, cx: &mut Context<Self>) {
        let selected = self
            .catalog
            .state
            .read(cx)
            .selected_item()
            .map(|item| item.id.clone());
        if let Some(Node::Connection(id)) = selected.as_ref().and_then(|id| self.catalog.node(id)) {
            self.move_connection(*id, down, cx);
        }
    }

    /// Activity acknowledges the failures currently held by this member's catalog.
    pub(super) fn mark_catalog_errors_seen(&mut self, profile: Uuid) {
        let seen = self
            .catalog
            .catalog(profile)
            .map(|catalog| {
                catalog
                    .schemas
                    .values()
                    .flat_map(|schema| {
                        schema
                            .error_id
                            .filter(|_| schema.error_for(profile).is_some())
                            .into_iter()
                            .chain(schema.relations.iter().flat_map(|relations| {
                                relations.values().filter_map(|relation| {
                                    relation
                                        .error_id
                                        .filter(|_| relation.error_for(profile).is_some())
                                })
                            }))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Rc::make_mut(&mut self.catalog.seen_errors).insert(profile, seen);
    }

    /// Rebuild the tree items. Keeps the selected row when it still exists.
    pub(super) fn rebuild_catalog_tree(&mut self, cx: &mut Context<Self>) {
        Rc::make_mut(&mut self.catalog.seen_errors)
            .retain(|profile, _| self.profiles.iter().any(|item| item.id == *profile));
        let search = self.catalog.search.read(cx).value().trim().to_lowercase();
        let searching = !search.is_empty();
        let dbt = self.dbt_lookups();
        let current = self.active_profile();
        let mut builder = Builder {
            tree: &self.catalog,
            dbt: &dbt,
            names: NameSearch::new(&search),
            search,
            current,
            nodes: HashMap::new(),
            relation_columns: HashMap::new(),
            matches: 0,
        };
        let mut items: Vec<TreeItem> = self
            .profiles
            .iter()
            .filter_map(|profile| builder.connection(profile))
            .collect();
        if searching && items.is_empty() {
            let text = "No matches".to_owned();
            let notice = builder.add(
                "search-empty".into(),
                text.clone(),
                Node::Notice {
                    profile: Uuid::nil(),
                    text,
                    tone: Tone::Muted,
                    refresh: None,
                },
            );
            items.push(notice);
        }
        if builder.matches >= MAX_SEARCH_MATCHES {
            // The first row, so it shows without a scroll to the end.
            let text =
                format!("Showing the first {MAX_SEARCH_MATCHES} matches. Refine your search.");
            let notice = builder.add(
                "search-limit".into(),
                text.clone(),
                Node::Notice {
                    profile: Uuid::nil(),
                    text,
                    tone: Tone::Muted,
                    refresh: None,
                },
            );
            items.insert(0, notice);
        }
        let (nodes, relation_columns) = (builder.nodes, builder.relation_columns);
        self.catalog.nodes = Rc::new(nodes);
        self.catalog.relation_columns = Rc::new(relation_columns);
        self.catalog.tree_generation = self.catalog.tree_generation.wrapping_add(1);
        self.catalog.built_for = current;
        self.catalog.state.update(cx, |state, cx| {
            let selected = state.selected_item().map(|item| item.id.clone());
            state.set_items(items, cx);
            if let Some(selected) = selected {
                let ix = state.index_of(&selected);
                state.set_selected_index(ix, cx);
            }
        });
    }

    /// The catalog of `key` with its current members, or `None` when no
    /// connection browses it.
    fn catalog_config(&self, key: Uuid) -> Option<CatalogConfig> {
        CatalogConfig::of(key, &self.profiles, &self.shared_catalogs)
    }

    /// The cache file of the catalog `key`, or `None` to keep it in memory.
    fn catalog_cache(&self, key: Uuid) -> Option<PathBuf> {
        self.catalog
            .local
            .as_deref()
            .filter(|_| self.saver.is_some() && !self.demo)
            .map(|local| storage::catalog_cache_path(local, key))
    }

    /// Find the catalog key of each connection again.
    pub(super) fn sync_catalog_keys(&mut self) {
        self.catalog.keys = self
            .profiles
            .iter()
            .map(|profile| (profile.id, catalog_key(profile, &self.shared_catalogs)))
            .collect();
    }

    /// Start the catalog worker of `profile` if it does not exist. The worker
    /// loads the cache; it opens a session only for a refresh.
    pub(super) fn ensure_catalog(&mut self, profile: Uuid) {
        self.ensure_catalog_with_seed(profile, None);
    }

    /// Transfer a private cache before live members can start a refresh.
    fn ensure_catalog_with_seed(&mut self, profile: Uuid, seed: Option<Seed>) {
        let key = self.catalog.key(profile);
        if self.demo {
            self.catalog
                .connections
                .entry(key)
                .or_insert_with(|| CatalogConnection {
                    catalog: Some(Arc::new(super::demo::catalog(key))),
                    ..CatalogConnection::default()
                });
            return;
        }
        let Some(config) = self.catalog_config(key) else {
            return;
        };
        if let Some(worker) = self
            .catalog
            .connections
            .get(&key)
            .and_then(|connection| connection.worker.as_ref())
        {
            if let Some(seed) = seed {
                worker.seed(seed);
            }
            return;
        }
        let live: HashSet<Uuid> = config
            .members
            .iter()
            .map(|member| member.id)
            .filter(|member| self.catalog_warm(*member))
            .collect();
        let wake = self.wake.clone();
        let worker = CatalogWorker::new(
            config,
            self.catalog_cache(key),
            Arc::new(move || {
                let _ = wake.try_send(());
            }),
            self.connector.clone(),
            self.credential_provider(),
        );
        if let Some(seed) = seed {
            worker.seed(seed);
        }
        for member in &live {
            worker.set_live(*member, true);
        }
        let connection = self.catalog.connections.entry(key).or_default();
        connection.live = live;
        connection.worker = Some(worker);
    }

    /// Tell each catalog worker which members have a tab with a live
    /// session. A catalog with automatic refresh gets its worker when a
    /// member first has one, so the worker can refresh a stale catalog.
    pub(super) fn sync_catalog_warmth(&mut self) {
        for index in 0..self.profiles.len() {
            let profile = &self.profiles[index];
            let id = profile.id;
            if !profile.catalog.browses() {
                continue;
            }
            let automatic = crate::model::effective_catalog(profile, &self.shared_catalogs).refresh
                == CatalogRefresh::WhileConnected;
            let warm = self.catalog_warm(id);
            let key = self.catalog.key(id);
            match self
                .catalog
                .connections
                .get_mut(&key)
                .and_then(|connection| {
                    connection
                        .worker
                        .as_ref()
                        .map(|worker| (worker, &mut connection.live))
                }) {
                Some((worker, sent)) => {
                    if sent.contains(&id) != warm {
                        worker.set_live(id, warm);
                        if warm {
                            sent.insert(id);
                        } else {
                            sent.remove(&id);
                        }
                    }
                }
                None if warm && automatic => self.ensure_catalog(id),
                None => {}
            }
        }
        for tab in &self.tabs {
            if let Some(worker) = &tab.worker {
                let guard = tab.worker_profile.and_then(|member| {
                    self.catalog
                        .worker(member)
                        .map(|catalog| catalog.idle_guard(member))
                });
                worker.set_idle_guard(guard);
            }
        }
    }

    /// The demo shows the tree of its first connection open to one table.
    pub(super) fn expand_demo_catalog(&mut self) {
        let Some(profile) = self.profiles.first().map(|profile| profile.id) else {
            return;
        };
        self.ensure_catalog(profile);
        self.catalog.expanded.extend([
            connection_id(profile),
            schema_id(profile, "avia"),
            relation_id(profile, "avia", "bookings"),
        ]);
    }

    /// Ask the catalog worker to read `scope` again with `profile`.
    pub(super) fn refresh_catalog(&mut self, profile: Uuid, scope: Scope, cx: &mut Context<Self>) {
        self.ensure_catalog(profile);
        if let Some(worker) = self.catalog.worker(profile) {
            worker.refresh(profile, scope);
        }
        cx.notify();
    }

    /// Stop the refreshes of `profile`. The refreshes of other members of a
    /// shared catalog continue.
    pub(super) fn cancel_catalog_refresh(&mut self, profile: Uuid) {
        if let Some(worker) = self.catalog.worker(profile) {
            worker.stop(profile);
        }
    }

    /// Whether a tab of `profile` has a live session. A refresh then uses
    /// the engine that the tab already started.
    pub(super) fn catalog_warm(&self, profile: Uuid) -> bool {
        self.tabs
            .iter()
            .any(|tab| tab.worker_profile == Some(profile) && tab.connected)
    }

    /// Applies what the catalog workers sent since the last tick.
    pub(super) fn drain_catalogs(&mut self, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        let mut logs = Vec::new();
        let mut statuses = Vec::new();
        for (key, connection) in &mut self.catalog.connections {
            let Some(worker) = &connection.worker else {
                continue;
            };
            logs.extend(worker.logs.try_iter());
            for event in worker.events.try_iter() {
                changed = true;
                match event {
                    CatalogEvent::Catalog(catalog) => connection.catalog = Some(catalog),
                    CatalogEvent::Status(status) => statuses.push((*key, status)),
                }
            }
        }
        for (key, status) in statuses {
            self.catalog.set_status(key, status);
        }
        // A refresh belongs to the connection that ran it, so its entries
        // go to the Activity of that connection.
        for (profile, event) in logs {
            self.record_activity(profile, crate::activity::from_refresh(event), cx);
        }
        if changed {
            self.rebuild_catalog_tree(cx);
        }
        changed
    }

    /// Follows the expansion that the user changed in the tree. Expanding a
    /// row without data reads it when the connection has a live session.
    pub(super) fn catalog_expansion_changed(&mut self, event: &TreeEvent, cx: &mut Context<Self>) {
        let searching = !self.catalog.search.read(cx).value().trim().is_empty();
        let (id, expanded) = match event {
            TreeEvent::Expanded(id) => (id.clone(), true),
            TreeEvent::Collapsed(id) => (id.clone(), false),
        };
        if expanded {
            self.catalog.expanded.insert(id.clone());
            self.catalog.collapsed.remove(&id);
        } else {
            self.catalog.expanded.remove(&id);
            if searching {
                self.catalog.collapsed.insert(id.clone());
            }
        }
        if expanded && let Some(node) = self.catalog.node(&id).cloned() {
            match node {
                Node::Connection(profile) => {
                    self.ensure_catalog(profile);
                    if self.catalog_warm(profile)
                        && let Some(worker) = self.catalog.worker(profile)
                    {
                        worker.refresh_if_unloaded(profile);
                    }
                }
                Node::Schema {
                    profile,
                    name,
                    relations: None,
                    loading: false,
                    error: None,
                    ..
                } if self.catalog_warm(profile) => {
                    self.refresh_catalog(profile, Scope::Schema(name), cx);
                }
                Node::Relation {
                    profile,
                    schema,
                    name,
                    loading: false,
                    error: None,
                    ..
                } if self.catalog_warm(profile)
                    && self
                        .catalog
                        .catalog(profile)
                        .and_then(|catalog| catalog.relation(&schema, &name))
                        .is_some_and(|relation| relation.columns.is_none()) =>
                {
                    self.refresh_catalog(profile, Scope::Relation(schema, name), cx);
                }
                _ => {}
            }
        }
        self.rebuild_catalog_tree(cx);
        cx.notify();
    }

    /// A search reads the cache of each connection in its scope, so it can
    /// find tables in any of them.
    pub(super) fn catalog_search_changed(&mut self, cx: &mut Context<Self>) {
        self.catalog.collapsed.clear();
        self.ensure_search_catalogs(cx);
        self.rebuild_catalog_tree(cx);
        cx.notify();
    }

    /// Read the caches of the connections that the search looks in.
    pub(super) fn ensure_search_catalogs(&mut self, cx: &App) {
        if self.catalog.search.read(cx).value().trim().is_empty() {
            return;
        }
        let current = self.active_profile();
        for index in 0..self.profiles.len() {
            let profile = self.profiles[index].id;
            if self.catalog.scope.includes(profile, current) {
                self.ensure_catalog(profile);
            }
        }
    }

    /// Change the connections that the search looks in, and save the choice.
    pub(super) fn set_search_scope(&mut self, scope: SearchScope, cx: &mut Context<Self>) {
        let mut scope = scope;
        scope.sanitize(&self.profiles);
        if scope == self.catalog.scope {
            return;
        }
        self.catalog.scope = scope;
        self.catalog_search_changed(cx);
        self.changed(cx);
    }

    /// With the Current connection scope, search the connection of the
    /// active tab after it changes.
    pub(super) fn sync_search_scope(&mut self, cx: &mut Context<Self>) {
        if self.catalog.scope == SearchScope::Current
            && self.catalog.built_for != self.active_profile()
        {
            self.ensure_search_catalogs(cx);
            self.rebuild_catalog_tree(cx);
        }
    }

    /// The tooltip of the search scope button: the control and its value.
    fn search_scope_label(&self) -> String {
        let value = match &self.catalog.scope {
            SearchScope::All => "All connections".to_owned(),
            SearchScope::Current => "Current connection".to_owned(),
            SearchScope::Connections(ids) if ids.len() == 1 => self
                .profiles
                .iter()
                .find(|profile| ids.contains(&profile.id))
                .map_or_else(|| "1 connection".to_owned(), |profile| profile.name.clone()),
            SearchScope::Connections(ids) => format!("{} connections", ids.len()),
        };
        format!("Search in: {value}")
    }

    /// Bring the catalog workers in line with the saved profiles and shared
    /// catalogs. `previous` is the saved profile before its change. A
    /// catalog that no connection uses any more is deleted with its cache.
    pub(super) fn sync_catalogs(&mut self, previous: Option<&Profile>, cx: &mut Context<Self>) {
        let old: HashSet<Uuid> = self.catalog.keys.values().copied().collect();
        self.sync_catalog_keys();
        let current: HashSet<Uuid> = self.catalog.keys.values().copied().collect();
        let retired: HashSet<Uuid> = old.difference(&current).copied().collect();
        // A connection that makes a new shared catalog brings its schemas.
        let seed = previous.and_then(|previous| {
            let key = self.catalog.key(previous.id);
            if !retired.contains(&previous.id) || old.contains(&key) {
                return None;
            }
            let seed = match self.catalog.connections.get(&previous.id) {
                Some(connection) => connection.catalog.clone().map(Seed::Catalog),
                None => self.catalog_cache(previous.id).map(|path| Seed::File {
                    path,
                    owner: previous.id,
                    identity: CatalogIdentity::of(previous),
                }),
            };
            Some((previous.id, seed?))
        });
        let keys: Vec<Uuid> = self.catalog.connections.keys().copied().collect();
        for key in keys {
            let config = self.catalog_config(key).filter(|_| !retired.contains(&key));
            match config {
                Some(config) => {
                    let connection = self.catalog.connections.get_mut(&key).unwrap();
                    connection
                        .live
                        .retain(|member| config.member(*member).is_some());
                    if let Some(worker) = &connection.worker {
                        worker.configure(config);
                    }
                }
                None => {
                    let connection = self.catalog.connections.remove(&key).unwrap();
                    match connection.worker {
                        Some(worker) if retired.contains(&key) => worker.delete(),
                        // Stop reading schemas. The cache file stays for a later enable.
                        Some(worker) => worker.shutdown(),
                        None => {}
                    }
                }
            }
        }
        for key in &retired {
            let seeded = matches!(&seed, Some((_, Seed::File { owner, .. })) if owner == key);
            if !seeded {
                self.delete_catalog_cache(*key);
            }
        }
        if let Some((member, seed)) = seed {
            let path = match &seed {
                Seed::File { path, .. } => Some(path.clone()),
                Seed::Catalog(_) => None,
            };
            self.ensure_catalog_with_seed(member, Some(seed));
            if self.catalog.worker(member).is_none()
                && let Some(path) = path
            {
                std::thread::spawn(move || storage::delete_catalog(&path));
            }
        }
        // Statuses of connections that left a catalog no longer apply.
        let keys = self.catalog.keys.clone();
        let connections = &self.catalog.connections;
        self.catalog.statuses = keys
            .iter()
            .filter_map(|(member, key)| {
                let status = &connections.get(key)?.status;
                Some((*member, status.of_member(*member)))
            })
            .collect();
        for index in 0..self.profiles.len() {
            let profile = &self.profiles[index];
            let id = profile.id;
            if !profile.catalog.browses() {
                // The row has no children now, so it is not expanded. A later
                // enable then starts with a collapsed connection.
                let connection = connection_id(id);
                let prefixes = Self::descendant_prefixes(id, None);
                let below = |row: &SharedString| {
                    *row == connection
                        || prefixes
                            .iter()
                            .any(|prefix| row.starts_with(prefix.as_str()))
                };
                self.catalog.expanded.retain(|row| !below(row));
                self.catalog.collapsed.retain(|row| !below(row));
            } else if self.catalog.expanded.contains(&connection_id(id)) {
                // An expanded connection shows its cache at once.
                self.ensure_catalog(id);
            }
        }
        self.rebuild_catalog_tree(cx);
    }

    /// Delete the cache file of the catalog `key`, off the window thread.
    fn delete_catalog_cache(&self, key: Uuid) {
        if let Some(path) = self.catalog_cache(key) {
            std::thread::spawn(move || storage::delete_catalog(&path));
        }
    }

    /// Read the cached catalogs of all connections that browse metadata so
    /// Quick Jump can search them offline.
    pub(super) fn ensure_all_catalogs(&mut self) {
        for index in 0..self.profiles.len() {
            let profile = self.profiles[index].id;
            self.ensure_catalog(profile);
        }
    }

    /// Selects the row of the connection `profile` and focuses the tree.
    pub(super) fn select_catalog_connection(
        &mut self,
        profile: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.catalog.state.update(cx, |state, cx| {
            let ix = state.index_of(&connection_id(profile));
            state.set_selected_index(ix, cx);
            if let Some(ix) = ix {
                state.scroll_to_item(ix, ScrollStrategy::Nearest);
            }
            state.focus(window, cx);
        });
    }

    /// Opens the Connections sidebar if hidden, expands the ancestors of
    /// `target`, selects it in the tree, scrolls it into view, and focuses
    /// the tree. Returns `true` when the target row is present and selected.
    pub(super) fn reveal_catalog_target(
        &mut self,
        target: CatalogTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let profile = match &target {
            CatalogTarget::Schema { profile, .. }
            | CatalogTarget::Relation { profile, .. }
            | CatalogTarget::Column { profile, .. } => *profile,
        };
        if !self
            .profiles
            .iter()
            .any(|candidate| candidate.id == profile)
        {
            return false;
        }
        if self.activity.read(cx).is_open() {
            self.activity
                .update(cx, |activity, cx| activity.close(window, cx));
        }
        self.uncover_workspace(window, cx);
        if !self.sidebar || self.sidebar_panel != SidebarPanel::Connections {
            self.show_sidebar_panel(SidebarPanel::Connections, window, cx);
        }
        self.ensure_catalog(profile);

        // Clear any tree filter so the revealed node is not hidden by a search.
        if !self.catalog.search.read(cx).value().is_empty() {
            self.catalog
                .search
                .update(cx, |search, cx| search.set_value("", window, cx));
            self.catalog.collapsed.clear();
        }

        let conn_id = connection_id(profile);
        match &target {
            CatalogTarget::Schema { schema, .. } => {
                // Expand the schema too, so that its tables show.
                let s_id = schema_id(profile, schema);
                self.catalog.expanded.insert(conn_id.clone());
                self.catalog.expanded.insert(s_id.clone());
                self.catalog.collapsed.remove(&conn_id);
                self.catalog.collapsed.remove(&s_id);
                if self.catalog_warm(profile)
                    && self
                        .catalog
                        .catalog(profile)
                        .and_then(|catalog| catalog.schemas.get(schema))
                        .is_some_and(|schema| schema.relations.is_none())
                {
                    self.refresh_catalog(profile, Scope::Schema(schema.clone()), cx);
                }
            }
            CatalogTarget::Relation {
                schema, relation, ..
            } => {
                // Expand the table too, so that its columns show.
                let s_id = schema_id(profile, schema);
                let r_id = relation_id(profile, schema, relation);
                self.catalog.expanded.insert(conn_id.clone());
                self.catalog.expanded.insert(s_id.clone());
                self.catalog.expanded.insert(r_id.clone());
                self.catalog.collapsed.remove(&conn_id);
                self.catalog.collapsed.remove(&s_id);
                self.catalog.collapsed.remove(&r_id);
                if self.catalog_warm(profile)
                    && self
                        .catalog
                        .catalog(profile)
                        .and_then(|catalog| catalog.relation(schema, relation))
                        .is_some_and(|relation| relation.columns.is_none())
                {
                    self.refresh_catalog(
                        profile,
                        Scope::Relation(schema.clone(), relation.clone()),
                        cx,
                    );
                }
            }
            CatalogTarget::Column {
                schema, relation, ..
            } => {
                let s_id = schema_id(profile, schema);
                let r_id = relation_id(profile, schema, relation);
                self.catalog.expanded.insert(conn_id.clone());
                self.catalog.expanded.insert(s_id.clone());
                self.catalog.expanded.insert(r_id.clone());
                self.catalog.collapsed.remove(&conn_id);
                self.catalog.collapsed.remove(&s_id);
                self.catalog.collapsed.remove(&r_id);
            }
        }

        self.rebuild_catalog_tree(cx);

        let target_id = match &target {
            CatalogTarget::Schema { schema, .. } => Some(schema_id(profile, schema)),
            CatalogTarget::Relation {
                schema, relation, ..
            } => Some(relation_id(profile, schema, relation)),
            CatalogTarget::Column {
                schema,
                relation,
                column,
                column_ix,
                ..
            } => {
                let r_id = relation_id(profile, schema, relation);
                let by_ix = column_ix
                    .map(|ix| column_id(&r_id, ix, column))
                    .filter(|id| self.catalog.nodes.contains_key(id));
                by_ix.or_else(|| {
                    self.catalog
                        .catalog(profile)
                        .and_then(|catalog| catalog.relation(schema, relation))
                        .and_then(|rel| rel.columns.as_deref())
                        .and_then(|columns| {
                            columns
                                .iter()
                                .enumerate()
                                .find(|(_, col)| col.name == *column)
                                .map(|(ix, col)| column_id(&r_id, ix, &col.name))
                        })
                })
            }
        };

        let Some(target_id) = target_id else {
            return false;
        };

        let mut selected = false;
        self.catalog.state.update(cx, |state, cx| {
            if let Some(ix) = state.index_of(&target_id) {
                state.set_selected_index(Some(ix), cx);
                state.scroll_to_item(ix, ScrollStrategy::Center);
                state.focus(window, cx);
                selected = true;
            }
        });
        cx.notify();
        selected
    }

    /// Inserts `text` at the cursor of the active query tab.
    fn insert_into_editor(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.tabs[self.active].input.clone();
        input.update(cx, |state, cx| {
            state.replace(text, window, cx);
            state.focus(window, cx);
        });
    }

    /// Opens a query tab named after a relation and runs `sql`, which
    /// selects its first rows.
    fn preview_rows(
        &mut self,
        profile: Uuid,
        relation: &str,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog_open() || !self.profiles.iter().any(|p| p.id == profile) {
            return;
        }
        // The new tab must show, so the maximized assistant steps aside.
        self.uncover_workspace(window, cx);
        let title: String = relation
            .chars()
            .filter(|ch| !ch.is_control())
            .take(MAX_TAB_TITLE)
            .collect();
        let title = if title.trim().is_empty() {
            "Query"
        } else {
            title.trim()
        };
        let mut saved = SavedTab::new(1, Some(profile));
        saved.title = unique_tab_title(title, |candidate| {
            self.tabs
                .iter()
                .any(|tab| tab.saved.profile == Some(profile) && tab.saved.title == candidate)
        });
        saved.sql = sql.clone();
        let tab = self.make_tab(saved, window, cx);
        self.tabs.push(tab);
        let index = self.tabs.len() - 1;
        self.activate(index, window, cx);
        self.run_tab_sql(index, sql, false, cx);
    }

    /// The ID prefixes of the rows below a connection, or below one of its
    /// schemas.
    fn descendant_prefixes(profile: Uuid, schema: Option<&str>) -> Vec<String> {
        match schema {
            None => vec![
                format!("s{SEPARATOR}{profile}{SEPARATOR}"),
                format!("r{SEPARATOR}{profile}{SEPARATOR}"),
            ],
            Some(schema) => vec![format!(
                "r{SEPARATOR}{profile}{SEPARATOR}{schema}{SEPARATOR}"
            )],
        }
    }

    /// Whether Collapse has rows to collapse below the connection or
    /// schema. The built tree knows which rows are open, also the rows that
    /// a search opens.
    pub(super) fn has_expanded_descendants(
        &self,
        profile: Uuid,
        schema: Option<&str>,
        cx: &App,
    ) -> bool {
        let prefixes = Self::descendant_prefixes(profile, schema);
        let state = self.catalog.state.read(cx);
        (0..).map_while(|ix| state.entry(ix)).any(|entry| {
            entry.is_expanded()
                && prefixes
                    .iter()
                    .any(|prefix| entry.item().id.starts_with(prefix.as_str()))
        })
    }

    /// Collapses every row below the connection, or below one of its schemas.
    /// The row itself stays expanded. During a search, this also collapses
    /// the schemas that the search expands.
    pub(super) fn collapse_catalog(
        &mut self,
        profile: Uuid,
        schema: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let prefixes = Self::descendant_prefixes(profile, schema);
        self.catalog.expanded.retain(|id| {
            !prefixes
                .iter()
                .any(|prefix| id.starts_with(prefix.as_str()))
        });
        let searching = !self.catalog.search.read(cx).value().trim().is_empty();
        if searching && schema.is_none() {
            let schemas: Vec<SharedString> = self
                .catalog
                .catalog(profile)
                .map(|catalog| {
                    catalog
                        .schemas
                        .keys()
                        .map(|name| schema_id(profile, name))
                        .collect()
                })
                .unwrap_or_default();
            self.catalog.collapsed.extend(schemas);
        }
        self.rebuild_catalog_tree(cx);
        cx.notify();
    }

    fn catalog_node_names(&self, node: &Node) -> Option<(String, String)> {
        let id = match node {
            Node::Schema { profile, .. }
            | Node::Relation { profile, .. }
            | Node::Column { profile, .. } => *profile,
            _ => return None,
        };
        let profile = self.profiles.iter().find(|profile| profile.id == id)?;
        node.names(profile.database_type, &profile.database)
    }

    /// The names of the row that the tree selects.
    fn selected_catalog_names(&self, cx: &App) -> Option<(String, String)> {
        let state = self.catalog.state.read(cx);
        self.catalog_node_names(self.catalog.node(&state.selected_item()?.id)?)
    }

    /// Whether keyboard focus is within the catalog tree. The Linux
    /// application menu uses it to pick the Copy action.
    #[cfg(not(target_os = "macos"))]
    pub(super) fn catalog_has_focus(&self, window: &Window, cx: &App) -> bool {
        self.catalog.focus.contains_focused(window, cx)
    }

    /// Copies the name of the selected row, like Copy Name in its menu.
    pub(super) fn copy_catalog_name(&mut self, cx: &mut Context<Self>) {
        if let Some((name, _)) = self.selected_catalog_names(cx) {
            cx.write_to_clipboard(ClipboardItem::new_string(name));
        }
    }

    /// Inserts the name of the selected row, like Insert into Editor in its menu.
    pub(super) fn insert_catalog_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, insert)) = self.selected_catalog_names(cx) {
            self.insert_into_editor(insert, window, cx);
        }
    }

    pub(super) fn open_catalog_menu(
        &mut self,
        id: SharedString,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = self.catalog.node(&id).cloned() else {
            return;
        };
        let Some((name, insert)) = self.catalog_node_names(&node) else {
            return;
        };
        let (profile, scope) = match &node {
            Node::Schema { profile, name, .. } => (*profile, Some(Scope::Schema(name.clone()))),
            Node::Relation {
                profile,
                schema,
                name,
                ..
            } => (
                *profile,
                Some(Scope::Relation(schema.clone(), name.clone())),
            ),
            Node::Column { profile, .. } => (*profile, None),
            Node::Connection(_) | Node::Notice { .. } => return,
        };
        let refreshing = scope.as_ref().is_some_and(|scope| {
            self.catalog
                .status(profile)
                .is_some_and(|status| status.includes(scope))
        });
        let has_commands = scope.is_some();
        let copy_label = if matches!(node, Node::Relation { .. }) {
            "Copy qualified name"
        } else {
            "Copy name"
        };
        let case = self.settings.sql_style().keyword_case;
        let refresh = scope.map(|scope| {
            cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.refresh_catalog(profile, scope.clone(), cx)
            })
        });
        let copy = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            cx.write_to_clipboard(ClipboardItem::new_string(name.clone()))
        };
        let insert = cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.insert_into_editor(insert.clone(), window, cx)
        });
        let details = match &node {
            Node::Relation {
                profile,
                dbt: Some(dbt),
                ..
            } => {
                let (profile, unique_id) = (*profile, dbt.unique_id.clone());
                let origin = id;
                Some(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_dbt_details(profile, &unique_id, window, cx);
                    this.dbt_details_origin = Some(origin.clone());
                }))
            }
            _ => None,
        };
        let kind = self
            .profiles
            .iter()
            .find(|candidate| candidate.id == profile)
            .map(|profile| profile.database_type);
        let preview = match (&node, kind) {
            (
                Node::Relation {
                    profile,
                    schema,
                    name: relation,
                    ..
                },
                Some(kind),
            ) => {
                let (profile, title) = (*profile, relation.clone());
                let preview = preview_sql(kind, schema, relation, case);
                Some(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.preview_rows(profile, &title, preview.clone(), window, cx)
                }))
            }
            _ => None,
        };
        let collapse = match &node {
            Node::Schema { name, .. } => {
                let has_expanded = self.has_expanded_descendants(profile, Some(name), cx);
                let schema = name.clone();
                Some((
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.collapse_catalog(profile, Some(&schema), cx)
                    }),
                    has_expanded,
                ))
            }
            _ => None,
        };
        let tree = self.catalog.state.read(cx).focus_handle(cx);
        self.open_context_menu_from(
            position,
            Some(tree),
            move |menu, _, _| {
                let menu = match preview {
                    Some(preview) => menu
                        .item(PopupMenuItem::new("Run preview query").on_click(preview))
                        .separator(),
                    None => menu,
                };
                let menu = match refresh {
                    Some(refresh) => menu.item(
                        PopupMenuItem::new("Refresh metadata")
                            .on_click(refresh)
                            .disabled(refreshing),
                    ),
                    None => menu,
                };
                let menu = match collapse {
                    Some((collapse, has_expanded)) => menu.item(
                        PopupMenuItem::new("Collapse")
                            .on_click(collapse)
                            .disabled(!has_expanded),
                    ),
                    None => menu,
                };
                let menu = if has_commands { menu.separator() } else { menu };
                let menu = menu
                    .item(PopupMenuItem::new(copy_label).on_click(copy))
                    .item(PopupMenuItem::new("Insert into editor").on_click(insert));
                match details {
                    Some(details) => menu
                        .separator()
                        .item(PopupMenuItem::new("Show dbt details").on_click(details)),
                    None => menu,
                }
            },
            window,
            cx,
        );
    }

    /// The status shown by a connection row and summarized by Activity.
    pub(super) fn connection_dot_status(&self, id: Uuid, cx: &App) -> Option<DotStatus> {
        let query_status = self
            .tabs
            .iter()
            .filter(|tab| tab.saved.profile == Some(id))
            .filter_map(|tab| {
                tab.dot_status().max(
                    self.settings
                        .assistant
                        .enabled
                        .then(|| self.tab_assistant_status(tab.saved.id))
                        .flatten()
                        .and_then(assistant_view::ThreadStatus::dot_status),
                )
            })
            .max();
        query_status.max(
            if self.activity.read(cx).activity().unseen_errors_of(id) > 0 {
                Some(DotStatus::Error)
            } else if self.catalog.is_refreshing(id)
                || self.external_authentication_pending(id)
                || self.mcp.busy_for(id)
            {
                Some(DotStatus::Working)
            } else {
                None
            },
        )
    }

    /// The button after the search field that picks the connections to
    /// search. It shows as selected when the search skips connections. It
    /// is as wide as the status slots and centered under New connection.
    fn search_scope_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let size = self.ui_px(STATUS_SLOT_WIDTH);
        let scope = self.catalog.scope.clone();
        let profiles: Vec<(Uuid, String)> = self
            .profiles
            .iter()
            .map(|profile| (profile.id, profile.name.clone()))
            .collect();
        let weak = cx.weak_entity();
        let label = self.search_scope_label();
        Button::new("search-scope")
            .ghost()
            .small()
            .w(size)
            .h(size)
            .flex_shrink_0()
            .icon(AssetIconName::ListFilter)
            .selected(!scope.is_all())
            .accessibility_label(label.clone())
            .tooltip(label)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let set = |scope: SearchScope| {
                    let weak = weak.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ =
                            weak.update(cx, |this, cx| this.set_search_scope(scope.clone(), cx));
                    }
                };
                // A scrollable menu always shows its scrollbar, so only a long
                // list of connections scrolls.
                let mut menu = menu
                    .scrollable(profiles.len() > SCOPE_MENU_CONNECTIONS)
                    .max_h(px(400.))
                    .item(
                        PopupMenuItem::new("All connections")
                            .checked(scope.is_all())
                            .on_click(set(SearchScope::All)),
                    )
                    .item(
                        PopupMenuItem::new("Current connection")
                            .checked(scope == SearchScope::Current)
                            .on_click(set(SearchScope::Current)),
                    )
                    .separator();
                for (id, name) in &profiles {
                    let mut toggled = scope.clone();
                    toggled.toggle(*id);
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(
                                matches!(&scope, SearchScope::Connections(ids) if ids.contains(id)),
                            )
                            .on_click(set(toggled)),
                    );
                }
                menu
            })
    }

    /// The Connections sidebar: its header, the search, and the tree.
    pub(super) fn connections(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let action_size = self.ui_px(workspace_view::SIDEBAR_HEADER_ACTION_SIZE);
        let active = self.active_profile();
        #[derive(Default)]
        struct TabSummary {
            connected: bool,
            unread_success: bool,
            running: bool,
            connecting: bool,
            unread_error: bool,
            query_status: Option<DotStatus>,
            assistant_states: Vec<assistant_view::ThreadStatus>,
        }
        let mut summaries: HashMap<Uuid, TabSummary> = HashMap::new();
        for tab in &self.tabs {
            if let Some(worker_id) = tab.worker_profile {
                let entry = summaries.entry(worker_id).or_default();
                if tab.connected {
                    entry.connected = true;
                    if tab.busy {
                        entry.running = true;
                    }
                } else if tab.busy {
                    entry.connecting = true;
                }
            }
            if let Some(saved_id) = tab.saved.profile {
                let entry = summaries.entry(saved_id).or_default();
                if tab.panel.has_unread_success() {
                    entry.unread_success = true;
                }
                if tab.panel.unread_error {
                    entry.unread_error = true;
                }
                let assistant_state = self
                    .settings
                    .assistant
                    .enabled
                    .then(|| self.tab_assistant_status(tab.saved.id))
                    .flatten();
                let tab_dot = tab
                    .dot_status()
                    .max(assistant_state.and_then(assistant_view::ThreadStatus::dot_status));
                entry.query_status = entry.query_status.max(tab_dot);
                if let Some(state) = assistant_state {
                    entry.assistant_states.push(state);
                }
            }
        }
        let activity = self.activity.read(cx).activity();
        let rows: Rc<HashMap<Uuid, ConnectionRow>> = Rc::new(
            self.profiles
                .iter()
                .map(|profile| {
                    let id = profile.id;
                    let summary = summaries.remove(&id).unwrap_or_default();
                    let refresh_error = self.catalog.connection_error(id);
                    let status = summary
                        .query_status
                        .max(if activity.unseen_errors_of(id) > 0 {
                            Some(DotStatus::Error)
                        } else if self.catalog.is_refreshing(id)
                            || self.external_authentication_pending(id)
                            || self.mcp.busy_for(id)
                        {
                            Some(DotStatus::Working)
                        } else {
                            None
                        });
                    let tooltip = StatusTooltip::new(
                        profile.name.clone(),
                        match status {
                            Some(DotStatus::Connected) => "Idle",
                            Some(DotStatus::Connecting) => "Connecting",
                            Some(DotStatus::Working) => "In use",
                            Some(DotStatus::Ready) if summary.unread_success => "Unread result",
                            Some(DotStatus::Ready) => "Unread reply",
                            Some(DotStatus::Error) => "Unread error",
                            Some(DotStatus::Attention) => "Needs approval",
                            None => "Disconnected",
                        },
                    )
                    .metadata("Host", profile.host.clone())
                    .metadata("User", profile.username.clone())
                    .when(profile.read_only, |tooltip| {
                        tooltip.metadata("Access", "Read-only")
                    });
                    (
                        id,
                        ConnectionRow {
                            database_type: profile.database_type,
                            name: profile.name.clone(),
                            tooltip,
                            connected: summary.connected,
                            unread_success: summary.unread_success,
                            status,
                            assistant_states: summary.assistant_states,
                            refresh_error: refresh_error.is_some(),
                            running: summary.running || self.mcp.busy_for(id),
                            connecting: self.external_authentication_pending(id)
                                || summary.connecting,
                            refreshing: self.catalog.is_refreshing(id),
                            unread_error: activity.unseen_errors_of(id) > 0 || summary.unread_error,
                            active: active == Some(id),
                        },
                    )
                })
                .collect(),
        );
        let context = Rc::new(RowContext {
            nodes: self.catalog.nodes.clone(),
            relation_columns: self.catalog.relation_columns.clone(),
            tree_generation: self.catalog.tree_generation,
            seen_errors: self.catalog.seen_errors.clone(),
            rows,
            weak: cx.weak_entity(),
            sidebar_view: self.sidebar_view.downgrade(),
            tree: self.catalog.state.clone(),
            scale: self.settings.ui_scale,
            widths: self.catalog.widths.clone(),
            tips: self.catalog.tips.clone(),
            // A tooltip would cover the open menu.
            menu_open: self.menu.is_some(),
            focused: self.catalog.focus.contains_focused(window, cx),
            relation_types_cache: self.catalog.relation_types_cache.clone(),
        });
        let tree = self.catalog.state.clone();
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .child(
                // The header actions have the same size and place as the
                // Sign-ins header actions.
                self.sidebar_header("Connections", cx).child(
                    self.sidebar_header_actions()
                        .child(
                            Button::new("paste-connection")
                                .ghost()
                                .small()
                                .w(action_size)
                                .h(action_size)
                                .icon(gpui_kit::assets::IconName::ClipboardPaste)
                                .accessibility_label("Paste connection")
                                .tooltip("Paste connection")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.paste_connection(&PasteConnection, window, cx)
                                })),
                        )
                        .child(
                            Button::new("add-connection")
                                .ghost()
                                .small()
                                .w(action_size)
                                .h(action_size)
                                .icon(IconName::Plus)
                                .accessibility_label("New connection")
                                .tooltip("New connection")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.edit_profile(Profile::default(), true, window, cx)
                                })),
                        ),
                ),
            )
            .when(!self.profiles.is_empty(), |el| {
                // Match the query toolbar band so the search box and the Run
                // button share a centerline. The bottom padding stands in for
                // the toolbar border. The first row adds its own top padding,
                // so the tree moves up by that padding and the border to make
                // the gap below the search box match the gap above it. The
                // scope button uses the padding and the gap of the header, so
                // it is under New connection.
                el.child(
                    h_flex()
                        .h_12()
                        .px_2()
                        .gap_1()
                        .pb_px()
                        .mb(-(px(1.) + window.rem_size() * 0.125))
                        .flex_shrink_0()
                        .child(
                            Input::new(&self.catalog.search)
                                .smooth_caret(self.settings.editor_smooth_caret)
                                .flex_1()
                                .min_w_0()
                                .focus_ring(false)
                                .cleanable(true)
                                .aria_label("Search connections and relations"),
                        )
                        .child(self.search_scope_button(cx)),
                )
            })
            .child(
                div()
                    .id("connections-list")
                    .test_support()
                    .track_focus(&self.catalog.focus)
                    .key_context("Connections")
                    .on_action(cx.listener(|this, _: &MoveConnectionUp, _, cx| {
                        this.move_selected_connection(false, cx)
                    }))
                    .on_action(cx.listener(|this, _: &MoveConnectionDown, _, cx| {
                        this.move_selected_connection(true, cx)
                    }))
                    .on_action(
                        cx.listener(|this, _: &CopyCatalogName, _, cx| this.copy_catalog_name(cx)),
                    )
                    .on_action(cx.listener(|this, _: &InsertCatalogName, window, cx| {
                        this.insert_catalog_name(window, cx)
                    }))
                    .flex_1()
                    .min_h_0()
                    // Rows keep a margin from the sidebar edges. The scrollbar
                    // stays at the edge, above the rows.
                    .px_2()
                    .child(
                        Tree::new(&tree)
                            .item(move |_, entry, state, window, cx| {
                                render_entry(entry, state, &context, window, cx)
                            })
                            .list_style(StyleRefinement::default().size_full())
                            .size_full(),
                    )
                    .vertical_scrollbar(&self.catalog.state.read(cx).scroll_handle().clone()),
            )
    }
}

/// What the rows of one frame share.
struct RowContext {
    nodes: Rc<HashMap<SharedString, Node>>,
    relation_columns: Rc<RelationColumns>,
    tree_generation: u64,
    seen_errors: Rc<HashMap<Uuid, HashSet<Uuid>>>,
    rows: Rc<HashMap<Uuid, ConnectionRow>>,
    weak: WeakEntity<Qrow>,
    sidebar_view: WeakEntity<workspace_view::QrowPart>,
    tree: Entity<TreeState>,
    scale: f32,
    widths: Rc<RefCell<HashMap<SharedString, Pixels>>>,
    tips: Rc<RefCell<HashMap<SharedString, RowTip>>>,
    menu_open: bool,
    /// Whether the tree has the focus. A selection without it is not shown.
    focused: bool,
    /// Cached across frames for `(row_width, rem_size, font_family, tree_generation)`:
    /// whether the data types of all columns of a relation fit beside their names.
    relation_types_cache: Rc<RefCell<RelationTypesCache>>,
}

impl RowContext {
    /// Records the current tooltip of the row `id` for its open tooltip view.
    fn record_tip(
        &self,
        id: &SharedString,
        text: impl Into<RowTooltip>,
        truncation: Option<Truncation>,
    ) {
        let mut tips = self.tips.borrow_mut();
        if tips.len() >= MAX_LABEL_WIDTHS && !tips.contains_key(id) {
            tips.clear();
        }
        tips.insert(
            id.clone(),
            RowTip {
                text: text.into(),
                truncation,
            },
        );
    }

    /// A tooltip that follows the tooltip that the row `id` records.
    fn live_tooltip(
        &self,
        id: &SharedString,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        let (id, tips, widths) = (id.clone(), self.tips.clone(), self.widths.clone());
        move |_, cx| {
            let (id, tips, widths) = (id.clone(), tips.clone(), widths.clone());
            cx.new(|_| LiveTooltip {
                id,
                tips,
                widths,
                shown: None,
            })
            .into()
        }
    }

    /// Records the laid-out width of the label `key` during prepaint.
    /// Records the bottom edge of the row `key`, so that its context menu
    /// opens below the row and leaves its label visible. The probe covers
    /// its parent, which must be positioned.
    fn bottom_probe(&self, key: SharedString) -> impl IntoElement + use<> {
        let widths = self.widths.clone();
        canvas(
            move |bounds, _, _| {
                let mut widths = widths.borrow_mut();
                if widths.len() >= MAX_LABEL_WIDTHS && !widths.contains_key(&key) {
                    widths.clear();
                }
                widths.insert(key, bounds.bottom());
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// Where the context menu of the row `key` opens for a click at
    /// `position`: below the row, at the pointer column.
    fn menu_position(&self, key: SharedString) -> impl Fn(Point<Pixels>) -> Point<Pixels> + use<> {
        let widths = self.widths.clone();
        move |position| {
            let bottom = widths.borrow().get(&key).copied();
            point(position.x, bottom.unwrap_or(position.y).max(position.y))
        }
    }

    /// Records the width of the tree rows under `key`. Rows decide from it
    /// whether a detail fits, so a new width, for example after a window or
    /// sidebar resize, renders the tree again with the current width.
    fn record_row_width(
        &self,
        key: SharedString,
    ) -> impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + use<> {
        let widths = self.widths.clone();
        let sidebar_view = self.sidebar_view.clone();
        move |bounds, _, cx| {
            let width = bounds.size.width;
            let changed = {
                let mut widths = widths.borrow_mut();
                if widths.len() >= MAX_LABEL_WIDTHS && !widths.contains_key(&key) {
                    widths.clear();
                }
                widths.insert(key, width) != Some(width)
            };
            if changed {
                cx.defer(move |cx| {
                    let _ = sidebar_view.update(cx, |_, cx| cx.notify());
                });
            }
        }
    }

    fn record_width(
        &self,
        key: SharedString,
    ) -> impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + use<> {
        let widths = self.widths.clone();
        move |bounds, _, _| {
            let mut widths = widths.borrow_mut();
            if widths.len() >= MAX_LABEL_WIDTHS && !widths.contains_key(&key) {
                widths.clear();
            }
            widths.insert(key, bounds.size.width);
        }
    }
}

/// The labels of a row whose cut text a tooltip can show.
struct Truncation {
    /// Each label: its width key, its text, and its font size in rems.
    labels: Vec<(SharedString, String, f32)>,
}

impl Truncation {
    /// Whether the last laid-out frame cut one of the labels.
    fn is_truncated(
        &self,
        widths: &HashMap<SharedString, Pixels>,
        window: &Window,
        cx: &App,
    ) -> bool {
        self.labels.iter().any(|(key, text, rems)| {
            let Some(width) = widths.get(key).copied() else {
                return false;
            };
            let run = TextRun {
                len: text.len(),
                font: font(cx.theme().font_family.clone()),
                color: cx.theme().foreground,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let size = window.rem_size() * *rems;
            let shaped = window.text_system().shape_line(
                SharedString::from(text.clone()),
                size,
                &[run],
                None,
            );
            // Half a pixel absorbs rounding of the laid-out width.
            shaped.width > width + px(0.5)
        })
    }
}

/// The current tooltip of a row. The row writes it in each frame.
#[derive(Clone, PartialEq)]
enum RowTooltip {
    Text(String),
    Tree(TreeTip),
    Status(StatusTooltip),
}

impl From<TreeTip> for RowTooltip {
    fn from(tip: TreeTip) -> Self {
        Self::Tree(tip)
    }
}

impl From<String> for RowTooltip {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<StatusTooltip> for RowTooltip {
    fn from(tooltip: StatusTooltip) -> Self {
        Self::Status(tooltip)
    }
}

struct RowTip {
    text: RowTooltip,
    /// `None` when the tooltip has a comment or an error, so it always shows.
    truncation: Option<Truncation>,
}

/// The tooltip that GPUI opens for a row. GPUI keeps an open tooltip while
/// the pointer stays on its row, so the view reads the row's current tooltip
/// in each frame: an error that arrives during a hover shows at once, and a
/// name that fits shows nothing.
struct LiveTooltip {
    id: SharedString,
    tips: Rc<RefCell<HashMap<SharedString, RowTip>>>,
    widths: Rc<RefCell<HashMap<SharedString, Pixels>>>,
    /// The tooltip on screen and its text. It changes only with the text.
    shown: Option<(RowTooltip, AnyView)>,
}

impl Render for LiveTooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = self.tips.borrow().get(&self.id).and_then(|tip| {
            tip.truncation
                .as_ref()
                .is_none_or(|truncation| truncation.is_truncated(&self.widths.borrow(), window, cx))
                .then(|| tip.text.clone())
        });
        match text {
            Some(text) => {
                if self.shown.as_ref().is_none_or(|(shown, _)| *shown != text) {
                    let view = match &text {
                        RowTooltip::Text(text) => row_tooltip_view(text, window, cx),
                        RowTooltip::Tree(tip) => tree_tooltip_view(tip, window, cx),
                        RowTooltip::Status(tooltip) => tooltip.build(None, window, cx),
                    };
                    self.shown = Some((text, view));
                }
                div().children(self.shown.as_ref().map(|(_, view)| view.clone()))
            }
            None => {
                self.shown = None;
                div()
            }
        }
    }
}

/// The tree row of `entry`. The highlight is inset in the row, so the
/// highlights of adjacent rows keep a gap.
fn render_entry(
    entry: &TreeEntry,
    state: TreeEntryState,
    context: &RowContext,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let RowContext {
        nodes,
        rows,
        weak,
        tree,
        scale,
        menu_open,
        ..
    } = context;
    let scale = *scale;
    let ui_px = |value: f32| px(scale * value);
    // The highlights follow the focus and the menu: a row stays selected in
    // the tree, but it shows that only while the tree has the focus.
    let selected = state.is_selected() && context.focused;
    let right_clicked = state.is_right_clicked() && *menu_open;
    let id = entry.item().id.clone();
    let disclosure = div()
        .id(child_id(&id, "disclosure"))
        .test_support()
        .w(ui_px(16.))
        .flex_shrink_0()
        .flex()
        .justify_center()
        .when(entry.is_folder(), |el| {
            el.child(
                Icon::new(if entry.is_expanded() {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall()
                .text_color(cx.theme().muted_foreground),
            )
        });
    // Each level indents by the disclosure and the gap after it, so the
    // disclosure of a row is under the icon of its parent. Column rows have
    // no disclosure lane, so their icon is under the icon of their relation.
    let indent = ui_px(8. + (16. + ROW_GAP) * entry.depth() as f32);
    let Some(node) = nodes.get(&id) else {
        return div().h(ui_px(ROW_HEIGHT)).into_any_element();
    };
    // Clicks on rows focus the tree for keyboard navigation. They do not
    // stop propagation, so the tree also selects and expands the row.
    let focus = {
        let tree = tree.clone();
        move |_: &MouseDownEvent, window: &mut Window, cx: &mut App| {
            tree.update(cx, |tree, cx| tree.focus(window, cx));
        }
    };
    if let Node::Connection(profile) = node {
        let Some(row) = rows.get(profile) else {
            return div().into_any_element();
        };
        return div()
            .w_full()
            .h(ui_px(ROW_HEIGHT))
            .py_0p5()
            .child(
                connection_row(&id, *profile, row, selected, disclosure, context, cx)
                    .pl(ui_px(8.))
                    .h_full()
                    .on_mouse_down(MouseButton::Left, focus),
            )
            .into_any_element();
    }
    let (icon, label, detail, loading, error, tooltip): (
        Option<AssetIconName>,
        SharedString,
        Option<String>,
        bool,
        Option<String>,
        Option<TreeTip>,
    ) = match node {
        Node::Schema {
            name,
            relations,
            loading,
            error,
            ..
        } => (
            Some(AssetIconName::Database),
            name.clone().into(),
            relations.map(|count| count.to_string()),
            *loading,
            error.clone(),
            row_tooltip(name, None, error.as_deref()),
        ),
        Node::Relation {
            name,
            kind,
            comment,
            loading,
            error,
            dbt,
            ..
        } => {
            // The dbt description adds a line. The details sheet has the
            // full text of a long description.
            let description = dbt.as_ref().and_then(|dbt| dbt.description.clone());
            let cut = dbt.as_ref().is_some_and(|dbt| dbt.description_cut);
            (
                Some(match kind {
                    RelationKind::Table => AssetIconName::Table,
                    RelationKind::View => AssetIconName::Eye,
                }),
                name.clone().into(),
                dbt.as_ref().map(|dbt| dbt.detail.clone()),
                *loading,
                error.clone(),
                row_tooltip(name, comment.as_deref(), error.as_deref()).map(|tip| {
                    tip.description(description)
                        .hint(cut.then_some(DESCRIPTION_HINT))
                }),
            )
        }
        Node::Column {
            name,
            data_type,
            comment,
            description,
            description_cut,
            ..
        } => (
            Some(AssetIconName::Minus),
            name.clone().into(),
            Some(data_type.clone()),
            false,
            None,
            row_tooltip(name, comment.as_deref(), None).map(|mut tip| {
                tip.data_type = Some(data_type.clone());
                tip.description(description.clone())
                    .hint(description_cut.then_some(DESCRIPTION_HINT))
            }),
        ),
        Node::Notice {
            profile,
            text,
            tone,
            refresh,
        } => {
            if text.is_empty() {
                return div().h(ui_px(ROW_HEIGHT)).into_any_element();
            }
            // A search notice has no parent row. Its text starts where the
            // text of the search field starts: the search row and the tree
            // have the same side padding, and the field adds its border and
            // its padding.
            if profile.is_nil() {
                return h_flex()
                    .id(id.clone())
                    .w_full()
                    .h(ui_px(ROW_HEIGHT))
                    .pl(px(1.) + gpui_kit::component::Size::Medium.input_px())
                    .pr(ui_px(STATUS_SLOT_WIDTH / 2.))
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        div()
                            .id(child_id(&id, "label"))
                            .test_support()
                            .min_w_0()
                            .truncate()
                            .child(text.clone()),
                    )
                    .into_any_element();
            }
            return notice_row(&id, *profile, text, *tone, refresh.clone(), weak, scale, cx)
                .pl(indent)
                .into_any_element();
        }
        Node::Connection(_) => unreachable!(),
    };
    let error_status = error.as_ref().and_then(|_| match node {
        Node::Schema {
            profile,
            name,
            error_id,
            ..
        }
        | Node::Relation {
            profile,
            name,
            error_id,
            ..
        } if !error_id.is_some_and(|id| {
            context
                .seen_errors
                .get(profile)
                .is_some_and(|seen| seen.contains(&id))
        }) =>
        {
            Some((*profile, format!("{name}, refresh error, show Activity")))
        }
        _ => None,
    });
    let menu_id = id.clone();
    let schema_detail = matches!(node, Node::Schema { .. });
    let detail = detail.filter(|_| !schema_detail || (!loading && error_status.is_none()));
    let leaf = matches!(node, Node::Column { .. });
    // The name comes first: a data type or a dbt kind shows only when it fits
    // next to the full name. The width of the row does not depend on the
    // detail, so the choice is stable from frame to frame.
    // All rows of the tree have the same width, so one value serves every
    // row, also a row that scrolls into view.
    let row_key = SharedString::new_static(ROW_WIDTH_KEY);
    let row_width = context.widths.borrow().get(&row_key).copied();
    let fits = |label: &str, detail: &str| {
        let Some(row_width) = row_width else {
            return true;
        };
        let measure = |text: &str, rems: f32| {
            let run = TextRun {
                len: text.len(),
                font: font(cx.theme().font_family.clone()),
                color: cx.theme().foreground,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_line(
                    SharedString::from(text.to_owned()),
                    window.rem_size() * rems,
                    &[run],
                    None,
                )
                .width
        };
        let lanes = if leaf { 1. } else { 2. };
        let fixed = indent + ui_px((16. + ROW_GAP) * lanes + ROW_GAP + 8.);
        fixed + measure(label, 0.875) + measure(detail, 0.75) <= row_width
    };
    let detail = detail.filter(|detail| match node {
        _ if schema_detail => true,
        Node::Column {
            profile,
            schema,
            relation,
            ..
        } => {
            let cache_key = (
                row_width,
                window.rem_size(),
                cx.theme().font_family.clone(),
                context.tree_generation,
            );
            let key = (*profile, schema.clone(), relation.clone());
            {
                let mut cache = context.relation_types_cache.borrow_mut();
                if cache.key.as_ref() != Some(&cache_key) {
                    cache.key = Some(cache_key);
                    cache.fits.clear();
                } else if let Some(&fit) = cache.fits.get(&key) {
                    return fit;
                }
            }
            let fit = context.relation_columns.get(&key).is_none_or(|columns| {
                columns
                    .iter()
                    .all(|(name, data_type)| fits(name, data_type))
            });
            context
                .relation_types_cache
                .borrow_mut()
                .fits
                .insert(key, fit);
            fit
        }
        _ => fits(&label, detail),
    });
    // Show the tooltip only when it adds text: a name that the row cuts, a
    // comment, or an error.
    let label_key = child_id(&id, "label");
    let detail_key = child_id(&id, "detail");
    let has_comment = match node {
        Node::Relation { comment, dbt, .. } => {
            comment.is_some() || dbt.as_ref().is_some_and(|dbt| dbt.description.is_some())
        }
        Node::Column {
            comment,
            description,
            ..
        } => comment.is_some() || description.is_some(),
        _ => false,
    };
    let truncation = (!has_comment && error.is_none()).then(|| Truncation {
        labels: [(label_key.clone(), label.to_string(), 0.875)]
            .into_iter()
            .chain(
                detail
                    .clone()
                    .map(|detail| (detail_key.clone(), detail, 0.75)),
            )
            .collect(),
    });
    if let Some(text) = &tooltip {
        context.record_tip(&id, text.clone(), truncation);
    }
    let row = h_flex()
        .id(id.clone())
        .size_full()
        .on_prepaint(context.record_row_width(row_key))
        .pl(indent)
        .when(!schema_detail && !loading && error_status.is_none(), |el| {
            el.pr_2()
        })
        .gap(ui_px(ROW_GAP))
        .text_sm()
        .rounded(cx.theme().radius)
        .relative()
        .when(right_clicked, |el| el.bg(cx.theme().accent))
        .when(!right_clicked, |el| {
            el.hover(|el| el.bg(cx.theme().tokens.list_hover))
        })
        .text_color(cx.theme().sidebar_foreground)
        .when(!leaf, |el| el.child(disclosure))
        .child(
            div()
                .id(child_id(&id, "icon"))
                .test_support()
                .w(ui_px(16.))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .when_some(icon, |el, icon| {
                    el.child(
                        Icon::new(icon)
                            .xsmall()
                            .text_color(cx.theme().muted_foreground),
                    )
                }),
        )
        .child(
            div()
                .id(label_key.clone())
                .test_support()
                .relative()
                // The name keeps its width before the detail does: the detail
                // shrinks much faster when the row is short.
                .flex_grow(1.)
                .min_w_0()
                .truncate()
                .child(label)
                .on_prepaint(context.record_width(label_key)),
        )
        .when_some(detail, |el, detail| {
            el.child(
                div()
                    .id(detail_key.clone())
                    .test_support()
                    .relative()
                    .when(!schema_detail, |el| {
                        el.min_w(ui_px(DETAIL_MIN_WIDTH)).flex_shrink(DETAIL_SHRINK)
                    })
                    .when(schema_detail, |el| el.flex_shrink_0())
                    .max_w(ui_px(120.))
                    .truncate()
                    .when(schema_detail, |el| {
                        el.min_w(ui_px(STATUS_SLOT_WIDTH)).flex().justify_center()
                    })
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(detail)
                    .on_prepaint(context.record_width(detail_key)),
            )
        })
        .when(loading && error_status.is_none(), |el| {
            el.child(
                status_lane(child_id(&id, "busy"), ui_px(STATUS_SLOT_WIDTH))
                    .test_support()
                    .child(Spinner::new().xsmall().color(cx.theme().muted_foreground)),
            )
        })
        .when_some(error_status, |el, (profile, label)| {
            el.child(
                h_flex()
                    .id(child_id(&id, "error-status"))
                    .h_full()
                    .child(
                        status_slot(
                            child_id(&id, "error-icon").to_string(),
                            ui_px(STATUS_SLOT_WIDTH),
                            label,
                            show_activity(profile, weak),
                            cx,
                        )
                        .child(DotStatus::Error.dot(cx)),
                    )
                    .when(!*menu_open, |el| el.tooltip(context.live_tooltip(&id)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            )
        })
        .when(selected, |el| el.child(focus_outline(cx)))
        .when(tooltip.is_some() && !*menu_open, |el| {
            el.tooltip(context.live_tooltip(&id))
        })
        .on_mouse_down(MouseButton::Left, focus)
        .on_mouse_down(MouseButton::Right, {
            let weak = weak.clone();
            let menu_position = context.menu_position(child_id(&id, "bottom"));
            move |event, window, cx| {
                let (id, position) = (menu_id.clone(), menu_position(event.position));
                let _ = weak.update(cx, |_, cx| {
                    cx.defer_in(window, move |this, window, cx| {
                        this.open_catalog_menu(id, position, window, cx)
                    })
                });
            }
        });
    div()
        .relative()
        .w_full()
        .h(ui_px(ROW_HEIGHT))
        .py_0p5()
        .child(row)
        .child(context.bottom_probe(child_id(&id, "bottom")))
        .into_any_element()
}

/// The tooltip view of a schema, table, or column row: its name leads, and
/// a hint is secondary. Its text is an observed element, so tests can find
/// the tooltip that a hover opens.
fn tree_tooltip_view(tip: &TreeTip, window: &mut Window, cx: &mut App) -> AnyView {
    let tip = tip.clone();
    // The parse of the short description happens once for each tooltip.
    let description = tip
        .description
        .as_deref()
        .map(|text| cx.new(|cx| TextViewState::markdown(text, cx)));
    Tooltip::element(move |_, cx| {
        // Long comments wrap instead of making the tooltip as wide as the
        // window.
        v_flex()
            .id("catalog-tooltip")
            .max_w(rems(TOOLTIP_WIDTH_REMS))
            .test_support()
            .aria_label(tip.text())
            .gap_0p5()
            .child(
                h_flex()
                    .w_full()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .id("catalog-tooltip-title")
                            .test_support()
                            .min_w_0()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child(tip.title.clone()),
                    )
                    .when_some(tip.data_type.as_ref(), |header, data_type| {
                        header.child(
                            div()
                                .id("catalog-tooltip-type")
                                .test_support()
                                .text_color(cx.theme().muted_foreground)
                                .child(data_type.clone()),
                        )
                    }),
            )
            .children(tip.comment.clone())
            .when_some(description.as_ref(), |tooltip, state| {
                tooltip.child(
                    // Markdown can have content of any height, like an
                    // image, so the tooltip shows only its start.
                    div()
                        .id("catalog-tooltip-description")
                        .test_support()
                        .max_h(rems(TOOLTIP_DESCRIPTION_REMS))
                        .overflow_hidden()
                        .child(
                            TextView::new(state)
                                .style(TextViewStyle::default().paragraph_gap(rems(0.)))
                                .selectable(false),
                        ),
                )
            })
            .children(tip.error.clone())
            .when_some(tip.hint, |tooltip, hint| {
                tooltip.child(
                    div()
                        .id("catalog-tooltip-hint")
                        .test_support()
                        .aria_label(hint)
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(hint),
                )
            })
    })
    .build(window, cx)
}

/// The tooltip view of a tree row. Its text is an observed element, so tests
/// can find the tooltip that a hover opens.
fn row_tooltip_view(text: &str, window: &mut Window, cx: &mut App) -> AnyView {
    let text = SharedString::from(text.to_owned());
    Tooltip::element(move |_, _| {
        // Long comments wrap instead of making the tooltip as wide as the
        // window.
        div()
            .id("catalog-tooltip")
            .max_w(rems(TOOLTIP_WIDTH_REMS))
            .test_support()
            .aria_label(text.clone())
            .child(text.clone())
    })
    .build(window, cx)
}

/// A column type in lowercase, so that all connection types look the same.
/// Quoted names, such as a PostgreSQL type `"MyEnum"`, keep their case.
pub(super) fn display_type(data_type: &str) -> String {
    let mut quote = None;
    data_type
        .chars()
        .map(|c| {
            match quote {
                Some(open) if c == open => quote = None,
                None if c == '"' || c == '`' => quote = Some(c),
                _ => {}
            }
            if quote.is_some() {
                c
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect()
}

/// The widest tree tooltip, at the standard text size.
const TOOLTIP_WIDTH_REMS: f32 = 26.;

/// The tallest dbt description in a tree tooltip. A cut description has
/// approximately six lines.
const TOOLTIP_DESCRIPTION_REMS: f32 = 12.;

/// The longest error summary in a tooltip, in characters.
const ERROR_SUMMARY_CHARS: usize = 200;

/// The first line of a catalog row error, cut to [`ERROR_SUMMARY_CHARS`].
pub(super) fn error_summary(error: &str) -> String {
    let line = error
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let mut summary: String = line.chars().take(ERROR_SUMMARY_CHARS).collect();
    if summary.len() < line.len() {
        summary.push('…');
    }
    summary
}

/// The hint under a dbt description that the tooltip cuts.
/// How much faster the detail of a row shrinks than its name.
const DETAIL_SHRINK: f32 = 24.;
/// The narrowest detail, which still shows a letter and the ellipsis.
const DETAIL_MIN_WIDTH: f32 = 24.;

const DESCRIPTION_HINT: &str = "Open dbt details to see the full description.";

/// The tooltip of a schema, table, or column row.
#[derive(Clone, Debug, PartialEq)]
struct TreeTip {
    /// The full name, which the row can truncate.
    title: String,
    data_type: Option<String>,
    comment: Option<String>,
    /// The dbt description, in Markdown.
    description: Option<String>,
    error: Option<String>,
    hint: Option<&'static str>,
}

impl TreeTip {
    fn description(mut self, description: Option<String>) -> Self {
        self.description = description;
        self
    }

    fn hint(mut self, hint: Option<&'static str>) -> Self {
        self.hint = hint;
        self
    }

    /// All the text, one part on each line.
    fn text(&self) -> String {
        let title = match &self.data_type {
            Some(data_type) => format!("{} {data_type}", self.title),
            None => self.title.clone(),
        };
        [
            Some(title.as_str()),
            self.comment.as_deref(),
            self.description.as_deref(),
            self.error.as_deref(),
            self.hint,
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
    }
}

/// The tooltip of a tree row: its full name, which the row can truncate,
/// then its comment or its error.
fn row_tooltip(name: &str, comment: Option<&str>, error: Option<&str>) -> Option<TreeTip> {
    Some(TreeTip {
        title: name.to_owned(),
        data_type: None,
        comment: comment.map(str::to_owned),
        description: None,
        error: error.map(error_summary),
        hint: None,
    })
}

/// A fixed trailing lane for a tree status icon or count.
fn status_lane(id: SharedString, width: Pixels) -> Stateful<Div> {
    div()
        .id(id)
        .w(width)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
}

/// A button for one status dot at the end of a catalog row. The header and
/// the list have the same side padding, so a slot as wide as the header's New
/// Connection button at the row end has the same centerline. Like the row's
/// own button, the slot paints no fill: a hover square on the row fill looks
/// like a second, misaligned highlight.
fn status_slot(
    id: String,
    width: Pixels,
    label: String,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Button {
    Button::new(SharedString::from(id))
        .custom(
            ButtonCustomVariant::new(cx)
                .color(transparent_black())
                .hover(transparent_black())
                .active(transparent_black())
                .shadow(false),
        )
        .small()
        .h_full()
        .w(width)
        .flex_shrink_0()
        .accessibility_label(label)
        .on_click(on_click)
}

/// A click on a status dot of a catalog row opens the Activity of the
/// connection, which has the details.
fn show_activity(
    id: Uuid,
    weak: &WeakEntity<Qrow>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let weak = weak.clone();
    move |_, window, cx| {
        cx.stop_propagation();
        let _ = weak.update(cx, |this, cx| this.open_activity(Some(id), window, cx));
    }
}

/// The outline of the selected tree row while the tree has the focus. The
/// row must be `relative`, and the outline must be its last child, so that
/// hover fills of the row's controls do not cover it.
fn focus_outline(cx: &App) -> Div {
    div()
        .absolute()
        .inset_0()
        .size_full()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().ring)
}

/// The row of a connection: the disclosure and the connection button.
fn connection_row(
    entry: &SharedString,
    id: Uuid,
    row: &ConnectionRow,
    keyboard_position: bool,
    disclosure: impl IntoElement,
    context: &RowContext,
    cx: &App,
) -> Stateful<Div> {
    let (menu_open, weak) = (context.menu_open, &context.weak);
    // As wide as the header's New Connection button.
    let slot_width = px(context.scale * STATUS_SLOT_WIDTH);
    let has_status = row.status.is_some();
    // The tooltip can change while it is open: a refresh error arrives or
    // goes away.
    context.record_tip(entry, row.tooltip.clone(), None);
    let accessibility_label = format!(
        "{}{}{}{}{}{}{}",
        row.name,
        if row.running { ", running" } else { "" },
        if row.connecting { ", connecting" } else { "" },
        if row.refreshing {
            ", refreshing schemas"
        } else {
            ""
        },
        if row.unread_error {
            ", unread error"
        } else {
            ""
        },
        if row.unread_success {
            ", unread query result"
        } else {
            ""
        },
        if row.refresh_error {
            ", refresh error"
        } else {
            ""
        }
    );
    let foreground = cx.theme().sidebar_foreground;
    // Only the current query connection paints an accent fill. An inset focus
    // outline shows the keyboard position, also without schema browsing.
    // The button itself paints no background.
    let button = Button::new(SharedString::from(format!("profile-{id}")))
        .custom(
            ButtonCustomVariant::new(cx)
                .color(transparent_black())
                .hover(transparent_black())
                .active(transparent_black())
                .foreground(foreground)
                .shadow(false),
        )
        .small()
        .h_full()
        .flex_1()
        .min_w_0()
        // The tree owns the icon and label lanes, including their padding.
        .pl_0()
        // A status slot ends at the row end. Without one, the name keeps a
        // margin from the highlight edge.
        .pr_0()
        .accessibility_label(accessibility_label.clone())
        .child(
            h_flex()
                .id(SharedString::from(format!("connection-drag-{id}")))
                .cursor(CursorStyle::OpenHand)
                .on_drag(
                    DragConnection {
                        id,
                        name: row.name.clone(),
                        database_type: row.database_type,
                    },
                    |drag, _, _, cx| cx.new(|_| drag.clone()),
                )
                .h_full()
                .w_full()
                .min_w_0()
                .text_base()
                .line_height(relative(1.25))
                .items_center()
                .gap(px(context.scale * ROW_GAP))
                .when(!has_status, |el| el.pr_3())
                .child(
                    div()
                        .id(child_id(entry, "icon"))
                        .test_support()
                        .role(Role::Image)
                        .aria_label(format!("{} database", row.database_type.label()))
                        .w(px(context.scale * 16.))
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .child(
                            gpui_kit::component::Icon::default()
                                .path(crate::assets::connection_icon(row.database_type))
                                .size_4(),
                        ),
                )
                .child(
                    div()
                        .id(child_id(entry, "label"))
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(row.name.clone()),
                ),
        )
        .on_click({
            let weak = weak.clone();
            move |_, window, cx| {
                let _ = weak.update(cx, |this, cx| this.switch_profile(id, window, cx));
            }
        });
    h_flex()
        .id(SharedString::from(format!("connection-{id}")))
        .when(!menu_open, |el| el.tooltip(context.live_tooltip(entry)))
        .w_full()
        .gap(px(context.scale * ROW_GAP))
        .rounded(cx.theme().radius)
        .relative()
        .text_color(foreground)
        .map(|el| {
            if row.active {
                el.bg(cx.theme().primary.opacity(CURRENT_CONNECTION_FILL))
            } else {
                el.hover(|el| el.bg(cx.theme().tokens.list_hover))
            }
        })
        .child(disclosure)
        .child(
            h_flex()
                .h_full()
                .flex_1()
                .min_w_0()
                .child(button)
                .when_some(row.status, |el, status| {
                    let label = format!(
                        "{}{}{}",
                        accessibility_label,
                        if row.connected {
                            if row.running || row.connecting {
                                ", connected"
                            } else {
                                ", connected, idle"
                            }
                        } else {
                            ""
                        },
                        row.assistant_states
                            .iter()
                            .copied()
                            .collect::<std::collections::BTreeSet<_>>()
                            .into_iter()
                            .map(assistant_view::ThreadStatus::accessible_suffix)
                            .collect::<String>()
                    );
                    el.child(
                        status_slot(
                            format!("connection-status-{id}"),
                            slot_width,
                            label,
                            show_activity(id, weak),
                            cx,
                        )
                        .child(status.dot(cx)),
                    )
                })
                // The button selects the connection and focuses the editor.
                // The tree must not also expand the row.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
        )
        // The outline paints after the status slot, so the hover fill of the
        // slot does not cover it.
        .when(keyboard_position, |el| el.child(focus_outline(cx)))
        .child(connection_drop_target(id, false, weak.clone()))
        .child(connection_drop_target(id, true, weak.clone()))
        .child(context.bottom_probe(SharedString::from(format!("{entry}:bottom"))))
        .on_mouse_down(MouseButton::Right, {
            let weak = weak.clone();
            let menu_position =
                context.menu_position(SharedString::from(format!("{entry}:bottom")));
            move |event, window, cx| {
                let position = menu_position(event.position);
                let _ = weak.update(cx, |_, cx| {
                    cx.defer_in(window, move |this, window, cx| {
                        this.open_profile_menu(id, position, window, cx)
                    })
                });
            }
        })
}

/// A row that explains the state of its parent node.
#[allow(clippy::too_many_arguments)]
fn notice_row(
    id: &SharedString,
    profile: Uuid,
    text: &str,
    tone: Tone,
    refresh: Option<Scope>,
    weak: &WeakEntity<Qrow>,
    scale: f32,
    cx: &App,
) -> Stateful<Div> {
    h_flex()
        .id(id.clone())
        .w_full()
        .h(px(scale * ROW_HEIGHT))
        // Text actions end at the same spine as the centers of status icons.
        .pr(px(scale * STATUS_SLOT_WIDTH / 2.))
        .gap(px(scale * ROW_GAP))
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        // A notice explains its parent rather than adding a tree level.
        // Its spinner and label use the parent's icon and label lanes.
        .child(
            div()
                .w(px(scale * 16.))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .when(tone == Tone::Loading, |el| {
                    el.child(Spinner::new().xsmall().color(cx.theme().muted_foreground))
                }),
        )
        .child(
            div()
                .id(child_id(id, "label"))
                .test_support()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(text.lines().next().unwrap_or_default().to_owned()),
        )
        .when_some(refresh, |el, scope| {
            let weak = weak.clone();
            el.child(
                Button::new(SharedString::from(format!("{id}{SEPARATOR}refresh")))
                    .ghost()
                    .xsmall()
                    .h(px(scale * 22.))
                    .pr_0()
                    .label("Refresh")
                    .accessibility_label("Refresh")
                    .on_click(move |_, _, cx| {
                        let scope = scope.clone();
                        let _ =
                            weak.update(cx, |this, cx| this.refresh_catalog(profile, scope, cx));
                    }),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn preview_sql_follows_the_keyword_case() {
        use crate::model::DatabaseType;
        use crate::sql::KeywordCase;
        assert_eq!(
            preview_sql(
                DatabaseType::Kyuubi,
                "avia",
                "select",
                KeywordCase::Uppercase
            ),
            "SELECT *\nFROM avia.`select`\nLIMIT 100"
        );
        // The Trino name has no catalog, and quotes only the parts that need them.
        assert_eq!(
            preview_sql(DatabaseType::Trino, "avia", "T", KeywordCase::Lowercase),
            "select *\nfrom avia.\"T\"\nlimit 100"
        );
    }

    #[::core::prelude::v1::test]
    fn sql_names_quote_only_the_parts_that_need_it() {
        use crate::model::DatabaseType;
        let relation = |schema: &str, name: &str| Node::Relation {
            profile: Uuid::nil(),
            schema: schema.into(),
            name: name.into(),
            kind: RelationKind::Table,
            comment: None,
            loading: false,
            error: None,
            error_id: None,
            dbt: None,
        };
        let name = |node: &Node, kind| node.names(kind, "delta").unwrap().1;
        assert_eq!(
            name(&relation("avia", "bookings"), DatabaseType::Kyuubi),
            "avia.bookings"
        );
        assert_eq!(
            name(&relation("avia", "order"), DatabaseType::Kyuubi),
            "avia.`order`"
        );
        assert_eq!(
            name(&relation("avia", "Daily Stats"), DatabaseType::Kyuubi),
            "avia.`Daily Stats`"
        );
        assert_eq!(
            name(&relation("avia", "bookings"), DatabaseType::Trino),
            "delta.avia.bookings"
        );
        assert_eq!(
            name(&relation("auto", "within"), DatabaseType::Trino),
            "delta.\"auto\".within"
        );
        assert_eq!(
            name(&relation("select", "within"), DatabaseType::Kyuubi),
            "`select`.`within`"
        );
        assert_eq!(
            name(&relation("Avia", "bookings"), DatabaseType::Postgres),
            "\"Avia\".bookings"
        );
        // Copy name gives a schema or a column name as it is.
        let column = Node::Column {
            profile: Uuid::nil(),
            schema: "avia".into(),
            relation: "bookings".into(),
            name: "Order".into(),
            data_type: "bigint".into(),
            comment: None,
            description: None,
            description_cut: false,
        };
        assert_eq!(
            column.names(DatabaseType::Kyuubi, "delta").unwrap(),
            ("Order".to_owned(), "`Order`".to_owned())
        );
    }

    #[::core::prelude::v1::test]
    fn an_error_summary_keeps_only_the_first_line() {
        let trace =
            "\n  Could not open the session: host unreachable\n\tat org.apache.Foo(Foo.java:1)";
        assert_eq!(
            error_summary(trace),
            "Could not open the session: host unreachable"
        );
        let long = "x".repeat(ERROR_SUMMARY_CHARS + 1);
        let summary = error_summary(&long);
        assert_eq!(summary, format!("{}…", "x".repeat(ERROR_SUMMARY_CHARS)));
    }

    #[::core::prelude::v1::test]
    fn search_text_matches_names_in_any_case_without_allocation_for_ascii() {
        assert!(contains_lowercase("Sales_Orders", "orders"));
        assert!(contains_lowercase("SALES_ORDERS", "s_o"));
        assert!(contains_lowercase("orders", ""));
        assert!(!contains_lowercase("ord", "orders"));
        assert!(!contains_lowercase("sales", "x"));
        // Other scripts use the full lowercase conversion.
        assert!(contains_lowercase("Заказы_2024", "заказы"));
        assert!(contains_lowercase("ÉVÉNEMENTS", "événements"));
        assert!(!contains_lowercase("Заказы", "orders"));
    }

    #[::core::prelude::v1::test]
    fn relations_match_by_name_and_by_qualified_name() {
        use crate::model::DatabaseType;
        let spark = Dialect {
            kind: DatabaseType::Kyuubi,
            catalog: "",
        };
        let trino = Dialect {
            kind: DatabaseType::Trino,
            catalog: "tpch",
        };
        let postgres = Dialect {
            kind: DatabaseType::Postgres,
            catalog: "",
        };
        // The tree lowercases the search before it reads it.
        let relation = |search: &str, dialect, schema, name| {
            let search = NameSearch::new(&search.to_lowercase());
            relation_matches(&search, dialect, schema, false, name)
        };
        let matches = |search, schema, name| relation(search, spark, schema, name);
        assert!(matches("orders", "sales", "Orders"));
        assert!(relation_matches(
            &NameSearch::new("anything"),
            spark,
            "sales",
            true,
            "orders"
        ));
        assert!(matches("sales.ord", "Sales", "Orders"));
        assert!(matches("les.ord", "sales", "orders"));
        assert!(matches("sales.", "sales", "orders"));
        assert!(matches("`sales`.`o", "sales", "orders"));
        assert!(!matches("`sale`.`o", "sales", "orders"));
        assert!(!matches("events", "sales", "orders"));
        assert!(!matches("sales.x", "sales", "orders"));
        // A final sigma and a sigma are the same letter.
        assert!(matches("σ", "ΟΣ", "orders"));
        assert!(matches("ος.orders", "ΟΣ", "orders"));
        assert!(matches("ΟΣ.ORDERS", "οσ", "orders"));
        // A dot can be part of one name.
        assert!(matches("events.v2", "sales", "events.v2"));
        assert!(matches("nts.v", "sales", "events.v2"));
        assert!(matches("events.v2", "events.v2", "orders"));
        assert!(matches("sales.`events.v2`", "sales", "events.v2"));
        assert!(!matches("sales.events.v2", "sales", "events.v2"));
        // A quote inside a part is a character of the name.
        assert!(matches("events\"old.v2", "sales", "events\"old.v2"));
        assert!(matches("events`old.v2", "sales", "events`old.v2"));
        // A name in quotes is a full name, also when another name contains
        // the quotes.
        assert!(!matches("\"orders\"", "sales", "archive_\"orders\"_old"));
        assert!(!matches("`orders`", "sales", "archive_`orders`_old"));
        assert!(!matches("sales.`orders`", "sales", "x_sales.`orders`_y"));
        assert!(!matches(
            "\"sales\".\"orders\"",
            "sales",
            "\"sales\".\"orders\"_old"
        ));
        // Copy qualified name puts quotes only around the parts that need
        // them, so the search finds the relation by this name too.
        assert!(matches("sales.`select`", "sales", "select"));
        assert!(matches("`select`.orders", "select", "orders"));
        assert!(matches("`a``b`.c", "a`b", "c"));
        assert!(matches("`a.b`.c", "a.b", "c"));
        assert!(!matches("`a.b`.c", "a", "b.c"));
        // Trino names start with the catalog, also in part.
        assert!(relation("tpch", trino, "tiny", "nation"));
        assert!(relation("pch", trino, "tiny", "nation"));
        assert!(relation("tpch.tiny.nation", trino, "tiny", "nation"));
        assert!(relation("tpch.\"auto\".nation", trino, "auto", "nation"));
        assert!(relation(
            "\"tpch\".\"tiny\".\"nation\"",
            trino,
            "tiny",
            "nation"
        ));
        assert!(!relation("tpch", spark, "tiny", "nation"));
        assert!(relation("\"Sales\".orders", postgres, "Sales", "orders"));
    }

    #[::core::prelude::v1::test]
    fn schemas_match_by_name_and_by_qualified_name() {
        use crate::model::DatabaseType;
        let spark = Dialect {
            kind: DatabaseType::Kyuubi,
            catalog: "",
        };
        let trino = Dialect {
            kind: DatabaseType::Trino,
            catalog: "tpch",
        };
        let matches = |search: &str, dialect, schema| {
            schema_matches(&NameSearch::new(&search.to_lowercase()), dialect, schema)
        };
        assert!(matches("sel", spark, "select"));
        assert!(matches("`select`", spark, "select"));
        assert!(matches("\"select\"", spark, "select"));
        assert!(!matches("`selec`", spark, "select"));
        assert!(matches("tpch.tiny", trino, "tiny"));
        assert!(matches("tpch", trino, "tiny"));
        assert!(!matches("tpch.tiny.nation", trino, "tiny"));
        assert!(matches("raw.v2", spark, "raw.v2"));
        assert!(matches("`RAW.V2`", spark, "raw.v2"));
    }

    #[::core::prelude::v1::test]
    fn a_column_type_shows_in_lowercase_outside_quotes() {
        assert_eq!(display_type("DECIMAL(38,2)"), "decimal(38,2)");
        assert_eq!(display_type("STRUCT<A:INT>"), "struct<a:int>");
        assert_eq!(display_type("text"), "text");
        assert_eq!(display_type("\"MyEnum\"[]"), "\"MyEnum\"[]");
        assert_eq!(display_type("STRUCT<`Key`:INT>"), "struct<`Key`:int>");
    }
}
