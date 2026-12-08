//! Go to Definition and Show in Schema Tree from the SQL editor.

use crate::dbt_manifest::{self, Shape};
use crate::support::{MemoryCredentials, TestApp, elements, offline_profile, selected_tree_rows};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Role, TestAppContext};
use qrow::ui::ShowInSchemaTree;
use qrow::{
    catalog::{Catalog, CatalogColumn, RelationEntry, RelationKind},
    model::{CatalogSettings, DbtProject, DbtRefresh, Profile, SavedTab, Workspace},
    storage,
};
use std::{collections::BTreeMap, time::Duration};
use tempfile::TempDir;

const TIMEOUT: Duration = Duration::from_secs(10);

fn column(name: &str) -> CatalogColumn {
    CatalogColumn {
        name: name.into(),
        data_type: "BIGINT".into(),
        comment: None,
    }
}

fn table(name: &str) -> RelationEntry {
    RelationEntry {
        name: name.into(),
        kind: RelationKind::Table,
        comment: None,
    }
}

/// `avia.bookings (booking_id, gate_number)`, `avia.tickets (booking_id,
/// seat)`, and `billing.invoices` without columns.
fn save_catalog(directory: &TempDir, profile: &Profile) {
    let mut catalog = Catalog::new(profile);
    catalog.apply_schemas(
        vec!["avia".into(), "billing".into(), "cold".into()],
        &CatalogSettings::default(),
        1,
    );
    catalog.apply_relations("avia", None, vec![table("bookings"), table("tickets")], 1);
    catalog.apply_relations("billing", None, vec![table("invoices")], 1);
    for (relation, columns) in [
        ("bookings", ["booking_id", "gate_number"]),
        ("tickets", ["booking_id", "seat"]),
    ] {
        catalog.apply_columns(
            "avia",
            Some(relation),
            BTreeMap::from([(relation.into(), columns.map(column).to_vec())]),
            1,
        );
    }
    storage::save_catalog(
        &storage::catalog_cache_path(directory.path(), profile.id),
        &catalog,
    )
    .unwrap();
}

fn launch(cx: &mut TestAppContext) -> TestApp {
    let directory = tempfile::tempdir().unwrap();
    let mut profile = offline_profile("Warehouse");
    profile.database = "avia".into();
    save_catalog(&directory, &profile);
    TestApp::launch_in(
        cx,
        directory,
        Workspace {
            tabs: vec![SavedTab::new(1, Some(profile.id))],
            profiles: vec![profile],
            ..Workspace::default()
        },
        MemoryCredentials::default(),
    )
}

fn tree_rows(window: &gpui_kit::Window) -> Vec<String> {
    elements(window)
        .into_iter()
        .filter(|element| element.role() == Some(Role::TreeItem))
        .filter_map(|element| element.label().map(str::to_owned))
        .collect()
}

/// The title of the shown command notice.
fn notice_title(window: &mut gpui_kit::Window) -> Option<String> {
    window.try_find("command-notice")?;
    window
        .within("command-notice")
        .find("title")
        .label()
        .map(str::to_owned)
}

fn wait_selected(app: &TestApp, cx: &mut TestAppContext, row: &str) {
    app.wait_until(
        cx,
        &format!("{row} selected in the tree"),
        TIMEOUT,
        |window, _| {
            selected_tree_rows(window)
                .iter()
                .any(|label| label.contains(row))
        },
    );
}

/// Types `sql`, then moves the cursor `left` characters back from its end.
fn type_at(app: &TestApp, cx: &mut TestAppContext, sql: &str, left: usize) {
    app.type_sql(cx, sql);
    for _ in 0..left {
        app.press(cx, "left");
    }
}

#[gpui_kit::test]
fn go_to_definition_selects_the_column_table_and_schema_in_the_tree(cx: &mut TestAppContext) {
    let app = launch(cx);
    // The tree opens from a hidden sidebar.
    app.press(cx, "secondary-b");
    app.wait_gone(cx, "sidebar-title");

    type_at(
        &app,
        cx,
        "SELECT * FROM avia.bookings b WHERE b.gate_number",
        0,
    );
    app.press(cx, "f12");
    app.wait_for(cx, "sidebar-title");
    wait_selected(&app, cx, "gate_number");

    // The qualifier of the column is its table.
    type_at(&app, cx, "SELECT b.booking_id FROM avia.bookings b", 32);
    app.press(cx, "f12");
    wait_selected(&app, cx, "bookings");

    // The schema part of a dotted name is the schema.
    type_at(&app, cx, "SELECT * FROM billing.invoices", 9);
    app.press(cx, "f12");
    wait_selected(&app, cx, "billing");

    // A column of a schema without its table list selects the schema.
    type_at(&app, cx, "SELECT c.amount FROM cold.charges c", 23);
    app.press(cx, "f12");
    wait_selected(&app, cx, "cold");

    // An alias declaration is not a reference.
    type_at(&app, cx, "SELECT * FROM avia.bookings b", 0);
    app.press(cx, "f12");
    app.wait_until(cx, "the notice", TIMEOUT, |window, _| {
        notice_title(window).as_deref() == Some("No definition found")
    });

    // Show in Schema Tree selects the row, as Go to Definition does here.
    type_at(&app, cx, "SELECT * FROM avia.tickets", 0);
    app.dispatch(cx, ShowInSchemaTree);
    wait_selected(&app, cx, "tickets");

    // A name that the SQL declares has no row in the tree.
    type_at(
        &app,
        cx,
        "WITH recent AS (SELECT 1 AS id) SELECT id FROM recent",
        0,
    );
    app.dispatch(cx, ShowInSchemaTree);
    app.wait_until(cx, "the notice", TIMEOUT, |window, _| {
        notice_title(window).as_deref() == Some("Not in the schema tree")
    });
}

#[gpui_kit::test]
fn go_to_definition_selects_the_declaration_of_a_cte_and_its_column(cx: &mut TestAppContext) {
    let app = launch(cx);
    let cte = "WITH recent AS (SELECT booking_id AS id FROM avia.bookings)";

    // The CTE name after FROM selects its declaration, so typing renames it.
    type_at(&app, cx, &format!("{cte} SELECT id FROM recent"), 0);
    app.press(cx, "f12");
    app.update(cx, |window, cx| window.input("latest", cx));
    let renamed =
        "WITH latest AS (SELECT booking_id AS id FROM avia.bookings) SELECT id FROM recent";
    app.wait_saved(cx, "the renamed declaration", |saved| {
        saved.tabs.iter().any(|tab| tab.sql == renamed)
    });

    // A column of the CTE selects its alias in the CTE.
    type_at(&app, cx, &format!("{cte} SELECT * FROM recent WHERE id"), 0);
    app.press(cx, "f12");
    app.update(cx, |window, cx| window.input("key", cx));
    let renamed = "WITH recent AS (SELECT booking_id AS key FROM avia.bookings) \
                   SELECT * FROM recent WHERE id";
    app.wait_saved(cx, "the renamed column", |saved| {
        saved.tabs.iter().any(|tab| tab.sql == renamed)
    });
}

#[gpui_kit::test]
fn go_to_definition_waits_for_the_metadata_cache_to_load(cx: &mut TestAppContext) {
    // Without autocomplete, nothing loads the cache before the command.
    let directory = tempfile::tempdir().unwrap();
    let mut profile = offline_profile("Warehouse");
    profile.database = "avia".into();
    save_catalog(&directory, &profile);
    let mut workspace = Workspace {
        tabs: vec![SavedTab::new(1, Some(profile.id))],
        profiles: vec![profile],
        ..Workspace::default()
    };
    workspace.settings.editor_autocomplete = false;
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    type_at(&app, cx, "SELECT * FROM avia.tickets t WHERE t.seat", 0);
    app.press(cx, "f12");
    wait_selected(&app, cx, "seat");
}

#[gpui_kit::test]
fn a_column_of_two_tables_asks_which_table(cx: &mut TestAppContext) {
    let app = launch(cx);
    type_at(
        &app,
        cx,
        "SELECT * FROM avia.bookings b JOIN avia.tickets t ON true WHERE booking_id",
        0,
    );
    app.press(cx, "f12");
    app.wait_for(cx, "definition-choice-1");
    app.update(cx, |window, _| {
        assert_eq!(
            window.find("definition-choice-0").label(),
            Some("b.booking_id")
        );
        assert_eq!(
            window.find("definition-choice-1").label(),
            Some("t.booking_id")
        );
    });
    app.click(cx, "definition-choice-1");
    app.wait_gone(cx, "definition-choice-1");
    wait_selected(&app, cx, "booking_id");
    // The column of `tickets` shows, with the other column of `tickets`.
    app.wait_until(cx, "the columns of tickets", TIMEOUT, |window, _| {
        tree_rows(window).iter().any(|row| row.contains("seat"))
    });

    // Escape closes the list and leaves the tree as it is.
    app.click(cx, "sql-editor");
    app.press(cx, "end");
    app.press(cx, "f12");
    app.wait_for(cx, "definition-choice-0");
    app.press(cx, "escape");
    app.wait_gone(cx, "definition-choice-0");
}

/// The table of the synthetic dbt model 1, with a long name that covers
/// most of the first line of the editor.
const DBT_TABLE: &str = "booking_facts_with_a_rather_long_name_that_covers_the_line";
const DBT_DESCRIPTION: &str = "One row for each booking, in its last state.";

/// A connection whose dbt model 1 builds [`DBT_TABLE`] with the columns
/// `id` and `col_001`, and a table `plain` that no dbt resource builds.
/// Returns the app and the schema.
fn launch_dbt(cx: &mut TestAppContext) -> (TestApp, String) {
    let directory = tempfile::tempdir().unwrap();
    let mut manifest: serde_json::Value = serde_json::from_slice(&dbt_manifest::generate(&Shape {
        models: 4,
        sources: 1,
        macros: 0,
        columns: 2,
        compiled: false,
        fusion: false,
    }))
    .unwrap();
    let node = &mut manifest["nodes"][dbt_manifest::model_id(1)];
    node["alias"] = DBT_TABLE.into();
    node["description"] = DBT_DESCRIPTION.into();
    node["columns"]["col_001"]["description"] = "The `cost` of a booking.".into();
    let target = directory.path().join("lake/target");
    std::fs::create_dir_all(&target).unwrap();
    let manifest_path = target.join("manifest.json");
    std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let schema = dbt_manifest::model_schema(1);
    let mut profile = offline_profile("Rivendell");
    let mut catalog = Catalog::new(&profile);
    catalog.apply_schemas(vec![schema.clone()], &CatalogSettings::default(), 1);
    catalog.apply_relations(&schema, None, vec![table(DBT_TABLE), table("plain")], 1);
    catalog.apply_columns(
        &schema,
        Some(DBT_TABLE),
        BTreeMap::from([(DBT_TABLE.into(), vec![column("id"), column("col_001")])]),
        1,
    );
    storage::save_catalog(
        &storage::catalog_cache_path(directory.path(), profile.id),
        &catalog,
    )
    .unwrap();
    profile.dbt = Some(DbtProject {
        manifest: manifest_path.to_string_lossy().into_owned(),
        refresh: DbtRefresh::Automatic,
        schema_mapping: Vec::new(),
    });
    let saved_index = directory.path().join("dbt");
    let app = TestApp::launch_in(
        cx,
        directory,
        Workspace {
            tabs: vec![SavedTab::new(1, Some(profile.id))],
            profiles: vec![profile],
            ..Workspace::default()
        },
        MemoryCredentials::default(),
    );
    app.wait_until(cx, "the dbt index", TIMEOUT, |_, _| {
        std::fs::read_dir(&saved_index).is_ok_and(|mut files| files.next().is_some())
    });
    (app, schema)
}

/// Moves the pointer over the first line of the editor, inside
/// [`DBT_TABLE`] after `SELECT * FROM schema.`, with `modifiers`.
fn point_at_table(
    app: &TestApp,
    cx: &mut TestAppContext,
    modifiers: gpui_kit::Modifiers,
) -> gpui_kit::Point<gpui_kit::Pixels> {
    use gpui_kit::InputEvent as _;
    let editor = app.update(cx, |window, _| window.find("sql-editor").bounds());
    let position = gpui_kit::point(
        editor.left() + gpui_kit::px(400.),
        editor.top() + gpui_kit::px(12.),
    );
    app.update(cx, |window, cx| {
        window.dispatch_event(
            gpui_kit::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    position
}

fn secondary_click(
    app: &TestApp,
    cx: &mut TestAppContext,
    position: gpui_kit::Point<gpui_kit::Pixels>,
) {
    use gpui_kit::InputEvent as _;
    let modifiers = gpui_kit::Modifiers::secondary_key();
    app.update(cx, |window, cx| {
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            gpui_kit::MouseUpEvent {
                button: gpui_kit::MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
}

/// Moves the pointer to the editor, left of the names of the first line.
fn point_off_names(app: &TestApp, cx: &mut TestAppContext) {
    use gpui_kit::InputEvent as _;
    app.update(cx, |window, cx| {
        let editor = window.find("sql-editor").bounds();
        window.dispatch_event(
            gpui_kit::MouseMoveEvent {
                position: gpui_kit::point(
                    editor.left() + gpui_kit::px(60.),
                    editor.top() + gpui_kit::px(12.),
                ),
                pressed_button: None,
                modifiers: gpui_kit::Modifiers::none(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
}

#[gpui_kit::test]
fn a_dbt_table_shows_its_description_and_opens_its_dbt_details(cx: &mut TestAppContext) {
    let (app, schema) = launch_dbt(cx);
    let model_id = dbt_manifest::model_id(1);
    type_at(&app, cx, &format!("SELECT * FROM {schema}.{DBT_TABLE}"), 0);

    // A key during the delay cancels the box.
    point_at_table(&app, cx, gpui_kit::Modifiers::none());
    app.press(cx, "right");
    app.pass_time(cx, Duration::from_millis(1000));
    assert_eq!(
        app.qrow
            .update(cx, |qrow, _| qrow.sql_hover_text())
            .unwrap(),
        None
    );
    point_off_names(&app, cx);
    app.settle(cx);

    // Names that open dbt details have a dashed line; others do not.
    type_at(
        &app,
        cx,
        &format!("SELECT m.col_001, p.x FROM {schema}.{DBT_TABLE} m, {schema}.plain p"),
        0,
    );
    let marked = app
        .qrow
        .update(cx, |qrow, cx| qrow.dbt_marked_names(cx))
        .unwrap();
    assert_eq!(marked, ["m", "col_001", DBT_TABLE]);
    type_at(&app, cx, &format!("SELECT * FROM {schema}.{DBT_TABLE}"), 0);

    // A hover shows the dbt description of the table.
    point_at_table(&app, cx, gpui_kit::Modifiers::none());
    app.pass_time(cx, Duration::from_millis(300));
    let hover = |app: &TestApp, cx: &mut TestAppContext| {
        app.qrow
            .update(cx, |qrow, _| qrow.sql_hover_text())
            .unwrap()
    };
    for _ in 0..50 {
        if hover(&app, cx).is_some() {
            break;
        }
        app.pass_time(cx, Duration::from_millis(100));
    }
    let text = hover(&app, cx).expect("a hover box");
    // Only the description, without the name or the kind.
    assert_eq!(text, DBT_DESCRIPTION);
    // The box is drawn, with the look of the details box of the suggestions.
    app.wait_for(cx, "sql-hover");
    app.wait_for(cx, "sql-hover-description");
    // A move off the name closes it.
    point_off_names(&app, cx);
    app.wait_gone(cx, "sql-hover");

    // A ⌘-click with the hover box open opens the dbt details, as Quick
    // Jump does.
    let position = point_at_table(&app, cx, gpui_kit::Modifiers::secondary_key());
    app.settle(cx);
    secondary_click(&app, cx, position);
    app.wait_until(cx, "the dbt details", TIMEOUT, |window, _| {
        crate::support::label(window, "dbt-details-Unique ID").as_deref() == Some(model_id.as_str())
    });
    app.press(cx, "escape");
    app.wait_gone(cx, "dbt-details-Unique ID");

    // F12 on a column opens the details at the column.
    type_at(
        &app,
        cx,
        &format!("SELECT * FROM {schema}.{DBT_TABLE} m WHERE m.col_001"),
        0,
    );
    app.press(cx, "f12");
    app.wait_for(cx, "dbt-details-column-col_001");
    app.update(cx, |window, _| {
        assert!(window.find("dbt-details-column-col_001").visible());
    });
    app.press(cx, "escape");
    app.wait_gone(cx, "dbt-details-column-col_001");

    // A table without dbt goes to the tree. The pointer still rests on the
    // dbt table, so its box is open until the pointer moves away.
    point_off_names(&app, cx);
    app.wait_gone(cx, "sql-hover");
    type_at(&app, cx, &format!("SELECT * FROM {schema}.plain"), 0);
    app.press(cx, "f12");
    wait_selected(&app, cx, "plain");
}

/// Moves the pointer to `position` without a modifier.
fn point_to(app: &TestApp, cx: &mut TestAppContext, position: gpui_kit::Point<gpui_kit::Pixels>) {
    use gpui_kit::InputEvent as _;
    app.update(cx, |window, cx| {
        window.dispatch_event(
            gpui_kit::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: gpui_kit::Modifiers::none(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
}

#[gpui_kit::test]
fn the_dbt_description_shows_only_over_the_name(cx: &mut TestAppContext) {
    let (app, schema) = launch_dbt(cx);
    // The name ends the first line and the text.
    let sql = format!("SELECT *\nFROM {schema}.{DBT_TABLE}");
    type_at(&app, cx, &sql, 0);
    let start = sql.rfind(DBT_TABLE).unwrap();
    let name = app
        .qrow
        .update(cx, |qrow, cx| {
            qrow.sql_text_bounds(start..start + DBT_TABLE.len(), cx)
        })
        .unwrap()
        .expect("the name shows");
    let hover = |app: &TestApp, cx: &mut TestAppContext| {
        app.qrow
            .update(cx, |qrow, _| qrow.sql_hover_text())
            .unwrap()
    };
    let wait_for_hover = |app: &TestApp, cx: &mut TestAppContext| {
        for _ in 0..50 {
            if hover(app, cx).is_some() {
                return;
            }
            app.pass_time(cx, Duration::from_millis(100));
        }
        panic!("no hover box");
    };
    let line_height = name.size.height;
    // Right of the end of the line and below the last line, the pointer is
    // not over the name. Both positions used to resolve to the end of the
    // name.
    let off_name = [
        gpui_kit::point(name.right() + gpui_kit::px(40.), name.center().y),
        gpui_kit::point(name.center().x, name.center().y + line_height * 3.),
    ];
    for position in off_name {
        point_to(&app, cx, position);
        app.pass_time(cx, Duration::from_millis(1000));
        assert_eq!(
            hover(&app, cx),
            None,
            "a box with the pointer at {position:?}"
        );
    }

    // The last character of the name shows the box.
    point_to(
        &app,
        cx,
        gpui_kit::point(name.right() - gpui_kit::px(2.), name.center().y),
    );
    wait_for_hover(&app, cx);
    app.wait_for(cx, "sql-hover");

    // A move off the name to those positions closes it at once.
    for position in off_name {
        point_to(&app, cx, gpui_kit::point(name.center().x, name.center().y));
        wait_for_hover(&app, cx);
        point_to(&app, cx, position);
        app.settle(cx);
        assert_eq!(
            hover(&app, cx),
            None,
            "a box with the pointer at {position:?}"
        );
    }
}

#[gpui_kit::test]
fn show_in_schema_tree_selects_a_table_that_dbt_builds(cx: &mut TestAppContext) {
    let (app, schema) = launch_dbt(cx);
    let model = DBT_TABLE;

    // Go to Definition opens the dbt details, Show in Schema Tree the row.
    type_at(&app, cx, &format!("SELECT * FROM {schema}.{model}"), 0);
    app.dispatch(cx, ShowInSchemaTree);
    wait_selected(&app, cx, model);
    app.update(cx, |window, _| {
        assert!(window.try_find("dbt-details-Unique ID").is_none());
    });

    // A column of it selects the column.
    type_at(
        &app,
        cx,
        &format!("SELECT * FROM {schema}.{model} m WHERE m.col_001"),
        0,
    );
    app.dispatch(cx, ShowInSchemaTree);
    wait_selected(&app, cx, "col_001");
    app.update(cx, |window, _| {
        assert!(window.try_find("dbt-details-column-col_001").is_none());
    });
}

#[gpui_kit::test]
fn typed_literals_are_not_marked_as_dbt_entities(cx: &mut TestAppContext) {
    let (app, schema) = launch_dbt(cx);
    // Model 2 is in the dbt manifest without cached columns in the catalog.
    let uncached_schema = dbt_manifest::model_schema(2);
    let uncached_table = dbt_manifest::model_alias(2);
    type_at(
        &app,
        cx,
        &format!(
            "select *\nfrom {uncached_schema}.{uncached_table}\n\
             where pdate = date'2026-12-05'\nlimit 10;"
        ),
        0,
    );
    let marked = app
        .qrow
        .update(cx, |qrow, cx| qrow.dbt_marked_names(cx))
        .unwrap();
    assert_eq!(marked, [uncached_table.as_str(), "pdate"]);

    // Also on a cached dbt table with casts and spaced typed literals.
    type_at(
        &app,
        cx,
        &format!(
            "SELECT * FROM {schema}.{DBT_TABLE} \
             WHERE col_001 = DATE '2026-12-05' AND id::date = date'2026-12-05'"
        ),
        0,
    );
    let marked = app
        .qrow
        .update(cx, |qrow, cx| qrow.dbt_marked_names(cx))
        .unwrap();
    assert_eq!(marked, [DBT_TABLE, "col_001", "id"]);
}

mod hover {
    //! The ⌘-hover underline and the ⌘-click of the editor, on an editor
    //! with a test definition provider.
    use gpui_kit::component::{
        Root,
        input::{DefinitionProvider, Editor, EditorState, Rope, RopeExt as _},
    };
    use gpui_kit::test::{TestSupportExt, TestWindowExt};
    use gpui_kit::{
        App, AppContext, Context, Entity, InteractiveElement, IntoElement, Modifiers, MouseButton,
        ParentElement, Render, Styled, Task, TestAppContext, VisualTestContext, Window, div, px,
        size,
    };
    use std::{cell::RefCell, rc::Rc};

    struct Probe {
        editor: Entity<EditorState>,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("definition-probe")
                .test_support()
                .w(px(600.))
                .h(px(24.))
                .child(Editor::new(&self.editor).size_full())
        }
    }

    /// Gives every offset the definition of the whole text.
    struct Everything {
        asked: Rc<RefCell<Vec<usize>>>,
    }

    impl DefinitionProvider for Everything {
        fn definitions(
            &self,
            text: &Rope,
            offset: usize,
            _: &mut Window,
            _: &mut App,
        ) -> Task<anyhow::Result<Vec<lsp_types::LocationLink>>> {
            self.asked.borrow_mut().push(offset);
            let range = lsp_types::Range {
                start: text.offset_to_position(0),
                end: text.offset_to_position(text.len()),
            };
            Task::ready(Ok(vec![lsp_types::LocationLink {
                origin_selection_range: Some(range),
                target_uri: "qrow:definition".parse().unwrap(),
                target_range: range,
                target_selection_range: range,
            }]))
        }
    }

    #[gpui_kit::test]
    fn the_modifier_alone_underlines_and_a_click_follows(cx: &mut TestAppContext) {
        cx.update(qrow::ui::init);
        let asked = Rc::new(RefCell::new(Vec::new()));
        let followed = Rc::new(RefCell::new(0));
        let mut editor = None;
        let window = cx.open_window(size(px(640.), px(120.)), |window, cx| {
            let state = cx.new(|cx| {
                let mut state = EditorState::new(window, cx)
                    .language("sql")
                    .default_value("bookings_bookings_bookings_bookings_bookings_bookings");
                let lsp = state.lsp_mut();
                lsp.definition_provider = Some(Rc::new(Everything {
                    asked: asked.clone(),
                }));
                let followed = followed.clone();
                lsp.show_document = Some(Rc::new(move |_, _, _| {
                    *followed.borrow_mut() += 1;
                    true
                }));
                state
            });
            editor = Some(state.clone());
            let probe = cx.new(|_| Probe { editor: state });
            Root::new(probe, window, cx)
        });
        let editor = editor.unwrap();
        let cx = &mut VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, cx| {
            editor.update(cx, |state, cx| state.focus(window, cx));
            window.render_frame(cx);
        });
        let target = cx.update(|window, _| {
            let bounds = window.find("definition-probe").bounds();
            gpui_kit::point(bounds.left() + px(120.), bounds.center().y)
        });
        // A move without the modifier asks for nothing.
        cx.simulate_mouse_move(target, None, Modifiers::none());
        cx.run_until_parked();
        assert!(asked.borrow().is_empty());

        // Pressing the modifier, without a move, asks for the definition.
        cx.simulate_modifiers_change(Modifiers::secondary_key());
        cx.run_until_parked();
        assert_eq!(asked.borrow().len(), 1, "the modifier asks once");

        // A click with the modifier follows it.
        cx.simulate_click(target, Modifiers::secondary_key());
        cx.run_until_parked();
        assert_eq!(*followed.borrow(), 1);

        // Releasing the modifier removes the definition: the next click
        // with the modifier, before it is pressed again, is a plain click.
        cx.simulate_modifiers_change(Modifiers::none());
        cx.run_until_parked();
        cx.simulate_event(gpui_kit::MouseDownEvent {
            position: target,
            button: MouseButton::Left,
            modifiers: Modifiers::secondary_key(),
            click_count: 1,
            first_mouse: false,
        });
        cx.simulate_event(gpui_kit::MouseUpEvent {
            position: target,
            button: MouseButton::Left,
            modifiers: Modifiers::secondary_key(),
            click_count: 1,
        });
        cx.run_until_parked();
        assert_eq!(*followed.borrow(), 1, "a released modifier does not follow");
    }
}

#[gpui_kit::test]
fn a_secondary_click_on_a_table_selects_it_in_the_tree(cx: &mut TestAppContext) {
    use gpui_kit::InputEvent as _;
    use gpui_kit::{
        Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point, px,
    };
    let directory = tempfile::tempdir().unwrap();
    let mut profile = offline_profile("Warehouse");
    profile.database = "avia".into();
    let long = "a_table_with_a_rather_long_name_that_covers_the_line";
    let mut catalog = Catalog::new(&profile);
    catalog.apply_schemas(vec!["avia".into()], &CatalogSettings::default(), 1);
    catalog.apply_relations("avia", None, vec![table(long)], 1);
    storage::save_catalog(
        &storage::catalog_cache_path(directory.path(), profile.id),
        &catalog,
    )
    .unwrap();
    let app = TestApp::launch_in(
        cx,
        directory,
        Workspace {
            tabs: vec![SavedTab::new(1, Some(profile.id))],
            profiles: vec![profile],
            ..Workspace::default()
        },
        MemoryCredentials::default(),
    );
    type_at(&app, cx, &format!("SELECT * FROM avia.{long}"), 0);
    // Wait for the cache that the focused editor loads.
    app.wait_until(cx, "the cache", TIMEOUT, |window, _| {
        tree_rows(window)
            .iter()
            .any(|row| row.contains("Warehouse"))
    });
    let editor = app.update(cx, |window, _| window.find("sql-editor").bounds());
    let position = point(editor.left() + px(360.), editor.top() + px(12.));
    app.update(cx, |window, cx| {
        let modifiers = Modifiers::secondary_key();
        window.dispatch_event(
            MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    app.settle(cx);
    app.update(cx, |window, cx| {
        let modifiers = Modifiers::secondary_key();
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers,
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    wait_selected(&app, cx, long);
}

/// A long Trino tab, scrolled to its last statement, as in a real workspace.
#[gpui_kit::test]
fn a_secondary_click_works_at_the_end_of_a_long_trino_tab(cx: &mut TestAppContext) {
    use gpui_kit::InputEvent as _;
    let directory = tempfile::tempdir().unwrap();
    let mut profile = offline_profile("trino");
    profile.database_type = qrow::model::DatabaseType::Trino;
    profile.trino_schema = "avia".into();
    profile.catalog.refresh = qrow::model::CatalogRefresh::WhileConnected;
    let mut catalog = Catalog::new(&profile);
    catalog.apply_schemas(
        vec!["avia".into(), "integrations".into()],
        &CatalogSettings::default(),
        1,
    );
    catalog.apply_relations("integrations", None, vec![table("bookings")], 1);
    catalog.apply_columns(
        "integrations",
        Some("bookings"),
        BTreeMap::from([("bookings".into(), vec![column("id")])]),
        1,
    );
    storage::save_catalog(
        &storage::catalog_cache_path(directory.path(), profile.id),
        &catalog,
    )
    .unwrap();
    let mut sql = String::new();
    for line in 0..300 {
        sql.push_str(&format!("-- Комментарий {line}\nselect {line};\n"));
    }
    sql.push_str("\nselect *\nfrom integrations.bookings;");
    let tab = SavedTab {
        sql: sql.clone(),
        ..SavedTab::new(1, Some(profile.id))
    };
    let profile_id = profile.id;
    let app = TestApp::launch_in(
        cx,
        directory,
        Workspace {
            tabs: vec![tab],
            profiles: vec![profile],
            ..Workspace::default()
        },
        MemoryCredentials::default(),
    );
    // Focus the editor and put the cursor at the end, so the last line shows.
    app.click(cx, "sql-editor");
    // The action, not its keys, which differ between platforms.
    app.dispatch(cx, gpui_kit::component::input::MoveToEnd);
    app.wait_until(cx, "the metadata cache", TIMEOUT, |_, cx| {
        app.qrow
            .upgrade()
            .is_some_and(|qrow| qrow.read(cx).catalog_loaded(profile_id))
    });
    let start = sql.rfind("bookings").unwrap();
    app.wait_until(cx, "the last line in view", TIMEOUT, |_, cx| {
        app.qrow
            .upgrade()
            .and_then(|qrow| qrow.read(cx).sql_text_bounds(start..start + 8, cx))
            .is_some()
    });
    let bounds = app
        .qrow
        .update(cx, |qrow, cx| qrow.sql_text_bounds(start..start + 8, cx))
        .unwrap()
        .expect("the name shows");
    let position = bounds.center();
    let modifiers = gpui_kit::Modifiers::secondary_key();
    app.update(cx, |window, cx| {
        window.dispatch_event(
            gpui_kit::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    app.settle(cx);
    secondary_click(&app, cx, position);
    wait_selected(&app, cx, "bookings");
}
