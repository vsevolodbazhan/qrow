//! Command Palette (`⇧⌘P` / `Ctrl+Shift+P`) and Quick Jump (`⌘K` / `Ctrl+K`).

use crate::dbt_manifest::{self, Shape};
use crate::support::{
    MemoryCredentials, TestApp, bounds_of, elements, label, labelled, offline_profile,
    selected_tree_rows, shows,
};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Keystroke, Role, SharedString, TestAppContext};
use qrow::{
    catalog::{Catalog, CatalogColumn, RelationEntry, RelationKind},
    model::{
        CatalogRefresh, CatalogSettings, DbtProject, DbtRefresh, Profile, SavedTab, SharedCatalog,
        Workspace,
    },
    storage::{self, Credentials as _},
};
use std::{collections::BTreeMap, path::PathBuf, time::Duration};
use tempfile::TempDir;

const TIMEOUT: Duration = Duration::from_secs(10);

fn column(name: &str, data_type: &str) -> CatalogColumn {
    CatalogColumn {
        name: name.into(),
        data_type: data_type.into(),
        comment: None,
    }
}

fn save_sample_catalog(directory: &TempDir, profile: &Profile) {
    let mut catalog = Catalog::new(profile);
    catalog.apply_schemas(
        vec!["avia".into(), "billing".into()],
        &CatalogSettings::default(),
        1,
    );
    catalog.apply_relations(
        "avia",
        None,
        vec![
            RelationEntry {
                name: "bookings".into(),
                kind: RelationKind::Table,
                comment: None,
            },
            RelationEntry {
                name: "active_bookings".into(),
                kind: RelationKind::View,
                comment: None,
            },
        ],
        1,
    );
    catalog.apply_columns(
        "avia",
        Some("bookings"),
        BTreeMap::from([(
            "bookings".into(),
            vec![
                column("booking_id", "BIGINT"),
                column("gate_number", "STRING"),
            ],
        )]),
        1,
    );
    catalog.apply_relations(
        "billing",
        None,
        vec![RelationEntry {
            name: "invoices".into(),
            kind: RelationKind::Table,
            comment: None,
        }],
        1,
    );
    let path = storage::catalog_cache_path(directory.path(), profile.id);
    storage::save_catalog(&path, &catalog).unwrap();
}

fn selected_palette_options(window: &gpui_kit::Window) -> Vec<String> {
    elements(window)
        .into_iter()
        .filter(|el| el.role() == Some(Role::ListBoxOption) && el.selected() == Some(true))
        .filter_map(|el| el.label().map(str::to_owned))
        .collect()
}

fn palette_options(window: &gpui_kit::Window) -> Vec<String> {
    elements(window)
        .into_iter()
        .filter(|el| el.role() == Some(Role::ListBoxOption))
        .filter_map(|el| el.label().map(str::to_owned))
        .collect()
}

fn tree_rows(window: &gpui_kit::Window) -> Vec<String> {
    elements(window)
        .into_iter()
        .filter(|el| el.role() == Some(Role::TreeItem))
        .filter_map(|el| el.label().map(str::to_owned))
        .collect()
}

fn type_in_palette(app: &TestApp, cx: &mut TestAppContext, text: &str) {
    app.update(cx, |window, cx| {
        window.input(text, cx);
    });
}

#[gpui_kit::test]
fn quick_jump_searches_and_navigates_to_column_table_schema_tab_and_connection(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let rivendell = offline_profile("Rivendell");
    let warehouse = offline_profile("Warehouse");
    save_sample_catalog(&dir, &rivendell);

    let rivendell_id = rivendell.id;
    let warehouse_id = warehouse.id;
    let tab_rivendell = SavedTab {
        title: "Daily Revenue".into(),
        ..SavedTab::new(1, Some(rivendell_id))
    };
    let tab_cyrillic = SavedTab {
        title: "Отчёт по заказам".into(),
        ..SavedTab::new(2, Some(warehouse_id))
    };

    let workspace = Workspace {
        tabs: vec![tab_rivendell, tab_cyrillic],
        profiles: vec![rivendell, warehouse],
        ..Workspace::default()
    };
    let app = TestApp::launch_in(cx, dir, workspace, MemoryCredentials::default());

    // Hide the Connections sidebar first so we verify Quick Jump reopens it.
    app.press(cx, "secondary-b");
    app.wait_gone(cx, "sidebar-title");

    // A table without a dbt model opens in the tree, expanded, with its
    // columns visible.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "avia.bookings");
    app.wait_until(cx, "table bookings listed", TIMEOUT, |window, _| {
        selected_palette_options(window)
            .iter()
            .any(|text| text == "bookings")
    });
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_for(cx, "sidebar-title");
    app.wait_until(cx, "table bookings selected", TIMEOUT, |window, _| {
        selected_tree_rows(window)
            .iter()
            .any(|row| row.contains("bookings"))
    });
    app.wait_until(cx, "columns of bookings shown", TIMEOUT, |window, _| {
        tree_rows(window)
            .iter()
            .any(|row| row.contains("gate_number"))
    });
    app.press(cx, "secondary-b");
    app.wait_gone(cx, "sidebar-title");

    // Open Quick Jump with ⌘K / Ctrl+K and jump to a column via `table.column`.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "bookings.gate");
    app.wait_until(
        cx,
        "column bookings.gate_number listed",
        TIMEOUT,
        |window, _| {
            selected_palette_options(window)
                .iter()
                .any(|text| text == "gate_number")
        },
    );
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_for(cx, "sidebar-title");
    app.wait_until(
        cx,
        "column gate_number selected in tree",
        TIMEOUT,
        |window, _| {
            selected_tree_rows(window)
                .iter()
                .any(|row| row.contains("gate_number"))
        },
    );

    // Jump to a view in the catalog tree.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "active_bookings");
    app.wait_until(cx, "view active_bookings listed", TIMEOUT, |window, _| {
        selected_palette_options(window)
            .iter()
            .any(|text| text.contains("active_bookings"))
    });
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_until(
        cx,
        "view active_bookings selected in tree",
        TIMEOUT,
        |window, _| {
            selected_tree_rows(window)
                .iter()
                .any(|row| row.contains("active_bookings"))
        },
    );

    // Jump to a schema in the catalog tree.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "billing");
    app.wait_until(cx, "schema billing listed", TIMEOUT, |window, _| {
        selected_palette_options(window)
            .iter()
            .any(|text| text.contains("billing"))
    });
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_until(
        cx,
        "schema billing selected in tree",
        TIMEOUT,
        |window, _| {
            selected_tree_rows(window)
                .iter()
                .any(|row| row.contains("billing"))
        },
    );
    // The schema expands, so its tables show.
    app.wait_until(cx, "tables of billing shown", TIMEOUT, |window, _| {
        tree_rows(window).iter().any(|row| row.contains("invoices"))
    });

    // Jump to an open Cyrillic query tab on another connection.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "Отчёт");
    app.wait_until(cx, "Cyrillic tab listed", TIMEOUT, |window, _| {
        selected_palette_options(window)
            .iter()
            .any(|text| text.contains("Отчёт по заказам"))
    });
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_until(
        cx,
        "active tab switched to Warehouse tab",
        TIMEOUT,
        |_, _| {
            let saved = app.saved();
            saved.tabs[saved.active_tab].title == "Отчёт по заказам"
        },
    );

    // Jump back to connection Rivendell.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "Rivendell");
    app.wait_until(cx, "Rivendell connection listed", TIMEOUT, |window, _| {
        selected_palette_options(window)
            .iter()
            .any(|text| text.contains("Rivendell"))
    });
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_until(
        cx,
        "active connection switched to Rivendell",
        TIMEOUT,
        |_, _| {
            let saved = app.saved();
            saved.tabs[saved.active_tab].profile == Some(rivendell_id)
        },
    );

    // Escape closes the palette immediately even when the query is non-empty.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "bookings");
    app.press(cx, "escape");
    app.wait_gone(cx, "command-palette");
}

#[gpui_kit::test]
fn quick_jump_to_dbt_model_opens_dbt_details_sheet(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let manifest_bytes = dbt_manifest::generate(&Shape {
        models: 4,
        sources: 1,
        macros: 0,
        columns: 2,
        compiled: false,
        fusion: false,
    });
    let target_dir = dir.path().join("lake/target");
    std::fs::create_dir_all(&target_dir).unwrap();
    let manifest_path: PathBuf = target_dir.join("manifest.json");
    std::fs::write(&manifest_path, &manifest_bytes).unwrap();

    let mut profile = offline_profile("Rivendell");
    // The catalog has the table of model 1, so Quick Jump shows that table
    // once, and Enter opens the model.
    let model_schema = dbt_manifest::model_schema(1);
    let model_table = dbt_manifest::model_alias(1);
    let mut catalog = Catalog::new(&profile);
    catalog.apply_schemas(vec![model_schema.clone()], &CatalogSettings::default(), 1);
    catalog.apply_relations(
        &model_schema,
        None,
        vec![RelationEntry {
            name: model_table.clone(),
            kind: RelationKind::Table,
            comment: None,
        }],
        1,
    );
    // The catalog writes the column in another case than the manifest.
    catalog.apply_columns(
        &model_schema,
        Some(&model_table),
        BTreeMap::from([(
            model_table.clone(),
            vec![column("id", "BIGINT"), column("COL_001", "DOUBLE")],
        )]),
        1,
    );
    storage::save_catalog(
        &storage::catalog_cache_path(dir.path(), profile.id),
        &catalog,
    )
    .unwrap();
    profile.dbt = Some(DbtProject {
        manifest: manifest_path.to_string_lossy().into_owned(),
        refresh: DbtRefresh::Automatic,
        schema_mapping: Vec::new(),
    });
    let profile_id = profile.id;
    let workspace = Workspace {
        tabs: vec![SavedTab::new(1, Some(profile_id))],
        profiles: vec![profile],
        ..Workspace::default()
    };
    let saved_index = dir.path().join("dbt");
    let app = TestApp::launch_in(cx, dir, workspace, MemoryCredentials::default());
    // Quick Jump knows the dbt resource of a table after the parse of the
    // manifest, which saves its index.
    app.wait_until(cx, "the dbt index", TIMEOUT, |_, _| {
        std::fs::read_dir(&saved_index).is_ok_and(|mut files| files.next().is_some())
    });

    let model_id = dbt_manifest::model_id(1);

    // Search for the table of the model.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, &model_table);
    app.wait_until(
        cx,
        "table of the dbt model listed once as a dbt resource",
        TIMEOUT,
        |window, _| {
            palette_options(window)
                .iter()
                .filter(|text| **text == model_table)
                .count()
                == 1
        },
    );
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");

    // Selecting the dbt model opens the Show dbt details sheet.
    app.wait_until(cx, "dbt details sheet opened", TIMEOUT, |window, _| {
        label(window, "dbt-details-Unique ID").as_deref() == Some(model_id.as_str())
    });

    // Quick Jump opens on top of the open sheet.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    app.press(cx, "escape");
    app.wait_gone(cx, "command-palette");
    app.wait_for(cx, "dbt-details-Unique ID");

    // A workspace command from the palette on top of the sheet runs in the
    // workspace.
    app.press(cx, "secondary-shift-p");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "new tab");
    app.wait_until(cx, "New Tab listed", TIMEOUT, |window, _| {
        selected_palette_options(window)
            .iter()
            .any(|text| text == "New Tab")
    });
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_until(cx, "a second tab", TIMEOUT, |window, _| {
        shows(window, "Close Query 2")
    });

    // A column of the table opens the dbt details at its definition. The
    // new details take the place of the open sheet.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, &format!("{model_table}.col_001"));
    app.wait_until(cx, "column listed", TIMEOUT, |window, _| {
        selected_palette_options(window)
            .iter()
            .any(|text| text == "COL_001")
    });
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_for(cx, "dbt-details-column-col_001");
    app.update(cx, |window, _| {
        let card = window.find("dbt-details-column-col_001");
        assert!(card.visible(), "the column definition is on screen");
    });
}

#[gpui_kit::test]
fn quick_jump_switches_workspaces(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let app = TestApp::launch_store(cx, dir, MemoryCredentials::default());

    let registry_json = |app: &TestApp| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(storage::registry_path(app.data_dir())).unwrap())
            .unwrap()
    };
    let default_id = registry_json(&app)["active_workspace"]
        .as_str()
        .unwrap()
        .to_owned();

    // Create and switch to a second workspace "Analytics".
    app.dispatch(cx, qrow::ui::NewWorkspace);
    app.wait_for(cx, "workspace-name-input");
    app.fill(cx, "workspace-name-input", "Analytics");
    app.click(cx, "submit-workspace-name");
    app.wait_until(cx, "switched to Analytics", TIMEOUT, |_, _| {
        registry_json(&app)["active_workspace"].as_str() != Some(default_id.as_str())
    });

    // Jump back to the "Default" workspace via Quick Jump.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "Default");
    app.wait_until(cx, "Default workspace listed", TIMEOUT, |window, _| {
        selected_palette_options(window)
            .iter()
            .any(|text| text.contains("Default"))
    });
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_until(cx, "switched back to Default", TIMEOUT, |_, _| {
        registry_json(&app)["active_workspace"].as_str() == Some(default_id.as_str())
    });
}

#[gpui_kit::test]
fn command_palette_shows_custom_shortcuts_navigates_and_executes_commands(cx: &mut TestAppContext) {
    let profile = offline_profile("Commands");
    let mut workspace = Workspace {
        tabs: vec![SavedTab::new(1, Some(profile.id))],
        profiles: vec![profile],
        ..Workspace::default()
    };
    workspace
        .settings
        .shortcuts
        .insert("toggle_results".into(), Some("secondary-alt-j".into()));
    let app = TestApp::launch(cx, workspace);

    let expected_shortcut = Kbd::format(&Keystroke::parse("secondary-alt-j").unwrap());

    // Open Command Palette with ⇧⌘P / Ctrl+Shift+P.
    app.press(cx, "secondary-shift-p");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "toggle results");
    app.wait_until(
        cx,
        "Toggle Results with custom shortcut",
        TIMEOUT,
        |window, _| shows(window, "Toggle Results") && shows(window, &expected_shortcut),
    );
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_until(
        cx,
        "results minimized via Command Palette",
        TIMEOUT,
        |_, _| app.saved().settings.results_minimized,
    );

    // Test editor-scoped command execution after focus restoration.
    app.type_sql(cx, "SELECT 1");
    app.press(cx, "secondary-shift-p");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "toggle comment");
    app.wait_until(cx, "Toggle Comment selected", TIMEOUT, |window, _| {
        selected_palette_options(window)
            .iter()
            .any(|text| text.contains("Toggle Comment"))
    });
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_until(cx, "SQL line commented", TIMEOUT, |_, _| {
        app.saved().tabs[0].sql.trim() == "-- SELECT 1"
    });

    // Keyboard navigation with ↓ / ↑ / Enter.
    app.press(cx, "secondary-shift-p");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "tab");
    app.wait_until(cx, "multiple tab commands listed", TIMEOUT, |window, _| {
        palette_options(window).len() >= 2
    });
    let first = app.update(cx, |window, _| selected_palette_options(window));
    app.press(cx, "down");
    app.wait_until(cx, "selection moved down", TIMEOUT, |window, _| {
        selected_palette_options(window) != first
    });
    app.press(cx, "up");
    app.wait_until(cx, "selection moved back up", TIMEOUT, |window, _| {
        selected_palette_options(window) == first
    });
    app.press(cx, "escape");
    app.wait_gone(cx, "command-palette");
}

#[gpui_kit::test]
fn switching_modes_inside_modal_and_custom_palette_shortcuts(cx: &mut TestAppContext) {
    let profile = offline_profile("Modes");
    let mut workspace = Workspace {
        tabs: vec![SavedTab {
            title: "Sales Query".into(),
            ..SavedTab::new(1, Some(profile.id))
        }],
        profiles: vec![profile],
        ..Workspace::default()
    };
    workspace
        .settings
        .shortcuts
        .insert("quick_jump".into(), Some("secondary-alt-k".into()));
    workspace
        .settings
        .shortcuts
        .insert("command_palette".into(), Some("secondary-alt-p".into()));
    let app = TestApp::launch(cx, workspace);

    // Default shortcuts no longer open the palette once customized.
    app.press(cx, "secondary-k");
    app.pass_time(cx, Duration::from_millis(100));
    app.wait_gone(cx, "command-palette");

    // Custom Quick Jump shortcut opens Quick Jump.
    app.press(cx, "secondary-alt-k");
    app.wait_for(cx, "command-palette");
    app.wait_until(
        cx,
        "Quick Jump shows Sales Query tab",
        TIMEOUT,
        |window, _| shows(window, "Sales Query"),
    );

    // Typing `>` switches to Commands inside the same modal.
    type_in_palette(&app, cx, ">format");
    app.wait_until(
        cx,
        "Commands mode finds Format SQL",
        TIMEOUT,
        |window, _| {
            selected_palette_options(window)
                .iter()
                .any(|text| text.contains("Format SQL"))
        },
    );

    // Clicking the footer mode switch returns to Quick Jump.
    app.click(cx, "palette-mode-switch");
    app.wait_until(
        cx,
        "footer switches back to Quick Jump",
        TIMEOUT,
        |window, _| label(window, "palette-mode-switch").as_deref() == Some("Commands"),
    );

    // Pressing custom Command Palette shortcut switches directly to Commands mode;
    // pressing it again closes the modal.
    app.press(cx, "secondary-alt-p");
    app.wait_until(cx, "switched to Commands mode", TIMEOUT, |window, _| {
        shows(window, "Quick Jump")
    });
    app.press(cx, "secondary-alt-p");
    app.wait_gone(cx, "command-palette");
}

#[gpui_kit::test]
fn quick_jump_clears_tree_search_closes_activity_handles_empty_state_and_fits_narrow_window(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let rivendell = offline_profile("Rivendell");
    save_sample_catalog(&dir, &rivendell);

    let workspace = Workspace {
        tabs: vec![SavedTab {
            title: "Main Query".into(),
            ..SavedTab::new(1, Some(rivendell.id))
        }],
        profiles: vec![rivendell],
        ..Workspace::default()
    };
    let app = TestApp::launch_in(cx, dir, workspace, MemoryCredentials::default());

    // Resize to narrow 900px width and verify palette stays within viewport bounds.
    cx.simulate_window_resize(
        app.window,
        gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(640.)),
    );

    // Filter Connections tree so `invoices` is hidden, and open Activity.
    app.fill_labelled(cx, "Search connections and relations", "nonexistent_filter");
    app.press(cx, "secondary-shift-u");
    app.wait_for(cx, "activity");

    // Open Quick Jump while Activity is open.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");

    // Verify bounds fit cleanly inside the 900px window.
    let (palette_bounds, viewport) = app.update(cx, |window, _| {
        (
            window.find("command-palette").bounds(),
            window.viewport_size(),
        )
    });
    assert!(
        palette_bounds.origin.x >= gpui_kit::px(0.)
            && palette_bounds.right() <= viewport.width
            && palette_bounds.bottom() <= viewport.height,
        "palette overflowed 900px viewport: {palette_bounds:?} vs {viewport:?}"
    );

    // No-match empty state: Enter stays open without panicking, Escape closes immediately.
    type_in_palette(&app, cx, "zzzz_no_such_item");
    app.wait_for(cx, "palette-empty");
    app.press(cx, "enter");
    app.wait_for(cx, "command-palette");
    app.press(cx, "escape");
    app.wait_gone(cx, "command-palette");

    // Reopen Quick Jump from Activity, jump to `billing.invoices` (hidden by tree filter).
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "billing.invoices");
    app.wait_until(cx, "billing.invoices listed", TIMEOUT, |window, _| {
        selected_palette_options(window)
            .iter()
            .any(|text| text.contains("invoices"))
    });
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_gone(cx, "activity");
    app.wait_until(cx, "invoices selected in tree", TIMEOUT, |window, _| {
        selected_tree_rows(window)
            .iter()
            .any(|row| row.contains("invoices"))
    });
}

#[gpui_kit::test]
fn palette_preserves_text_field_focus_and_excludes_disabled_shared_catalogs(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let shared = SharedCatalog {
        id: uuid::Uuid::new_v4(),
        name: "Shared".into(),
        settings: CatalogSettings::default(),
        preferred: None,
    };
    let mut enabled = offline_profile("EnabledConn");
    enabled.shared_catalog = Some(shared.id);
    let mut disabled = offline_profile("DisabledConn");
    disabled.shared_catalog = Some(shared.id);
    disabled.catalog.refresh = CatalogRefresh::Disabled;

    let mut catalog = Catalog::empty(shared.id, None);
    catalog.apply_schemas(vec!["shared_schema".into()], &CatalogSettings::default(), 1);
    catalog.apply_relations(
        "shared_schema",
        None,
        vec![RelationEntry {
            name: "shared_table".into(),
            kind: RelationKind::Table,
            comment: None,
        }],
        1,
    );
    let path = storage::catalog_cache_path(dir.path(), shared.id);
    storage::save_catalog(&path, &catalog).unwrap();

    let workspace = Workspace {
        tabs: vec![SavedTab {
            title: "Main".into(),
            sql: "SELECT 1".into(),
            ..SavedTab::new(1, Some(enabled.id))
        }],
        profiles: vec![enabled, disabled],
        shared_catalogs: vec![shared],
        ..Workspace::default()
    };
    let app = TestApp::launch_in(cx, dir, workspace, MemoryCredentials::default());

    // Quick Jump lists shared_table only once (for EnabledConn), never for DisabledConn.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "shared_table");
    app.wait_until(cx, "shared_table listed once", TIMEOUT, |window, _| {
        palette_options(window)
            .iter()
            .filter(|label| label.contains("shared_table"))
            .count()
            == 1
    });
    app.press(cx, "escape");
    app.wait_gone(cx, "command-palette");

    // Scope::Text command (Undo) opened from the Connections search field acts
    // on the search field rather than overwriting SQL in the editor.
    app.type_sql(cx, "SELECT 42");
    app.fill_labelled(cx, "Search connections and relations", "hello");
    app.press(cx, "secondary-shift-p");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "undo");
    app.wait_until(cx, "Undo listed", TIMEOUT, |window, _| {
        selected_palette_options(window)
            .iter()
            .any(|text| text == "Undo")
    });
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");

    // SQL editor still has the text we typed; search field was targeted by Undo.
    app.wait_until(
        cx,
        "SQL preserved after search-field Undo",
        TIMEOUT,
        |window, _| {
            let search_val = labelled(window, "Search connections and relations")
                .and_then(|el| el.value().map(str::to_owned))
                .unwrap_or_default();
            search_val.is_empty() && app.saved().tabs[0].sql == "SELECT 42"
        },
    );

    // Scope::Grid command (Select All Cells) must not leak generic SelectAll
    // into the SQL editor when there is no result table with columns.
    app.type_sql(cx, "SELECT 99");
    run_command(&app, cx, "Select All Cells");
    app.press(cx, "backspace");
    app.wait_until(
        cx,
        "only one character deleted when Select All Cells did not select editor SQL",
        TIMEOUT,
        |_, _| app.saved().tabs[0].sql == "SELECT 9",
    );
}

#[gpui_kit::test]
fn quick_jump_runs_async_search_on_large_catalog_and_confirms_latest_query(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let profile = offline_profile("Warehouse");
    let mut catalog = Catalog::new(&profile);
    catalog.apply_schemas(vec!["warehouse".into()], &CatalogSettings::default(), 1);
    let relations: Vec<RelationEntry> = (0..300)
        .map(|ix| RelationEntry {
            name: format!("table_{ix:03}"),
            kind: RelationKind::Table,
            comment: None,
        })
        .collect();
    catalog.apply_relations("warehouse", None, relations, 1);
    let cols: Vec<CatalogColumn> = (0..20)
        .map(|c| CatalogColumn {
            name: format!("col_{c:02}"),
            data_type: "BIGINT".into(),
            comment: None,
        })
        .collect();
    let mut col_map = BTreeMap::new();
    for ix in 0..300 {
        col_map.insert(format!("table_{ix:03}"), cols.clone());
    }
    catalog.apply_columns("warehouse", None, col_map, 1);
    let path = storage::catalog_cache_path(dir.path(), profile.id);
    storage::save_catalog(&path, &catalog).unwrap();

    let workspace = Workspace {
        tabs: vec![SavedTab {
            title: "Main".into(),
            sql: "SELECT 1".into(),
            ..SavedTab::new(1, Some(profile.id))
        }],
        profiles: vec![profile],
        ..Workspace::default()
    };
    let app = TestApp::launch_in(cx, dir, workspace, MemoryCredentials::default());

    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "table_275.col_11");
    app.wait_until(
        cx,
        "async large catalog result appears",
        TIMEOUT,
        |window, _| {
            selected_palette_options(window)
                .iter()
                .any(|text| text == "col_11")
        },
    );
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");

    // Selecting the async Quick Jump match reveals the column in the catalog tree.
    app.wait_until(cx, "col_11 selected in tree", TIMEOUT, |window, _| {
        selected_tree_rows(window)
            .iter()
            .any(|row| row.contains("col_11"))
    });

    // Rapid type + immediate Enter (before waiting for background results)
    // still confirms the latest query rather than a stale row.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "table_010.col_03");
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_until(cx, "col_03 selected in tree", TIMEOUT, |window, _| {
        selected_tree_rows(window)
            .iter()
            .any(|row| row.contains("col_03"))
    });

    // Immediate Enter also works when transitioning from an empty result list
    // (where CommandState had no selected row) before the background search lands.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "zzzz_no_such_item");
    app.wait_for(cx, "palette-empty");
    app.press(cx, "secondary-a");
    type_in_palette(&app, cx, "table_020.col_05");
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
    app.wait_until(cx, "col_05 selected in tree", TIMEOUT, |window, _| {
        selected_tree_rows(window)
            .iter()
            .any(|row| row.contains("col_05"))
    });
}

#[gpui_kit::test]
fn quick_jump_rows_show_the_path_below_and_cut_long_names_with_a_tooltip(cx: &mut TestAppContext) {
    let long = "invoices_partner_commission_adjustments_daily_snapshot_with_currency_rates_v2";
    let dir = tempfile::tempdir().unwrap();
    let rivendell = offline_profile("Rivendell");
    let mut catalog = Catalog::new(&rivendell);
    catalog.apply_schemas(vec!["billing".into()], &CatalogSettings::default(), 1);
    catalog.apply_relations(
        "billing",
        None,
        vec![RelationEntry {
            name: long.into(),
            kind: RelationKind::Table,
            comment: None,
        }],
        1,
    );
    let path = storage::catalog_cache_path(dir.path(), rivendell.id);
    storage::save_catalog(&path, &catalog).unwrap();
    let key = format!("rel:{}:billing:{long}", rivendell.id);

    let workspace = Workspace {
        tabs: vec![SavedTab::new(1, Some(rivendell.id))],
        profiles: vec![rivendell],
        ..Workspace::default()
    };
    let app = TestApp::launch_in(cx, dir, workspace, MemoryCredentials::default());
    cx.simulate_window_resize(
        app.window,
        gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(640.)),
    );

    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "invoices_partner");
    let label_id: SharedString = format!("palette-label-{key}").into();
    let path_id: SharedString = format!("palette-path-{key}-0").into();
    app.wait_until(cx, "long relation listed", TIMEOUT, |window, _| {
        selected_palette_options(window)
            .iter()
            .any(|text| text == long)
    });
    app.wait_for(cx, label_id.clone());

    app.update(cx, |window, _| {
        let palette = bounds_of(window, "command-palette");
        let name = bounds_of(window, &label_id);
        let schema = bounds_of(window, &path_id);
        // The name uses the width of the row, and ends inside the palette.
        assert!(
            name.size.width > palette.size.width / 2.,
            "name {name:?} in {palette:?}"
        );
        assert!(
            name.right() < palette.right(),
            "name {name:?} in {palette:?}"
        );
        // The schema is on a second line, and starts at the left of the name.
        assert!(schema.top() >= name.bottom(), "{schema:?} below {name:?}");
        assert_eq!(schema.left(), name.left());
    });

    // The cut name shows in full on hover; the schema that fits does not.
    app.hover(cx, label_id.clone());
    cx.executor().advance_clock(Duration::from_millis(800));
    app.settle(cx);
    app.update(cx, |window, _| {
        assert!(window.try_find("tooltip").is_some())
    });
    app.hover(cx, path_id.clone());
    cx.executor().advance_clock(Duration::from_millis(800));
    app.settle(cx);
    app.update(cx, |window, _| {
        assert!(window.try_find("tooltip").is_none())
    });
}

#[gpui_kit::test]
fn quick_jump_cuts_a_long_column_type_and_keeps_the_column_name(cx: &mut TestAppContext) {
    let long_type = "row(id bigint, payload row(items array(row(sku varchar, price decimal(12,2))), attributes map(varchar, varchar)))";
    let dir = tempfile::tempdir().unwrap();
    let rivendell = offline_profile("Rivendell");
    let mut catalog = Catalog::new(&rivendell);
    catalog.apply_schemas(vec!["avia".into()], &CatalogSettings::default(), 1);
    catalog.apply_relations(
        "avia",
        None,
        vec![RelationEntry {
            name: "events".into(),
            kind: RelationKind::Table,
            comment: None,
        }],
        1,
    );
    catalog.apply_columns(
        "avia",
        Some("events"),
        BTreeMap::from([("events".into(), vec![column("event_payload", long_type)])]),
        1,
    );
    storage::save_catalog(
        &storage::catalog_cache_path(dir.path(), rivendell.id),
        &catalog,
    )
    .unwrap();
    let key = format!("col:{}:avia:events:0:event_payload", rivendell.id);
    let workspace = Workspace {
        tabs: vec![SavedTab::new(1, Some(rivendell.id))],
        profiles: vec![rivendell],
        ..Workspace::default()
    };
    let app = TestApp::launch_in(cx, dir, workspace, MemoryCredentials::default());
    cx.simulate_window_resize(
        app.window,
        gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(640.)),
    );

    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "event_payload");
    let name_id: SharedString = format!("palette-label-{key}").into();
    let type_id: SharedString = format!("palette-detail-{key}").into();
    app.wait_for(cx, type_id.clone());

    app.update(cx, |window, _| {
        let palette = bounds_of(window, "command-palette");
        let name = bounds_of(window, &name_id);
        let data_type = bounds_of(window, &type_id);
        // The whole name shows, and the type ends inside the palette.
        assert!(
            name.size.width > gpui_kit::px(80.),
            "name {name:?} squeezed by {data_type:?}"
        );
        assert!(
            data_type.left() > name.right(),
            "{data_type:?} after {name:?}"
        );
        assert!(
            data_type.right() < palette.right(),
            "{data_type:?} in {palette:?}"
        );
    });

    // The cut type shows in full on hover.
    app.hover(cx, type_id.clone());
    cx.executor().advance_clock(Duration::from_millis(800));
    app.settle(cx);
    app.update(cx, |window, _| {
        assert!(window.try_find("tooltip").is_some())
    });
}

/// The bounds of the selected palette row.
fn selected_row_bounds(window: &gpui_kit::Window) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
    elements(window)
        .into_iter()
        .find(|el| el.role() == Some(Role::ListBoxOption) && el.selected() == Some(true))
        .map(|el| el.bounds())
}

#[gpui_kit::test]
fn smooth_palette_glides_the_selection_and_fades_out_on_escape(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let rivendell = offline_profile("Rivendell");
    save_sample_catalog(&dir, &rivendell);
    let mut workspace = Workspace {
        tabs: vec![SavedTab::new(1, Some(rivendell.id))],
        profiles: vec![rivendell],
        ..Workspace::default()
    };
    workspace.settings.smooth_transitions = true;
    let app = TestApp::launch_in(cx, dir, workspace, MemoryCredentials::default());
    // Tests start with reduced motion, which turns the motion off.
    cx.update(|cx| cx.set_reduce_motion(false));

    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "bookings");
    app.wait_until(cx, "results", TIMEOUT, |window, _| {
        palette_options(window).len() > 1
    });
    cx.executor().advance_clock(Duration::from_millis(400));
    app.settle(cx);
    // The highlight is one layer on the selected row.
    app.update(cx, |window, _| {
        let highlight = bounds_of(window, "command-selection");
        let row = selected_row_bounds(window).expect("a selected row");
        assert_eq!(highlight.top(), row.top());
        assert_eq!(highlight.size.height, row.size.height);
    });

    // The highlight glides to the next row.
    app.press(cx, "down");
    app.update(cx, |window, cx| {
        window.render_frame(cx);
        let highlight = bounds_of(window, "command-selection");
        let row = selected_row_bounds(window).expect("a selected row");
        assert!(
            highlight.top() < row.top(),
            "{highlight:?} glides to {row:?}"
        );
    });
    cx.executor().advance_clock(Duration::from_millis(400));
    app.settle(cx);
    app.update(cx, |window, _| {
        let highlight = bounds_of(window, "command-selection");
        let row = selected_row_bounds(window).expect("a selected row");
        assert_eq!(highlight.top(), row.top());
    });

    // Reduced motion paints the highlight on the row, without a layer.
    cx.update(|cx| cx.set_reduce_motion(true));
    app.settle(cx);
    app.update(cx, |window, _| {
        assert!(window.try_find("command-selection").is_none());
    });
    cx.update(|cx| cx.set_reduce_motion(false));
    app.settle(cx);

    // The list height eases toward the shorter empty state.
    let full = app.update(cx, |window, _| bounds_of(window, "command-list-container"));
    type_in_palette(&app, cx, "zzzz_no_such_item");
    app.wait_for(cx, "palette-empty");
    let easing = app.update(cx, |window, _| bounds_of(window, "command-list-container"));
    cx.executor().advance_clock(Duration::from_millis(400));
    app.settle(cx);
    let settled = app.update(cx, |window, _| bounds_of(window, "command-list-container"));
    assert!(
        settled.size.height < easing.size.height && easing.size.height <= full.size.height,
        "{full:?} eases through {easing:?} to {settled:?}"
    );

    // Escape fades the palette out before it closes.
    app.press(cx, "escape");
    app.update(cx, |window, _| {
        assert!(window.try_find("command-palette").is_some(), "fading out");
    });
    cx.executor().advance_clock(Duration::from_millis(400));
    app.wait_gone(cx, "command-palette");

    // The shortcut of the open palette fades it out too.
    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    app.press(cx, "secondary-k");
    app.update(cx, |window, _| {
        assert!(window.try_find("command-palette").is_some(), "fading out");
    });
    cx.executor().advance_clock(Duration::from_millis(400));
    app.wait_gone(cx, "command-palette");
}

#[gpui_kit::test]
fn smooth_palette_keeps_the_highlight_on_the_last_row_after_a_scroll(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let rivendell = offline_profile("Rivendell");
    let mut catalog = Catalog::new(&rivendell);
    catalog.apply_schemas(vec!["avia".into()], &CatalogSettings::default(), 1);
    catalog.apply_relations(
        "avia",
        None,
        (0..30)
            .map(|ix| RelationEntry {
                name: format!("leg_{ix:02}"),
                kind: RelationKind::Table,
                comment: None,
            })
            .collect(),
        1,
    );
    storage::save_catalog(
        &storage::catalog_cache_path(dir.path(), rivendell.id),
        &catalog,
    )
    .unwrap();
    let mut workspace = Workspace {
        tabs: vec![SavedTab::new(1, Some(rivendell.id))],
        profiles: vec![rivendell],
        ..Workspace::default()
    };
    workspace.settings.smooth_transitions = true;
    let app = TestApp::launch_in(cx, dir, workspace, MemoryCredentials::default());
    cx.update(|cx| cx.set_reduce_motion(false));
    cx.simulate_window_resize(
        app.window,
        gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(360.)),
    );

    app.press(cx, "secondary-k");
    app.wait_for(cx, "command-palette");
    type_in_palette(&app, cx, "leg_");
    app.wait_until(cx, "results", TIMEOUT, |window, _| {
        palette_options(window).len() > 1
    });
    for _ in 0..29 {
        app.press(cx, "down");
    }
    cx.executor().advance_clock(Duration::from_millis(400));
    app.settle(cx);
    app.update(cx, |window, _| {
        let list = bounds_of(window, "command-list-container");
        let highlight = bounds_of(window, "command-selection");
        let row = selected_row_bounds(window).expect("a selected row");
        assert_eq!(highlight.top(), row.top(), "{highlight:?} on {row:?}");
        assert!(row.bottom() <= list.bottom(), "{row:?} in {list:?}");
    });
}

/// Runs the command `label` from the Command Palette. A command that
/// cannot act now comes after the others, so the selection moves to it.
fn run_command(app: &TestApp, cx: &mut TestAppContext, label: &str) {
    app.press(cx, "secondary-shift-p");
    app.wait_for(cx, "command-palette");
    type_in_palette(app, cx, label);
    app.wait_until(cx, label, TIMEOUT, |window, _| {
        palette_options(window).iter().any(|text| text == label)
    });
    for _ in 0..20 {
        let selected = app.update(cx, |window, _| selected_palette_options(window));
        if selected.iter().any(|text| text == label) {
            break;
        }
        app.press(cx, "down");
    }
    app.press(cx, "enter");
    app.wait_gone(cx, "command-palette");
}

/// The title of the shown command notice.
fn command_notice_title(window: &mut gpui_kit::Window) -> Option<String> {
    window.try_find("command-notice")?;
    window
        .within("command-notice")
        .find("title")
        .label()
        .map(str::to_owned)
}

#[gpui_kit::test]
fn commands_that_cannot_act_on_the_state_tell_why(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    // A tab without a connection: no results, no query, and nothing to
    // refresh. The assistant is off by default, so the palette hides its
    // commands; a shortcut still reaches New Conversation.
    let mut workspace = Workspace {
        tabs: vec![SavedTab::new(1, None)],
        ..Workspace::default()
    };
    workspace
        .settings
        .shortcuts
        .insert("new_conversation".into(), Some("secondary-alt-n".into()));
    let app = TestApp::launch_in(cx, dir, workspace, MemoryCredentials::default());

    // The full list hides a command that cannot act now. A search finds it.
    app.press(cx, "secondary-shift-p");
    app.wait_for(cx, "command-palette");
    app.wait_until(cx, "the full list", TIMEOUT, |window, _| {
        palette_options(window)
            .iter()
            .any(|text| text == "Run Query")
    });
    app.update(cx, |window, _| {
        assert!(
            !palette_options(window)
                .iter()
                .any(|text| text == "Export Results")
        );
    });
    type_in_palette(&app, cx, "export results");
    app.wait_until(cx, "Export Results found", TIMEOUT, |window, _| {
        palette_options(window)
            .iter()
            .any(|text| text == "Export Results")
    });
    app.press(cx, "escape");
    app.wait_gone(cx, "command-palette");

    for (command, title) in [
        ("Export Results", "No results to export"),
        ("Cancel Query", "No query is running"),
        ("Transpose Result", "No results to transpose"),
        ("Copy Query", "No query to copy"),
        ("Next Result Tab", "No other result tabs"),
        ("Next Tab", "No other query tabs"),
        ("Refresh Metadata", "No connection to refresh"),
        ("Copy Cells", "No result rows"),
        ("Copy Name", "Nothing is selected in Connections"),
    ] {
        run_command(&app, cx, command);
        app.wait_until(cx, title, TIMEOUT, |window, _| {
            command_notice_title(window).as_deref() == Some(title)
        });
        // A notice of a command shows with a type icon, as an alert.
        app.update(cx, |window, _| {
            assert_eq!(
                window.find("command-notice").role(),
                Some(Role::Alert),
                "{command}"
            );
        });
    }
    app.press(cx, "secondary-alt-n");
    app.wait_until(cx, "The assistant is off", TIMEOUT, |window, _| {
        command_notice_title(window).as_deref() == Some("The assistant is off")
    });
}

#[gpui_kit::test]
fn commands_that_need_an_idle_tab_tell_why_while_a_query_runs(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    // A server that never answers keeps the query busy while it connects.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let rivendell = Profile {
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
        ..offline_profile("Rivendell")
    };
    let credentials = MemoryCredentials::default();
    credentials
        .set_password(rivendell.id, "synthetic-password")
        .unwrap();
    let workspace = Workspace {
        tabs: vec![SavedTab {
            sql: "SELECT 1".into(),
            ..SavedTab::new(1, Some(rivendell.id))
        }],
        profiles: vec![rivendell],
        ..Workspace::default()
    };
    let app = TestApp::launch_in(cx, dir, workspace, credentials);

    app.press(cx, "secondary-enter");
    app.wait_label(cx, "Cancel");
    app.press(cx, "secondary-enter");
    app.wait_until(cx, "A query is running", TIMEOUT, |window, _| {
        command_notice_title(window).as_deref() == Some("A query is running")
    });
    run_command(&app, cx, "Close Result");
    app.wait_until(cx, "Cannot close a running result", TIMEOUT, |window, _| {
        command_notice_title(window).as_deref() == Some("Cannot close a running result")
    });
    drop(listener);
}
