//! Go to Definition and Show dbt details in the SQL editor.
//!
//! [`crate::completion::definition`] finds what the name at the cursor
//! refers to. This module follows it: a CTE, a subquery, or one of their
//! columns moves the cursor to its declaration in the SQL; a schema, table,
//! view, or column selects its row in the schema tree; Show dbt details
//! opens the dbt resource of a table or column. A column that more than one
//! table of the statement has opens a short list to choose from.
//!
//! The editor underlines the name under the pointer while ⌘ (Ctrl) is held,
//! through its definition provider. A ⌘-click sends the location to the
//! show-document hook, which hands it to Qrow.

use super::catalog_tree::CatalogTarget;
use super::commands::command_notice;
use super::*;
use crate::completion::{Choice, Definition, LocalKind, Target};
use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::input::{DefinitionProvider, HoverProvider, Position, Rope, RopeExt as _};
use gpui_kit::component::{Icon, h_flex};
use std::ops::Range;
use std::rc::Rc;

/// The target URI of every location that the provider gives. Qrow follows
/// the location itself; the URI only marks it.
const DEFINITION_URI: &str = "qrow:definition";

/// What the user asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Follow {
    /// Go to Definition: the declaration in the SQL, or the row in the
    /// schema tree.
    Definition,
    /// Show dbt details of the table or column.
    Dbt,
}

/// A Go to Definition or Show dbt details that waits for the metadata
/// cache of the connection, which loads in the background on first use.
pub(super) struct PendingDefinition {
    tab: Uuid,
    profile: Uuid,
    text_revision: u64,
    offset: usize,
    follow: Follow,
}

/// The definition provider of the editor of one query tab.
struct SqlDefinitions {
    qrow: WeakEntity<Qrow>,
    tab: Uuid,
}

impl DefinitionProvider for SqlDefinitions {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<lsp_types::LocationLink>>> {
        let Some(qrow) = self.qrow.upgrade() else {
            return Task::ready(Ok(Vec::new()));
        };
        let qrow = qrow.read(cx);
        let links = qrow
            .definition_in_tab(self.tab, &text.to_string(), offset)
            .filter(|(profile, definition)| {
                definition.choices.iter().any(|choice| {
                    qrow.reachable(*profile, &choice.target)
                        || qrow.dbt_resource(*profile, &choice.target).is_some()
                })
            })
            .and_then(|(_, definition)| {
                let range = lsp_types::Range {
                    start: text.offset_to_position(definition.origin.start),
                    end: text.offset_to_position(definition.origin.end),
                };
                Some(lsp_types::LocationLink {
                    origin_selection_range: Some(range),
                    target_uri: DEFINITION_URI.parse().ok()?,
                    target_range: range,
                    target_selection_range: range,
                })
            });
        Task::ready(Ok(links.into_iter().collect()))
    }
}

impl HoverProvider for SqlDefinitions {
    /// Shows the dbt details box of the table or column under the pointer
    /// after the pointer rests on it. Qrow draws the box, so the editor gets
    /// no hover of its own.
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<lsp_types::Hover>>> {
        let Some(entity) = self.qrow.upgrade() else {
            return Task::ready(Ok(None));
        };
        let qrow = entity.read(cx);
        let tab = self.tab;
        let weak = self.qrow.clone();
        // Without dbt descriptions there is nothing to show: skip the SQL.
        let profile = qrow
            .tabs
            .iter()
            .find(|candidate| candidate.saved.id == tab)
            .and_then(|tab| tab.saved.profile);
        let sql = text.to_string();
        let hover = profile
            .and_then(|profile| qrow.dbt_lookup(profile))
            .and_then(|_| qrow.definition_in_tab(tab, &sql, offset))
            .and_then(|(profile, definition)| qrow.dbt_hover(tab, profile, &definition));
        let Some(hover) = hover else {
            // The pointer left the name: the box closes at once.
            cx.defer(move |cx| {
                let _ = weak.update(cx, |this, cx| this.close_sql_hover(cx));
            });
            return Task::ready(Ok(None));
        };
        if qrow
            .sql_hover
            .as_ref()
            .is_some_and(|shown| shown.tab == tab && shown.origin == hover.origin)
        {
            return Task::ready(Ok(None));
        }
        // A key, a click, or a scroll during the delay cancels the box.
        let generation = qrow.sql_hover_generation;
        // The box shows when the pointer rests on the name. A move drops
        // this task with the hover task of the editor.
        cx.spawn(async move |cx| {
            cx.background_executor().timer(HOVER_DELAY).await;
            let _ = weak.update(cx, |this, cx| {
                if this.sql_hover_generation != generation {
                    return;
                }
                let Some(input) = this
                    .tabs
                    .iter()
                    .find(|candidate| candidate.saved.id == hover.tab)
                    .map(|tab| tab.input.clone())
                else {
                    return;
                };
                // The SQL must still be the SQL that the box describes.
                let (text_revision, scroll) = {
                    let input = input.read(cx);
                    if input.value().as_ref() != sql.as_str() {
                        return;
                    }
                    (input.text_revision(), input.scroll_offset())
                };
                this.sql_hover = Some(SqlHover {
                    text_revision,
                    scroll,
                    ..hover
                });
                cx.notify();
            });
            Ok(None)
        })
    }
}

/// How long the pointer rests on a name before its dbt details box shows.
const HOVER_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

/// The dbt details box of a table or column under the pointer.
pub(super) struct SqlHover {
    tab: Uuid,
    text_revision: u64,
    /// The scroll offset of the editor when the box showed. A scroll closes
    /// the box.
    scroll: Point<Pixels>,
    origin: Range<usize>,
    /// The start of the dbt description, as Markdown.
    description: String,
    markdown: std::cell::RefCell<Option<super::sql_completion::Description>>,
}

impl Qrow {
    /// The window bounds of `range` of the text of the active SQL editor,
    /// when it shows. For tests.
    pub fn sql_text_bounds(&self, range: Range<usize>, cx: &App) -> Option<Bounds<Pixels>> {
        self.tabs
            .get(self.active)?
            .input
            .read(cx)
            .range_to_bounds(&range)
    }

    /// Whether the window holds the loaded metadata cache of `profile`.
    /// For tests.
    pub fn catalog_loaded(&self, profile: Uuid) -> bool {
        self.catalog.catalog(profile).is_some()
    }

    /// The text of the dbt details box under the pointer. For tests.
    pub fn sql_hover_text(&self) -> Option<String> {
        self.sql_hover
            .as_ref()
            .map(|hover| hover.description.clone())
    }

    pub(super) fn close_sql_hover(&mut self, cx: &mut Context<Self>) {
        self.sql_hover_generation = self.sql_hover_generation.wrapping_add(1);
        if self.sql_hover.take().is_some() {
            cx.notify();
        }
    }

    /// The dbt details box below the hovered name of the active editor,
    /// styled as the details box of the suggestions.
    pub(super) fn sql_hover_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let hover = self.sql_hover.as_ref()?;
        let tab = self.tabs.get(self.active)?;
        if tab.saved.id != hover.tab || self.active_completion_open() {
            return None;
        }
        let input = tab.input.read(cx);
        if input.text_revision() != hover.text_revision {
            return None;
        }
        // The editor takes the scroll wheel, so a scroll closes the box here.
        if input.scroll_offset() != hover.scroll {
            cx.defer_in(window, |this, _, cx| this.close_sql_hover(cx));
            return None;
        }
        let name = input.range_to_bounds(&hover.origin)?;
        if !input.input_bounds().intersects(&name) {
            return None;
        }
        let description =
            super::sql_completion::markdown_state(&hover.markdown, &hover.description, cx);
        let details = self.details_box(
            "sql-hover",
            "sql-hover-description",
            hover.description.clone(),
            None,
            None,
            Some(description),
            window,
            cx,
        );
        Some(
            deferred(
                anchored()
                    .position(point(name.left(), name.bottom() + self.ui_px(4.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(details),
            )
            .with_priority(gpui_kit::base::POPUP_PRIORITY)
            .into_any_element(),
        )
    }

    /// Give the editor of `tab` its definition provider and the hook that
    /// follows a ⌘-click.
    pub(super) fn install_definitions(
        &self,
        input: &Entity<EditorState>,
        tab: Uuid,
        cx: &mut Context<Self>,
    ) {
        let qrow = cx.weak_entity();
        let follow = qrow.clone();
        input.update(cx, |state, _| {
            let lsp = state.lsp_mut();
            lsp.definition_provider = Some(Rc::new(SqlDefinitions {
                qrow: qrow.clone(),
                tab,
            }));
            lsp.hover_provider = Some(Rc::new(SqlDefinitions { qrow, tab }));
            lsp.show_document = Some(Rc::new(move |params, window, cx| {
                if params.uri.as_str() != DEFINITION_URI {
                    return false;
                }
                // The editor is busy with the click, so follow it after.
                let position = params.selection.map(|range| range.start);
                let qrow = follow.clone();
                window.defer(cx, move |window, cx| {
                    let _ = qrow.update(cx, |this, cx| {
                        this.follow_clicked_definition(tab, position, window, cx);
                    });
                });
                true
            }));
        });
    }

    /// The connection of `tab` and the definition at `offset` of `sql`.
    fn definition_in_tab(
        &self,
        tab: Uuid,
        sql: &str,
        offset: usize,
    ) -> Option<(Option<Uuid>, Definition)> {
        let tab = self
            .tabs
            .iter()
            .find(|candidate| candidate.saved.id == tab)?;
        let profile = tab
            .saved
            .profile
            .and_then(|id| self.profiles.iter().find(|profile| profile.id == id));
        let database_type = self.tab_database_type(tab.saved.profile);
        let catalog = profile
            .filter(|profile| profile.catalog.browses())
            .and_then(|profile| self.catalog.catalog(profile.id));
        let default_schema = profile.map_or("", |profile| profile.default_schema());
        // The statement index stays between pointer moves, so a move reads
        // only the SQL that changed.
        let mut cached = self.definition_statements.borrow_mut();
        let statements = match &mut *cached {
            Some((id, statements))
                if *id == tab.saved.id && statements.database_type() == database_type =>
            {
                statements
            }
            slot => {
                &mut slot
                    .insert((
                        tab.saved.id,
                        crate::completion::Statements::new(database_type),
                    ))
                    .1
            }
        };
        let definition = statements.definition(sql, offset, catalog, default_schema)?;
        Some((profile.map(|profile| profile.id), definition))
    }

    /// The catalog of `profile` when Qrow reads metadata for it.
    fn browsed_catalog(&self, profile: Option<Uuid>) -> Option<&crate::catalog::Catalog> {
        let profile = profile.and_then(|id| self.profiles.iter().find(|p| p.id == id))?;
        if !profile.catalog.browses() {
            return None;
        }
        self.catalog.catalog(profile.id)
    }

    /// Whether Go to Definition can show `target`: a declaration in the
    /// SQL, or a row of the schema tree that the cache has or that a read
    /// of its parent can show.
    fn reachable(&self, profile: Option<Uuid>, target: &Target) -> bool {
        if matches!(target, Target::Local { .. }) {
            return true;
        }
        let Some(catalog) = self.browsed_catalog(profile) else {
            return false;
        };
        match target {
            Target::Local { .. } => true,
            Target::Schema { cached, .. } => *cached,
            Target::Relation { schema, cached, .. } => {
                *cached
                    || catalog
                        .schema(schema)
                        .is_some_and(|schema| schema.relations.is_none())
            }
            Target::Column {
                schema,
                relation,
                cached,
                ..
            } => {
                *cached
                    || catalog.relation(schema, relation).is_some()
                    // The schema shows and reads its tables.
                    || catalog
                        .schema(schema)
                        .is_some_and(|schema| schema.relations.is_none())
            }
        }
    }

    /// Go to Definition of the name at the cursor of the active editor.
    pub(super) fn go_to_definition(
        &mut self,
        _: &GoToDefinition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.follow_cursor(Follow::Definition, window, cx);
    }

    /// Show dbt details of the table or column at the cursor of the active
    /// editor.
    pub(super) fn show_dbt_details_at_cursor(
        &mut self,
        _: &ShowDbtDetails,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.follow_cursor(Follow::Dbt, window, cx);
    }

    fn follow_cursor(&mut self, follow: Follow, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let tab_id = tab.saved.id;
        let (sql, cursor) = {
            let input = tab.input.read(cx);
            (input.value().to_string(), input.cursor())
        };
        self.follow_at(tab_id, &sql, cursor, follow, window, cx);
    }

    /// Follow a ⌘-click on the name that starts at `position`.
    fn follow_clicked_definition(
        &mut self,
        tab: Uuid,
        position: Option<Position>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self
            .tabs
            .iter()
            .find(|candidate| candidate.saved.id == tab)
            .map(|tab| tab.input.clone())
        else {
            return;
        };
        let (sql, offset) = {
            let input = input.read(cx);
            let offset = position.map_or(input.cursor(), |position| {
                input.text().position_to_offset(&position)
            });
            (input.value().to_string(), offset)
        };
        self.follow_at(tab, &sql, offset, Follow::Definition, window, cx);
    }

    fn follow_at(
        &mut self,
        tab: Uuid,
        sql: &str,
        offset: usize,
        follow: Follow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_completion(cx);
        let profile = self
            .tabs
            .iter()
            .find(|candidate| candidate.saved.id == tab)
            .and_then(|tab| tab.saved.profile);
        self.pending_definition = None;
        // The first use in a session reads the cache file on this computer.
        if let Some(profile) = profile
            && self
                .profiles
                .iter()
                .any(|candidate| candidate.id == profile && candidate.catalog.browses())
        {
            self.ensure_catalog(profile);
        }
        let found = self.definition_in_tab(tab, sql, offset);
        // A name in the SQL does not need the cache. Others wait until it
        // loads, and then follow.
        let local = found.as_ref().is_some_and(|(_, definition)| {
            definition
                .choices
                .iter()
                .any(|choice| matches!(choice.target, Target::Local { .. }))
        });
        if let Some(profile) = profile
            && !local
            && self.browsed_catalog(Some(profile)).is_none()
            && self
                .profiles
                .iter()
                .any(|candidate| candidate.id == profile && candidate.catalog.browses())
            && let Some(input) = self
                .tabs
                .iter()
                .find(|candidate| candidate.saved.id == tab)
                .map(|tab| tab.input.clone())
        {
            self.pending_definition = Some(PendingDefinition {
                tab,
                profile,
                text_revision: input.read(cx).text_revision(),
                offset,
                follow,
            });
            return;
        }
        match follow {
            Follow::Definition => self.follow_definition(tab, found, window, cx),
            Follow::Dbt => self.follow_dbt(tab, found, window, cx),
        }
    }

    /// Follow a waiting Go to Definition when the cache of its connection
    /// has loaded and its SQL did not change.
    pub(super) fn follow_pending_definition(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.pending_definition.as_ref() else {
            return;
        };
        if self.browsed_catalog(Some(pending.profile)).is_none() {
            return;
        }
        let Some(pending) = self.pending_definition.take() else {
            return;
        };
        // A command for a tab that is no longer shown does nothing.
        if self.tabs.get(self.active).map(|tab| tab.saved.id) != Some(pending.tab) {
            return;
        }
        let Some(input) = self
            .tabs
            .iter()
            .find(|candidate| candidate.saved.id == pending.tab)
            .map(|tab| tab.input.clone())
        else {
            return;
        };
        let sql = {
            let input = input.read(cx);
            if input.text_revision() != pending.text_revision {
                return;
            }
            input.value().to_string()
        };
        self.follow_at(
            pending.tab,
            &sql,
            pending.offset,
            pending.follow,
            window,
            cx,
        );
    }

    fn follow_definition(
        &mut self,
        tab: Uuid,
        found: Option<(Option<Uuid>, Definition)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((profile, definition)) = found else {
            command_notice(
                "No definition found",
                "Place the cursor on the name of a schema, table, column, or common table \
                 expression.",
                window,
                cx,
            );
            return;
        };
        // A table that a dbt resource builds, and its columns, open the dbt
        // details, as in Quick Jump. Other names go to the tree or the SQL.
        let mut choices: Vec<(Choice, Option<String>)> = definition
            .choices
            .iter()
            .filter_map(|choice| {
                let unique_id = self.dbt_resource(profile, &choice.target);
                (unique_id.is_some() || self.reachable(profile, &choice.target))
                    .then(|| (choice.clone(), unique_id))
            })
            .collect();
        match choices.len() {
            0 => self.unreachable_notice(profile, &definition.name, window, cx),
            1 => {
                let (choice, unique_id) = choices.remove(0);
                match (unique_id, profile) {
                    (Some(unique_id), Some(profile)) => {
                        self.show_dbt_target(profile, &unique_id, &choice.target, window, cx);
                    }
                    _ => self.show_target(tab, profile, choice.target, window, cx),
                }
            }
            _ => self.open_definition_chooser(
                tab,
                profile,
                definition.origin.clone(),
                choices,
                window,
                cx,
            ),
        }
    }

    /// The unique ID of the dbt resource that builds the table of `target`.
    fn dbt_resource(&self, profile: Option<Uuid>, target: &Target) -> Option<String> {
        let (schema, relation) = match target {
            Target::Relation {
                schema, relation, ..
            }
            | Target::Column {
                schema, relation, ..
            } => (schema, relation),
            Target::Schema { .. } | Target::Local { .. } => return None,
        };
        let lookup = self.dbt_lookup(profile?)?;
        Some(lookup.badge(schema, relation, None)?.unique_id)
    }

    /// The box with the dbt description of the name of `definition`: a
    /// table that a dbt resource builds, or a column of it. A name without a
    /// description, or a column of more than one such table, has no box.
    fn dbt_hover(
        &self,
        tab: Uuid,
        profile: Option<Uuid>,
        definition: &Definition,
    ) -> Option<SqlHover> {
        let lookup = self.dbt_lookup(profile?)?;
        let mut resources = definition.choices.iter().filter_map(|choice| {
            let (schema, relation, column) = match &choice.target {
                Target::Relation {
                    schema, relation, ..
                } => (schema, relation, None),
                Target::Column {
                    schema,
                    relation,
                    column,
                    ..
                } => (schema, relation, Some(column.as_str())),
                Target::Schema { .. } | Target::Local { .. } => return None,
            };
            lookup.badge(schema, relation, None)?;
            Some(
                lookup
                    .description(schema, relation, column)
                    .map(str::to_owned),
            )
        });
        let description = resources.next()??;
        if resources.next().is_some() {
            return None;
        }
        // The editor asks for the box while it updates, so the revision of
        // its text is read when the box shows.
        Some(SqlHover {
            tab,
            text_revision: 0,
            scroll: Point::default(),
            origin: definition.origin.clone(),
            description: super::dbt::summary(
                &description,
                super::sql_completion::DESCRIPTION_CHARS,
            )
            .0,
            markdown: std::cell::RefCell::new(None),
        })
    }

    /// Tell why a catalog name has no definition to show.
    fn unreachable_notice(
        &self,
        profile: Option<Uuid>,
        name: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        let profile = profile.and_then(|id| self.profiles.iter().find(|p| p.id == id));
        match profile {
            None => command_notice(
                "No connection",
                "Choose a connection for the tab to find its tables and columns.",
                window,
                cx,
            ),
            Some(profile) if !profile.catalog.browses() => command_notice(
                "Metadata refresh is off",
                "Turn on metadata refresh for the connection to find its tables and columns.",
                window,
                cx,
            ),
            Some(_) => command_notice(
                "No definition found",
                format!("{name} is not in the cached metadata. Refresh metadata to read it."),
                window,
                cx,
            ),
        }
    }

    /// Show `target`: select its declaration in the SQL of `tab`, or its
    /// row in the schema tree.
    fn show_target(
        &mut self,
        tab: Uuid,
        profile: Option<Uuid>,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let catalog_target = match target {
            Target::Local { range, .. } => {
                if let Some(tab) = self.tabs.iter().find(|candidate| candidate.saved.id == tab) {
                    tab.input.update(cx, |state, cx| {
                        state.set_selected_range(range, cx);
                        state.focus(window, cx);
                    });
                }
                return;
            }
            target => target,
        };
        let Some(profile) = profile else {
            return;
        };
        let cached_relation = |schema: &str, relation: &str| {
            self.catalog
                .catalog(profile)
                .is_some_and(|catalog| catalog.relation(schema, relation).is_some())
        };
        let reveal = match catalog_target {
            Target::Schema { schema, .. } => CatalogTarget::Schema { profile, schema },
            Target::Relation {
                schema,
                relation,
                cached: true,
            } => CatalogTarget::Relation {
                profile,
                schema,
                relation,
            },
            // A schema without its table list shows the table after its read.
            Target::Relation { schema, .. } => CatalogTarget::Schema { profile, schema },
            Target::Column {
                schema,
                relation,
                column,
                cached: true,
            } => CatalogTarget::Column {
                profile,
                schema,
                relation,
                column,
                column_ix: None,
            },
            // A table without cached columns shows them after its read.
            Target::Column {
                schema, relation, ..
            } if cached_relation(&schema, &relation) => CatalogTarget::Relation {
                profile,
                schema,
                relation,
            },
            Target::Column { schema, .. } => CatalogTarget::Schema { profile, schema },
            Target::Local { .. } => return,
        };
        self.reveal_catalog_target(reveal, window, cx);
    }

    fn follow_dbt(
        &mut self,
        tab: Uuid,
        found: Option<(Option<Uuid>, Definition)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The connection of the tab that asked, also when the command waited
        // for the metadata cache.
        let profile_id = self
            .tabs
            .iter()
            .find(|candidate| candidate.saved.id == tab)
            .and_then(|tab| tab.saved.profile);
        let Some(profile) = profile_id.and_then(|id| self.profiles.iter().find(|p| p.id == id))
        else {
            command_notice(
                "No connection",
                "Choose a connection for the tab, then attach a dbt project to it.",
                window,
                cx,
            );
            return;
        };
        if profile.dbt.is_none() {
            command_notice(
                "No dbt project",
                "Attach a dbt project to the connection in its settings.",
                window,
                cx,
            );
            return;
        }
        let profile = profile.id;
        let Some(lookup) = self.dbt_lookup(profile) else {
            command_notice(
                "The dbt project is not ready",
                "Wait until the dbt manifest loads, then try again.",
                window,
                cx,
            );
            return;
        };
        let mut choices: Vec<(Choice, Option<String>)> = Vec::new();
        let origin = found
            .as_ref()
            .map(|(_, definition)| definition.origin.clone());
        for choice in found
            .map(|(_, definition)| definition.choices)
            .unwrap_or_default()
        {
            let (schema, relation) = match &choice.target {
                Target::Relation {
                    schema, relation, ..
                }
                | Target::Column {
                    schema, relation, ..
                } => (schema, relation),
                Target::Schema { .. } | Target::Local { .. } => continue,
            };
            let Some(badge) = lookup.badge(schema, relation, None) else {
                continue;
            };
            if !choices.iter().any(|(known, id)| {
                id.as_deref() == Some(badge.unique_id.as_str()) && known.target == choice.target
            }) {
                choices.push((choice, Some(badge.unique_id)));
            }
        }
        match (choices.len(), origin) {
            (0, _) | (_, None) => command_notice(
                "No dbt resource found",
                "Place the cursor on a table or column that a dbt model, seed, snapshot, or \
                 source builds.",
                window,
                cx,
            ),
            (1, _) => {
                let (choice, unique_id) = choices.remove(0);
                if let Some(unique_id) = unique_id {
                    self.show_dbt_target(profile, &unique_id, &choice.target, window, cx);
                }
            }
            (_, Some(origin)) => {
                self.open_definition_chooser(tab, Some(profile), origin, choices, window, cx);
            }
        }
    }

    /// Open the dbt details of `unique_id`, at the column of `target` when
    /// it is a column.
    fn show_dbt_target(
        &mut self,
        profile: Uuid,
        unique_id: &str,
        target: &Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.activity.read(cx).is_open() {
            self.activity
                .update(cx, |activity, cx| activity.close(window, cx));
        }
        self.uncover_workspace(window, cx);
        self.dbt_details_origin = None;
        match target {
            Target::Column { column, .. } if !column.is_empty() => {
                self.open_dbt_details_at_column(profile, unique_id, column, window, cx);
            }
            _ => self.open_dbt_details(profile, unique_id, window, cx),
        }
    }

    /// A short list below the name at `origin` to choose the source of a
    /// column. A choice with a dbt resource ID opens its dbt details;
    /// others go to their definition.
    fn open_definition_chooser(
        &mut self,
        tab: Uuid,
        profile: Option<Uuid>,
        origin: Range<usize>,
        choices: Vec<(Choice, Option<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self
            .tabs
            .iter()
            .find(|candidate| candidate.saved.id == tab)
            .map(|tab| tab.input.clone())
        else {
            return;
        };
        let position = input
            .read(cx)
            .range_to_bounds(&origin)
            .map(|bounds| point(bounds.left(), bounds.bottom() + self.ui_px(4.)))
            .unwrap_or_else(|| window.mouse_position());
        let code_font: SharedString = self.settings.editor_font_family.clone().into();
        let qrow = cx.weak_entity();
        let rows: Vec<(SharedString, SharedString, Icons, Choice, Option<String>)> = choices
            .into_iter()
            .map(|(choice, unique_id)| {
                let (label, detail, icon) = choice_text(&choice);
                (label.into(), detail.into(), icon, choice, unique_id)
            })
            .collect();
        self.open_context_menu(
            position,
            move |menu, _, _| {
                rows.into_iter().enumerate().fold(
                    menu,
                    |menu, (index, (label, detail, icon, choice, id))| {
                        let code_font = code_font.clone();
                        let qrow = qrow.clone();
                        menu.item(
                            PopupMenuItem::element(move |_, cx| {
                                h_flex()
                                    .id(SharedString::from(format!("definition-choice-{index}")))
                                    .test_support()
                                    .aria_label(label.clone())
                                    .w_full()
                                    .gap_4()
                                    .justify_between()
                                    .child(
                                        div()
                                            .font_family(code_font.clone())
                                            .whitespace_nowrap()
                                            .child(label.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_color(cx.theme().muted_foreground)
                                            .whitespace_nowrap()
                                            .child(detail.clone()),
                                    )
                            })
                            .icon(Icon::new(icon))
                            .on_click(move |_, window, cx| {
                                let choice = choice.clone();
                                let id = id.clone();
                                let _ = qrow.update(cx, |this, cx| match (id, profile) {
                                    (Some(id), Some(profile)) => {
                                        this.show_dbt_target(
                                            profile,
                                            &id,
                                            &choice.target,
                                            window,
                                            cx,
                                        );
                                    }
                                    _ => this.show_target(tab, profile, choice.target, window, cx),
                                });
                            }),
                        )
                    },
                )
            },
            window,
            cx,
        );
    }
}

/// The name, the place, and the icon of a choice in the list.
fn choice_text(choice: &Choice) -> (String, String, Icons) {
    let qualified = |name: &str| match &choice.via {
        Some(via) => format!("{via}.{name}"),
        None => name.to_owned(),
    };
    match &choice.target {
        Target::Column {
            schema,
            relation,
            column,
            ..
        } => (
            qualified(column),
            format!("{schema}.{relation}"),
            Icons::Table,
        ),
        Target::Relation {
            schema, relation, ..
        } => (relation.clone(), schema.clone(), Icons::Table),
        Target::Schema { schema, .. } => (schema.clone(), "schema".into(), Icons::Database),
        Target::Local {
            kind, name, owner, ..
        } => {
            let detail = match kind {
                LocalKind::Cte => "cte".into(),
                LocalKind::Subquery => "subquery".into(),
                LocalKind::Column => owner.clone().unwrap_or_default(),
            };
            (qualified(name), detail, Icons::Layers)
        }
    }
}

/// The longest editor text, in bytes, whose dbt names show the dashed cue.
/// The cue resolves every name of the text after each edit.
const MAX_MARKED_TEXT: usize = 64 * 1024;

/// The names of the text of a query tab that a click opens in dbt details.
pub(super) struct DefinitionMarks {
    tab: Uuid,
    text_revision: u64,
    ranges: Rc<Vec<Range<usize>>>,
}

impl Qrow {
    /// The names of the active editor that a dbt resource builds, or that
    /// are columns of such a table. Kept until the text, the metadata cache,
    /// or the dbt index changes.
    fn dbt_marks(&self, cx: &App) -> Rc<Vec<Range<usize>>> {
        let Some(tab) = self.tabs.get(self.active) else {
            return Rc::default();
        };
        let Some(profile) = tab.saved.profile else {
            return Rc::default();
        };
        if self.dbt_lookup(profile).is_none() {
            return Rc::default();
        }
        let input = tab.input.read(cx);
        let text_revision = input.text_revision();
        if let Some(marks) = self.definition_marks.borrow().as_ref()
            && marks.tab == tab.saved.id
            && marks.text_revision == text_revision
        {
            return marks.ranges.clone();
        }
        let sql = input.value();
        let ranges: Vec<Range<usize>> = if sql.len() > MAX_MARKED_TEXT {
            Vec::new()
        } else {
            let profile_data = self.profiles.iter().find(|p| p.id == profile);
            let default_schema = profile_data.map_or("", |p| p.default_schema());
            crate::completion::definitions(
                &sql,
                self.tab_database_type(Some(profile)),
                self.browsed_catalog(Some(profile)),
                default_schema,
            )
            .into_iter()
            .filter(|definition| {
                definition
                    .choices
                    .iter()
                    .any(|choice| self.dbt_resource(Some(profile), &choice.target).is_some())
            })
            .map(|definition| definition.origin)
            .collect()
        };
        let ranges = Rc::new(ranges);
        *self.definition_marks.borrow_mut() = Some(DefinitionMarks {
            tab: tab.saved.id,
            text_revision,
            ranges: ranges.clone(),
        });
        ranges
    }

    /// The text of each name of the active editor with the dashed cue. For
    /// tests.
    pub fn dbt_marked_names(&self, cx: &App) -> Vec<String> {
        let Some(tab) = self.tabs.get(self.active) else {
            return Vec::new();
        };
        let sql = tab.input.read(cx).value().to_string();
        self.dbt_marks(cx)
            .iter()
            .map(|range| sql[range.clone()].to_owned())
            .collect()
    }

    /// Forget the names with dbt details after the metadata cache or a dbt
    /// index changed.
    pub(super) fn forget_dbt_marks(&self) {
        self.definition_marks.borrow_mut().take();
    }

    /// Names that open dbt details: a faint dashed line under each, in the
    /// text color, so that they show that a hover and a click do more.
    pub(super) fn dbt_marks_overlay(&self, cx: &App) -> AnyElement {
        let ranges = self.dbt_marks(cx);
        let input = self.tabs[self.active].input.clone();
        let color = cx.theme().foreground.opacity(0.2);
        let font_size = self.ui_px(self.settings.editor_font_size);
        let dash = self.ui_px(3.);
        let gap = self.ui_px(2.);
        let thickness = self.ui_px(1.).max(px(1.));
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                if ranges.is_empty() {
                    return;
                }
                let input = input.read(cx);
                let visible = input.input_bounds();
                window.with_content_mask(Some(ContentMask { bounds: visible }), |window| {
                    for range in ranges.iter() {
                        let Some(name) = input.range_to_bounds(range) else {
                            continue;
                        };
                        if !visible.intersects(&name) {
                            continue;
                        }
                        // Just below the baseline of the text in the line.
                        let y = name.top()
                            + (name.size.height - font_size) / 2.
                            + font_size * 0.92
                            + thickness;
                        let mut x = name.left();
                        while x < name.right() {
                            let width = dash.min(name.right() - x);
                            window.paint_quad(fill(
                                Bounds::new(point(x, y), size(width, thickness)),
                                color,
                            ));
                            x += dash + gap;
                        }
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }
}
