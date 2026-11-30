//! Go to Definition and Show dbt details from the SQL editor.

use crate::dbt_manifest::{self, Shape};
use crate::support::{MemoryCredentials, TestApp, elements, offline_profile, selected_tree_rows};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Role, TestAppContext};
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
        vec!["avia".into(), "billing".into()],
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

    // An alias declaration is not a reference.
    type_at(&app, cx, "SELECT * FROM avia.bookings b", 0);
    app.press(cx, "f12");
    app.wait_until(cx, "the notice", TIMEOUT, |window, _| {
        notice_title(window).as_deref() == Some("No definition found")
    });

    // A connection without a dbt project has no dbt details.
    type_at(&app, cx, "SELECT * FROM avia.bookings", 0);
    app.press(cx, "alt-f12");
    app.wait_until(cx, "the dbt notice", TIMEOUT, |window, _| {
        notice_title(window).as_deref() == Some("No dbt project")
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

#[gpui_kit::test]
fn show_dbt_details_opens_the_model_and_its_column(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let manifest = dbt_manifest::generate(&Shape {
        models: 4,
        sources: 1,
        macros: 0,
        columns: 2,
        compiled: false,
        fusion: false,
    });
    let target = directory.path().join("lake/target");
    std::fs::create_dir_all(&target).unwrap();
    let manifest_path = target.join("manifest.json");
    std::fs::write(&manifest_path, &manifest).unwrap();
    let schema = dbt_manifest::model_schema(1);
    let model = dbt_manifest::model_alias(1);
    let mut profile = offline_profile("Rivendell");
    let mut catalog = Catalog::new(&profile);
    catalog.apply_schemas(vec![schema.clone()], &CatalogSettings::default(), 1);
    catalog.apply_relations(&schema, None, vec![table(&model), table("plain")], 1);
    catalog.apply_columns(
        &schema,
        Some(&model),
        BTreeMap::from([(model.clone(), vec![column("id"), column("col_001")])]),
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

    // A column opens the details at the column.
    type_at(
        &app,
        cx,
        &format!("SELECT * FROM {schema}.{model} m WHERE m.col_001"),
        0,
    );
    app.press(cx, "alt-f12");
    app.wait_for(cx, "dbt-details-column-col_001");
    app.update(cx, |window, _| {
        assert!(window.find("dbt-details-column-col_001").visible());
    });
    app.press(cx, "escape");
    app.wait_gone(cx, "dbt-details-column-col_001");

    // The table opens the details of its model.
    let model_id = dbt_manifest::model_id(1);
    type_at(&app, cx, &format!("SELECT * FROM {schema}.{model}"), 0);
    app.press(cx, "alt-f12");
    app.wait_until(cx, "the dbt details", TIMEOUT, |window, _| {
        crate::support::label(window, "dbt-details-Unique ID").as_deref() == Some(model_id.as_str())
    });
    app.press(cx, "escape");
    app.wait_gone(cx, "dbt-details-Unique ID");

    // A table that no dbt resource builds has no details.
    type_at(&app, cx, &format!("SELECT * FROM {schema}.plain"), 0);
    app.press(cx, "alt-f12");
    app.wait_until(cx, "the notice", TIMEOUT, |window, _| {
        notice_title(window).as_deref() == Some("No dbt resource found")
    });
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
