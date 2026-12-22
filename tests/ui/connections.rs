use crate::support::{
    MemoryCredentials, TestApp, assert_tooltip_header_center, bounds_of, connection_row, label,
    menu_item, offline_profile, present, shows,
};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{InputEvent as _, MouseMoveEvent, TestAppContext, px};
use qrow::{
    model::{SavedTab, Workspace},
    storage::Credentials,
};
use std::time::Duration;

pub(super) fn open_new_connection(app: &TestApp, cx: &mut TestAppContext) {
    app.click(cx, "add-connection");
    app.wait_for(cx, "connection-name");
}

pub(super) fn fill_connection(app: &TestApp, cx: &mut TestAppContext, name: &str) {
    app.fill(cx, "connection-name", name);
    app.fill(cx, "connection-host", "127.0.0.1");
    app.fill(cx, "connection-port", "10009");
    app.fill(cx, "connection-username", "synthetic-user");
    app.scroll_to(cx, "connection-password");
    app.fill(cx, "connection-password", "synthetic-password");
}

fn wait_error(app: &TestApp, cx: &mut TestAppContext, expected: &str) {
    app.wait_until(cx, expected, Duration::from_secs(10), |window, _| {
        label(window, "connection-form-error-accessibility").as_deref() == Some(expected)
    });
}

fn cancel_form(app: &TestApp, cx: &mut TestAppContext) {
    app.click(cx, "cancel-profile");
    app.wait_gone(cx, "save-profile");
}

fn saved_names(app: &TestApp) -> Vec<String> {
    let mut names: Vec<_> = app.saved().profiles.into_iter().map(|p| p.name).collect();
    names.sort();
    names
}

#[gpui_kit::test]
fn connection_save_completes_after_the_settings_window_closes(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    app.dispatch(cx, qrow::ui::OpenSettings);
    app.wait_for(cx, "settings-content");
    // Close without the helper's next main-window frame. Let the poll task
    // run while Settings is still the entity's last rendered window.
    app.update(cx, |window, cx| window.press("secondary-w", cx));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(50));
    cx.run_until_parked();
    app.wait_gone(cx, "settings-content");

    open_new_connection(&app, cx);
    fill_connection(&app, cx, "After Settings");
    app.click(cx, "save-profile");
    app.wait_gone(cx, "save-profile");
    app.wait_until(cx, "saved connection", Duration::from_secs(10), |_, _| {
        saved_names(&app) == ["After Settings"]
    });
}

#[gpui_kit::test]
fn export_transfer_custom_values_validate_and_persist_from_connection_settings(
    cx: &mut TestAppContext,
) {
    use qrow::model::transfer::{IncrementalCollect, TransferPreset};
    let (workspace, credentials) = connections(&["Transfer fixture"]);
    let id = workspace.profiles[0].id;
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.context_menu(cx, connection_row(id));
    app.choose(cx, "popup-menu", "Edit");
    app.connection_page(cx, "Export");
    app.wait_for(cx, "connection-transfer-preset");
    app.select(cx, "connection-transfer-preset", "Custom");
    app.wait_for(cx, "connection-transfer-request");
    app.update(cx, |window, _| {
        assert!(window.find("connection-transfer-request-unit").visible());
        assert!(window.find("connection-transfer-speed-unit").visible());
    });
    app.fill(cx, "connection-transfer-request", "33");
    app.click(cx, "save-profile");
    app.wait_until(
        cx,
        "invalid transfer request",
        Duration::from_secs(5),
        |window, _| {
            label(window, "connection-form-error-accessibility")
                .is_some_and(|error| error.contains("1 to 32"))
        },
    );
    app.fill(cx, "connection-transfer-request", "7");
    app.fill(cx, "connection-transfer-count", "256");
    app.click(cx, "save-profile");
    app.wait_until(
        cx,
        "invalid export count",
        Duration::from_secs(5),
        |window, _| {
            label(window, "connection-form-error-accessibility")
                .is_some_and(|error| error.contains("0 to 255"))
        },
    );
    app.fill(cx, "connection-transfer-speed", "12");
    app.update(cx, |window, cx| {
        window.press("secondary-a", cx);
        // Clicking the blank right side of the full input puts the caret at the end.
        window.click("connection-transfer-speed", cx);
        window.input("3", cx);
        assert_eq!(
            window.find("connection-transfer-speed").value(),
            Some("123")
        );
    });
    app.fill(cx, "connection-transfer-speed", "12345");
    app.update(cx, |window, _| {
        let field = window.find("connection-transfer-speed");
        let unit = window.find("connection-transfer-speed-unit");
        assert!(unit.visible());
        assert!(unit.bounds().left() - field.bounds().left() < window.rem_size() * 7.);
    });
    app.fill(
        cx,
        "connection-transfer-speed",
        "1234567890123456789012345678901234567890",
    );
    app.update(cx, |window, _| {
        assert!(window.find("connection-transfer-speed-unit").visible());
    });
    app.fill(cx, "connection-transfer-speed", "12");
    app.update(cx, |window, _| {
        for (field, unit) in [
            (
                "connection-transfer-request",
                "connection-transfer-request-unit",
            ),
            (
                "connection-transfer-speed",
                "connection-transfer-speed-unit",
            ),
        ] {
            let field = window.find(field);
            let unit = window.find(unit);
            assert!(unit.visible());
            assert!(unit.bounds().left() > field.bounds().left());
            assert!(unit.bounds().left() - field.bounds().left() < window.rem_size() * 4.);
        }
    });
    app.select(cx, "connection-transfer-incremental", "Off");
    app.fill(cx, "connection-transfer-count", "3");
    app.click(cx, "save-profile");
    app.wait_gone(cx, "save-profile");
    app.wait_until(
        cx,
        "saved transfer values",
        Duration::from_secs(5),
        |_, _| app.saved().profiles[0].transfer.preset == TransferPreset::Custom,
    );
    let transfer = &app.saved().profiles[0].transfer;
    assert_eq!(transfer.custom.request_mib, 7);
    assert_eq!(transfer.custom.speed_limit_mb, 12);
    assert_eq!(transfer.custom.incremental_collect, IncrementalCollect::Off);
    assert_eq!(transfer.custom.concurrent_exports, 3);
    app.context_menu(cx, connection_row(id));
    app.choose(cx, "popup-menu", "Edit");
    app.connection_page(cx, "Export");
    app.wait_for(cx, "connection-transfer-request");
    app.update(cx, |window, _| {
        assert_eq!(
            window.find("connection-transfer-request").value(),
            Some("7")
        )
    });
    cancel_form(&app, cx);
}

#[gpui_kit::test]
fn preset_values_keep_readonly_fields_and_preserve_unsaved_custom_values(cx: &mut TestAppContext) {
    for engine in [
        qrow::model::DatabaseType::Kyuubi,
        qrow::model::DatabaseType::Trino,
    ] {
        let mut profile = offline_profile("Preset fields");
        profile.database_type = engine;
        let id = profile.id;
        let app = TestApp::launch(
            cx,
            Workspace {
                profiles: vec![profile],
                ..Default::default()
            },
        );
        app.context_menu(cx, connection_row(id));
        app.choose(cx, "popup-menu", "Edit");
        app.connection_page(cx, "Export");
        app.select(cx, "connection-transfer-preset", "Custom");
        app.fill(cx, "connection-transfer-count", "2");
        if engine == qrow::model::DatabaseType::Kyuubi {
            app.fill(cx, "connection-transfer-request", "7");
            app.fill(cx, "connection-transfer-speed", "12");
            app.select(cx, "connection-transfer-incremental", "Off");
        } else {
            app.select(cx, "connection-transfer-spooling", "Parallel");
        }
        app.select(cx, "connection-transfer-preset", "Conservative");
        app.wait_for(cx, "connection-transfer-count");
        let mut expected = vec![("connection-transfer-count", "1")];
        if engine == qrow::model::DatabaseType::Kyuubi {
            expected.extend([
                ("connection-transfer-incremental", "On"),
                ("connection-transfer-request", "4 MiB"),
                ("connection-transfer-speed", "20 MB/s"),
            ]);
        } else {
            expected.push(("connection-transfer-spooling", "Off"));
        }
        for (field, value) in expected {
            app.click(cx, field);
            app.press(cx, "secondary-a");
            app.update(cx, |window, cx| window.input("must not change", cx));
            app.update(cx, |window, _| {
                assert_eq!(window.find(field).value(), Some(value))
            });
        }
        app.select(cx, "connection-transfer-preset", "Fast");
        app.update(cx, |window, _| {
            assert_eq!(window.find("connection-transfer-count").value(), Some("2"));
            if engine == qrow::model::DatabaseType::Kyuubi {
                assert_eq!(
                    window.find("connection-transfer-request").value(),
                    Some("32 MiB")
                );
            } else {
                assert_eq!(
                    window.find("connection-transfer-spooling").value(),
                    Some("Parallel")
                );
            }
        });
        app.select(cx, "connection-transfer-preset", "Custom");
        app.update(cx, |window, _| {
            assert_eq!(window.find("connection-transfer-count").value(), Some("2"));
            if engine == qrow::model::DatabaseType::Kyuubi {
                assert_eq!(
                    window.find("connection-transfer-request").value(),
                    Some("7")
                );
                assert_eq!(window.find("connection-transfer-speed").value(), Some("12"));
                assert_eq!(
                    window.find("connection-transfer-incremental").value(),
                    Some("Off")
                );
            } else {
                assert_eq!(
                    window.find("connection-transfer-spooling").value(),
                    Some("Parallel")
                );
            }
        });
        cancel_form(&app, cx);
    }
}

#[gpui_kit::test]
fn postgres_export_count_preserves_existing_preset_and_saves_changes(cx: &mut TestAppContext) {
    use qrow::model::{DatabaseType, transfer::TransferPreset};
    let mut profile = offline_profile("Postgres exports");
    profile.database_type = DatabaseType::Postgres;
    profile.transfer.preset = TransferPreset::Fast;
    let original = profile.transfer.clone();
    let id = profile.id;
    let app = TestApp::launch(
        cx,
        Workspace {
            profiles: vec![profile],
            ..Default::default()
        },
    );
    app.context_menu(cx, connection_row(id));
    app.choose(cx, "popup-menu", "Edit");
    app.connection_page(cx, "Export");
    app.update(cx, |window, _| {
        assert!(window.try_find("connection-transfer-preset").is_none());
        assert_eq!(window.find("connection-transfer-count").value(), Some("2"));
    });
    app.click(cx, "save-profile");
    app.wait_gone(cx, "save-profile");
    assert_eq!(
        app.saved().profiles[0]
            .transfer
            .settings()
            .concurrent_exports,
        2
    );
    assert_eq!(app.saved().profiles[0].transfer, original);
    app.context_menu(cx, connection_row(id));
    app.choose(cx, "popup-menu", "Edit");
    app.connection_page(cx, "Export");
    app.fill(cx, "connection-transfer-count", "0");
    app.click(cx, "save-profile");
    app.wait_gone(cx, "save-profile");
    app.wait_until(
        cx,
        "saved Postgres export limit",
        Duration::from_secs(5),
        |_, _| {
            app.saved().profiles[0]
                .transfer
                .settings()
                .concurrent_exports
                == 0
        },
    );
    let mut expected = original.settings();
    expected.concurrent_exports = 0;
    assert_eq!(app.saved().profiles[0].transfer.settings(), expected);
    app.context_menu(cx, connection_row(id));
    app.choose(cx, "popup-menu", "Edit");
    app.connection_page(cx, "Export");
    app.update(cx, |window, _| {
        assert_eq!(window.find("connection-transfer-count").value(), Some("0"));
    });
    cancel_form(&app, cx);
}

#[gpui_kit::test]
fn switching_connection_types_preserves_export_count_edits(cx: &mut TestAppContext) {
    let (workspace, credentials) = connections(&["Switch engines"]);
    let id = workspace.profiles[0].id;
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.context_menu(cx, connection_row(id));
    app.choose(cx, "popup-menu", "Edit");
    app.connection_page(cx, "Export");
    app.select(cx, "connection-transfer-preset", "Fast");
    app.connection_page(cx, "General");
    app.select(cx, "connection-database-type", "Postgres");
    app.connection_page(cx, "Export");
    app.update(cx, |window, _| {
        assert_eq!(window.find("connection-transfer-count").value(), Some("2"))
    });
    app.fill(cx, "connection-transfer-count", "02");
    app.connection_page(cx, "General");
    app.select(cx, "connection-database-type", "Spark (HiveServer2)");
    app.connection_page(cx, "Export");
    app.update(cx, |window, _| {
        assert_eq!(
            window.find("connection-transfer-preset").value(),
            Some("Fast")
        )
    });
    app.connection_page(cx, "General");
    app.select(cx, "connection-database-type", "Postgres");
    app.connection_page(cx, "Export");
    app.fill(cx, "connection-transfer-count", "1");
    app.connection_page(cx, "General");
    app.select(cx, "connection-database-type", "Spark (HiveServer2)");
    app.connection_page(cx, "Export");
    app.update(cx, |window, _| {
        assert_eq!(
            window.find("connection-transfer-preset").value(),
            Some("Custom")
        );
        assert_eq!(window.find("connection-transfer-count").value(), Some("1"));
    });
    app.fill(cx, "connection-transfer-count", "2");
    app.connection_page(cx, "General");
    app.select(cx, "connection-database-type", "Postgres");
    app.connection_page(cx, "Export");
    app.update(cx, |window, _| {
        assert_eq!(window.find("connection-transfer-count").value(), Some("2"))
    });
    cancel_form(&app, cx);
}

#[gpui_kit::test]
fn postgres_and_trino_transfer_forms_show_only_applicable_controls(cx: &mut TestAppContext) {
    for engine in [
        qrow::model::DatabaseType::Postgres,
        qrow::model::DatabaseType::Trino,
    ] {
        let mut profile = offline_profile("Transfer controls");
        profile.database_type = engine;
        let id = profile.id;
        let app = TestApp::launch(
            cx,
            Workspace {
                profiles: vec![profile],
                ..Default::default()
            },
        );
        app.context_menu(cx, connection_row(id));
        app.choose(cx, "popup-menu", "Edit");
        app.connection_page(cx, "Export");
        if engine == qrow::model::DatabaseType::Trino {
            app.select(cx, "connection-transfer-preset", "Custom");
        }
        app.wait_for(cx, "connection-transfer-count");
        app.update(cx, |window, _| {
            assert_eq!(
                window.try_find("connection-transfer-preset").is_some(),
                engine == qrow::model::DatabaseType::Trino
            );
            assert!(window.try_find("connection-transfer-request").is_none());
            assert!(window.try_find("connection-transfer-speed").is_none());
            assert!(window.try_find("connection-transfer-incremental").is_none());
            assert_eq!(
                window.try_find("connection-transfer-spooling").is_some(),
                engine == qrow::model::DatabaseType::Trino
            );
        });
        if engine == qrow::model::DatabaseType::Trino {
            app.select(cx, "connection-transfer-spooling", "Parallel");
            app.click(cx, "save-profile");
            app.wait_gone(cx, "save-profile");
            app.wait_until(cx, "saved spooling mode", Duration::from_secs(5), |_, _| {
                app.saved().profiles[0].transfer.custom.trino_spooling
                    == qrow::model::transfer::TrinoSpooling::Parallel
            });
            app.context_menu(cx, connection_row(id));
            app.choose(cx, "popup-menu", "Edit");
            app.connection_page(cx, "Export");
            app.wait_for(cx, "connection-transfer-spooling");
            app.update(cx, |window, _| {
                assert_eq!(
                    window.find("connection-transfer-spooling").value(),
                    Some("Parallel")
                )
            });
        }
        cancel_form(&app, cx);
    }
}

/// A workspace with these offline connections, one tab each, and a password
/// for each connection.
fn connections(names: &[&str]) -> (Workspace, MemoryCredentials) {
    let credentials = MemoryCredentials::default();
    let profiles: Vec<_> = names.iter().map(|name| offline_profile(name)).collect();
    for profile in &profiles {
        credentials
            .set_password(profile.id, "synthetic-password")
            .unwrap();
    }
    let tabs = profiles
        .iter()
        .map(|p| SavedTab::new(1, Some(p.id)))
        .collect();
    (
        Workspace {
            profiles,
            tabs,
            ..Workspace::default()
        },
        credentials,
    )
}

fn assert_order(app: &TestApp, cx: &mut TestAppContext, expected: &[&str]) {
    app.wait_until(
        cx,
        "the saved connection order",
        Duration::from_secs(10),
        |_, _| {
            app.saved()
                .profiles
                .iter()
                .map(|profile| profile.name.as_str())
                .eq(expected.iter().copied())
        },
    );
    let saved = app.saved();
    app.update(cx, |window, _| {
        let positions: Vec<_> = saved
            .profiles
            .iter()
            .map(|profile| window.find(connection_row(profile.id)).bounds().top())
            .collect();
        assert!(positions.is_sorted_by(|a, b| a < b), "{positions:?}");
    });
}

#[gpui_kit::test]
fn dragging_connections_saves_order_and_keeps_the_active_tab(cx: &mut TestAppContext) {
    let (workspace, credentials) = connections(&["Alpha", "Beta", "Gamma"]);
    let ids: Vec<_> = workspace
        .profiles
        .iter()
        .map(|profile| profile.id)
        .collect();
    let tabs = workspace.tabs.clone();
    let app = TestApp::launch_with(cx, workspace, credentials);
    for (source, target, after, expected) in [
        (ids[2], ids[0], false, ["Gamma", "Alpha", "Beta"]),
        (ids[2], ids[1], true, ["Alpha", "Beta", "Gamma"]),
        (ids[0], ids[1], true, ["Beta", "Alpha", "Gamma"]),
        (ids[2], ids[0], false, ["Beta", "Gamma", "Alpha"]),
    ] {
        app.update(cx, |window, cx| {
            window.drag_to(
                format!("profile-{source}"),
                format!(
                    "connection-drop-{}-{target}",
                    if after { "after" } else { "before" }
                ),
                cx,
            );
        });
        assert_order(&app, cx, &expected);
        assert_eq!(app.saved().tabs, tabs);
        assert_eq!(app.saved().active_tab, 0);
    }
    let restored = TestApp::launch(cx, app.saved());
    assert_order(&restored, cx, &["Beta", "Gamma", "Alpha"]);
    assert_eq!(restored.saved().tabs, tabs);
}

#[gpui_kit::test]
fn connection_drops_on_self_or_outside_the_list_keep_order(cx: &mut TestAppContext) {
    let (workspace, credentials) = connections(&["Alpha", "Beta"]);
    let id = workspace.profiles[0].id;
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.update(cx, |window, cx| {
        window.drag_to(
            format!("profile-{id}"),
            format!("connection-drop-after-{id}"),
            cx,
        )
    });
    assert_order(&app, cx, &["Alpha", "Beta"]);
    app.update(cx, |window, cx| {
        window.drag_to(format!("profile-{id}"), "run", cx)
    });
    assert_order(&app, cx, &["Alpha", "Beta"]);
    app.select_connection(cx, &app.saved().profiles[1]);
    assert_eq!(app.saved().profiles.len(), 2);
}

#[gpui_kit::test]
fn connections_move_by_menu_and_keyboard_with_boundary_guards(cx: &mut TestAppContext) {
    let (workspace, credentials) = connections(&["Alpha", "Beta", "Gamma"]);
    let beta = workspace.profiles[1].id;
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.context_menu(cx, connection_row(beta));
    app.choose(cx, "popup-menu", "Move up");
    app.wait_gone(cx, "popup-menu");
    assert_order(&app, cx, &["Beta", "Alpha", "Gamma"]);
    app.context_menu(cx, connection_row(beta));
    app.choose(cx, "popup-menu", "Move up");
    app.wait_for(cx, "popup-menu");
    app.press(cx, "escape");
    // The disclosure focuses and selects the tree row.
    app.click(
        cx,
        format!(
            "c{separator}{beta}{separator}disclosure",
            separator = '\u{1f}'
        ),
    );
    app.press(cx, "alt-up");
    assert_order(&app, cx, &["Beta", "Alpha", "Gamma"]);
    app.press(cx, "alt-down");
    assert_order(&app, cx, &["Alpha", "Beta", "Gamma"]);
    app.press(cx, "alt-down");
    assert_order(&app, cx, &["Alpha", "Gamma", "Beta"]);
    app.press(cx, "alt-down");
    assert_order(&app, cx, &["Alpha", "Gamma", "Beta"]);
}

#[gpui_kit::test]
fn new_connection_saves_its_password_in_the_injected_store(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    fill_connection(&app, cx, "Synthetic Alpha");
    app.click(cx, "save-profile");

    app.wait_until(
        cx,
        "the saved connection",
        Duration::from_secs(10),
        |_, _| {
            app.saved()
                .profiles
                .iter()
                .any(|profile| profile.name == "Synthetic Alpha")
        },
    );
    let saved = app.saved();
    let profile = saved
        .profiles
        .iter()
        .find(|profile| profile.name == "Synthetic Alpha")
        .unwrap();
    assert_eq!(profile.host, "127.0.0.1");
    assert_eq!(profile.port, 10009);
    assert_eq!(profile.username, "synthetic-user");
    assert_eq!(
        app.credentials.get(profile.id).as_deref(),
        Some("synthetic-password")
    );
    let json = std::fs::read_to_string(app.workspace_path()).unwrap();
    assert!(
        !json.contains("synthetic-password"),
        "The workspace file must not contain the password"
    );
}

#[gpui_kit::test]
fn a_field_error_shows_under_the_description_and_the_field_stays_centered(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    fill_connection(&app, cx, "Synthetic");
    app.fill(cx, "connection-port", "0");
    app.click(cx, "save-profile");
    wait_error(&app, cx, "Port must be a number from 1 to 65535.");
    app.update(cx, |window, _| {
        let field = bounds_of(window, "connection-port");
        let help = bounds_of(window, "setting-help-Port");
        let error = bounds_of(window, "connection-form-error-accessibility");
        // The error is in the label column, under the description.
        assert!(error.right() <= field.left(), "{error:?} {field:?}");
        assert!(error.top() >= help.bottom(), "{error:?} {help:?}");
        // The field is centered on the taller row, not at its top.
        let center = field.center().y;
        assert!(
            center > help.top() && center < error.bottom(),
            "{field:?} {help:?} {error:?}"
        );
    });
    cancel_form(&app, cx);
}

#[gpui_kit::test]
fn a_missing_username_keeps_the_form_open(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    app.fill(cx, "connection-host", "127.0.0.1");
    app.click(cx, "save-profile");
    wait_error(&app, cx, "Enter a username.");
    app.update(cx, |window, _| {
        assert!(window.try_find("connection-username").is_some())
    });
    cancel_form(&app, cx);
    assert!(app.saved().profiles.is_empty());
    assert_eq!(app.credentials.count(), 0);
}

#[gpui_kit::test]
fn connection_names_stay_unique_on_create_and_rename(cx: &mut TestAppContext) {
    let (workspace, credentials) = connections(&["Qrow E2E", "Other"]);
    let other = workspace.profiles[1].id;
    let app = TestApp::launch_with(cx, workspace, credentials);

    // The name check runs before the password reaches the password store.
    open_new_connection(&app, cx);
    fill_connection(&app, cx, "Qrow E2E");
    app.click(cx, "save-profile");
    wait_error(&app, cx, "A connection with this name already exists.");
    cancel_form(&app, cx);
    assert_eq!(app.credentials.count(), 2);

    app.context_menu(cx, connection_row(other));
    app.choose(cx, "popup-menu", "Edit");
    app.wait_for(cx, "connection-name");
    app.fill(cx, "connection-name", "Qrow E2E");
    app.click(cx, "save-profile");
    wait_error(&app, cx, "A connection with this name already exists.");
    cancel_form(&app, cx);
    assert_eq!(saved_names(&app), ["Other", "Qrow E2E"]);
}

#[gpui_kit::test]
fn a_tooltip_in_the_form_closes_with_the_form(cx: &mut TestAppContext) {
    let (workspace, credentials) = connections(&["Qrow E2E"]);
    let profile = workspace.profiles[0].id;
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.context_menu(cx, connection_row(profile));
    app.choose(cx, "popup-menu", "Edit");
    // The shortcut needs the focus in the form.
    app.fill(cx, "connection-name", "Qrow E2E");
    app.update(cx, |window, cx| {
        let position = window.find("save-profile").bounds().center();
        window.dispatch_event(
            MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    });
    cx.executor().advance_clock(Duration::from_millis(800));
    app.wait_for(cx, "tooltip");
    app.update(cx, |window, cx| {
        assert_eq!(
            label(window, "status-tooltip-title").as_deref(),
            Some("Save connection")
        );
        assert_tooltip_header_center(window, cx, "status-tooltip-shortcut");
    });

    // The shortcut closes the form under the pointer, so the Save button
    // never gets a hover-out. The tooltip closes with the form.
    app.press(cx, "secondary-enter");
    app.wait_gone(cx, "save-profile");
    app.settle(cx);
    app.update(cx, |window, _| {
        assert!(window.try_find("tooltip").is_none())
    });
}

#[gpui_kit::test]
fn the_connection_menu_edits_duplicates_and_deletes(cx: &mut TestAppContext) {
    let (workspace, credentials) = connections(&["Qrow E2E"]);
    let original = workspace.profiles[0].id;
    let app = TestApp::launch_with(cx, workspace, credentials);

    app.context_menu(cx, connection_row(original));
    app.update(cx, |window, _| {
        // The connection section, then the schemas section, from top to
        // bottom. Section titles are not items, so they have their own IDs.
        let top = |window: &mut gpui_kit::Window, entry: &str| {
            if let Some(title) = window.try_find(format!("menu-section-{entry}")) {
                return title.bounds().origin.y;
            }
            let index = menu_item(window, "popup-menu", entry)
                .unwrap_or_else(|| panic!("The menu has no {entry}"));
            window
                .within("popup-menu".to_owned())
                .find(index)
                .bounds()
                .origin
                .y
        };
        let order = [
            "Connection",
            "Disconnect",
            "Edit",
            "Duplicate",
            "Copy settings",
            "Delete",
            "Schemas",
            "Refresh metadata",
            "Collapse",
        ]
        .map(|entry| top(window, entry));
        assert!(order.is_sorted_by(|a, b| a < b), "{order:?}");
        // A section title is not a command.
        assert_eq!(
            window.find("menu-section-Connection").label(),
            Some("Connection")
        );
    });
    // A dismissed menu is released; the leak detector fails the test otherwise.
    app.press(cx, "escape");
    app.wait_gone(cx, "popup-menu");

    // With no live session, Disconnect cannot run. Keyboard navigation
    // skips it and reaches Edit, the first enabled command.
    app.context_menu(cx, connection_row(original));
    app.choose(cx, "popup-menu", "Disconnect");
    app.wait_for(cx, "popup-menu");
    app.press(cx, "down");
    app.press(cx, "enter");
    app.wait_for(cx, "connection-name");
    cancel_form(&app, cx);

    app.context_menu(cx, connection_row(original));
    app.choose(cx, "popup-menu", "Edit");
    app.wait_for(cx, "connection-password");
    cancel_form(&app, cx);

    for expected in ["Qrow E2E copy", "Qrow E2E copy 2"] {
        app.context_menu(cx, connection_row(original));
        app.choose(cx, "popup-menu", "Duplicate");
        app.wait_for(cx, "connection-password");
        app.scroll_to(cx, "connection-password");
        app.fill(cx, "connection-password", "copy-password");
        app.click(cx, "save-profile");
        app.wait_gone(cx, "save-profile");
        app.wait_until(cx, expected, Duration::from_secs(10), |_, _| {
            app.saved().profiles.iter().any(|p| p.name == expected)
        });
    }
    let copy = app
        .saved()
        .profiles
        .into_iter()
        .find(|p| p.name == "Qrow E2E copy 2")
        .unwrap();
    assert_eq!(
        app.credentials.get(copy.id).as_deref(),
        Some("copy-password")
    );

    app.context_menu(cx, connection_row(copy.id));
    app.choose(cx, "popup-menu", "Delete");
    app.click(cx, "confirm-delete-connection");
    app.wait_until(
        cx,
        "the deleted connection",
        Duration::from_secs(10),
        |_, _| app.saved().profiles.iter().all(|p| p.id != copy.id),
    );
    app.wait_until(
        cx,
        "the deleted password",
        Duration::from_secs(10),
        |_, _| app.credentials.get(copy.id).is_none(),
    );
    assert_eq!(saved_names(&app), ["Qrow E2E", "Qrow E2E copy"]);
}

#[gpui_kit::test]
fn the_response_timeout_is_validated_and_saved(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    fill_connection(&app, cx, "Slow Engine");
    app.scroll_to(cx, "connection-response-timeout");
    app.update(cx, |window, _| {
        assert_eq!(
            crate::support::value(window, "connection-response-timeout").as_deref(),
            Some("300")
        );
    });
    app.fill(cx, "connection-response-timeout", "5");
    app.click(cx, "save-profile");
    wait_error(
        &app,
        cx,
        "Response timeout must be between 10 and 3600 seconds.",
    );
    app.scroll_to(cx, "connection-response-timeout");
    app.fill(cx, "connection-response-timeout", "600");
    app.click(cx, "save-profile");
    app.wait_gone(cx, "save-profile");
    app.wait_until(cx, "the saved timeout", Duration::from_secs(10), |_, _| {
        app.saved()
            .profiles
            .iter()
            .any(|profile| profile.lifecycle.response_timeout_seconds == 600)
    });
}

#[gpui_kit::test]
fn connection_settings_actions_sit_close_below_the_panel(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    app.update(cx, |window, _| {
        let panel = bounds_of(window, "connection-settings-panel");
        let save = bounds_of(window, "save-profile");
        let gap = save.top() - panel.bottom();
        // The dialog gap alone spaces the actions. An extra padding row
        // doubled it.
        assert!(
            gap > px(0.) && gap < window.rem_size() * 1.5,
            "The actions must sit close below the panel: gap {gap:?}"
        );
    });
}

#[gpui_kit::test]
fn connection_settings_open_on_the_general_page(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    app.connection_page(cx, "dbt");
    app.wait_for(cx, "connection-dbt-manifest");
    app.wait_gone(cx, "connection-name");
    app.click(cx, "cancel-profile");
    app.wait_gone(cx, "save-profile");
    open_new_connection(&app, cx);
    app.update(cx, |window, _| {
        assert!(window.try_find("connection-dbt-manifest").is_none());
    });
}

#[gpui_kit::test]
fn postgres_connection_uses_password_and_saves_its_database_type(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "connection-database-type").as_deref(),
            Some("Connection Type")
        );
        assert_eq!(
            label(window, "setting-help-Connection Type").as_deref(),
            Some("The database engine of the server.")
        );
    });
    app.select(cx, "connection-database-type", "Postgres");
    app.update(cx, |window, _| {
        assert_eq!(
            crate::support::value(window, "connection-name").as_deref(),
            Some("Postgres")
        );
        assert_eq!(
            crate::support::value(window, "connection-port").as_deref(),
            Some("5432")
        );
        assert_eq!(
            crate::support::value(window, "connection-database").as_deref(),
            Some("postgres")
        );
        assert!(window.try_find("connection-authentication").is_none());
        assert!(window.try_find("connection-tls").is_none());
        assert_eq!(
            label(window, "connection-postgres-ssl-mode").as_deref(),
            Some("TLS Mode")
        );
        assert_eq!(
            crate::support::value(window, "connection-postgres-ssl-mode").as_deref(),
            Some("Require TLS")
        );
    });
    fill_connection(&app, cx, "Postgres test");
    app.fill(cx, "connection-port", "5432");
    app.click(cx, "save-profile");
    app.wait_gone(cx, "connection-name");
    app.wait_until(
        cx,
        "the saved Postgres profile",
        Duration::from_secs(10),
        |_, _| !app.saved().profiles.is_empty(),
    );
    assert_eq!(
        app.saved().profiles[0].database_type,
        qrow::model::DatabaseType::Postgres
    );
    assert_eq!(
        app.saved().profiles[0].postgres_ssl_mode,
        Some(qrow::model::PostgresSslMode::Require)
    );
    assert_eq!(
        app.saved().profiles[0].authentication,
        qrow::model::Authentication::Password
    );
}

#[gpui_kit::test]
fn postgres_tls_choices_save_and_keep_legacy_verification(cx: &mut TestAppContext) {
    use qrow::model::{DatabaseType, PostgresSslMode};
    let (mut workspace, credentials) = connections(&["Postgres legacy"]);
    let id = workspace.profiles[0].id;
    workspace.profiles[0].database_type = DatabaseType::Postgres;
    workspace.profiles[0].tls = true;
    let app = TestApp::launch_with(cx, workspace, credentials);
    for (label, mode) in [
        ("Require TLS", PostgresSslMode::Require),
        ("Disabled", PostgresSslMode::Disable),
        ("Verify certificate", PostgresSslMode::VerifyFull),
    ] {
        app.context_menu(cx, connection_row(id));
        app.choose(cx, "popup-menu", "Edit");
        app.wait_for(cx, "connection-name");
        if app.saved().profiles[0].postgres_ssl_mode.is_none() {
            app.update(cx, |window, _| {
                assert_eq!(
                    crate::support::value(window, "connection-postgres-ssl-mode").as_deref(),
                    Some("Verify certificate")
                )
            });
        }
        app.select(cx, "connection-postgres-ssl-mode", label);
        app.click(cx, "save-profile");
        app.wait_gone(cx, "connection-name");
        app.wait_until(
            cx,
            "the saved TLS choice",
            Duration::from_secs(10),
            |_, _| app.saved().profiles[0].postgres_ssl_mode == Some(mode),
        );
        assert_eq!(
            app.saved().profiles[0].tls,
            mode != PostgresSslMode::Disable
        );
    }
    app.context_menu(cx, connection_row(id));
    app.choose(cx, "popup-menu", "Edit");
    app.wait_for(cx, "connection-name");
    app.update(cx, |window, _| {
        assert_eq!(
            crate::support::value(window, "connection-postgres-ssl-mode").as_deref(),
            Some("Verify certificate")
        )
    });
    cancel_form(&app, cx);
}

#[gpui_kit::test]
fn changing_database_type_keeps_custom_connection_fields(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    app.fill(cx, "connection-name", "Custom");
    app.fill(cx, "connection-port", "6543");
    app.scroll_to(cx, "connection-database");
    app.fill(cx, "connection-database", "custom_database");
    app.scroll_to(cx, "connection-database-type");
    app.select(cx, "connection-database-type", "Postgres");
    app.update(cx, |window, _| {
        assert_eq!(
            crate::support::value(window, "connection-name").as_deref(),
            Some("Custom")
        );
        assert_eq!(
            crate::support::value(window, "connection-port").as_deref(),
            Some("6543")
        );
        assert_eq!(
            crate::support::value(window, "connection-database").as_deref(),
            Some("custom_database")
        );
    });
    cancel_form(&app, cx);
}

#[gpui_kit::test]
fn connection_icons_identify_postgres_and_spark(cx: &mut TestAppContext) {
    let (mut workspace, credentials) = connections(&["Spark test", "Postgres test"]);
    workspace.profiles[1].database_type = qrow::model::DatabaseType::Postgres;
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.wait_label(cx, "Spark (HiveServer2) database");
    app.wait_label(cx, "Postgres database");
}

#[gpui_kit::test]
fn connection_help_is_shared_and_does_not_repeat_the_database_type(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    let fields = [
        "Host",
        "Port",
        "Username",
        "Password",
        "Initial Database",
        "Session Parameters",
    ];
    let shared = app.update(cx, |window, _| {
        fields.map(|field| label(window, format!("setting-help-{field}")).unwrap())
    });
    app.select(cx, "connection-database-type", "Postgres");
    app.update(cx, |window, _| {
        for (field, expected) in fields.into_iter().zip(shared) {
            assert_eq!(
                label(window, format!("setting-help-{field}")).as_deref(),
                Some(expected.as_str())
            );
        }
        for help in gpui_kit::base::test_support::snapshots(window)
            .into_iter()
            .filter(|element| {
                element
                    .path()
                    .iter()
                    .any(|id| format!("{id:?}").contains("setting-help-"))
            })
        {
            let text = help.label().unwrap_or_default();
            assert!(
                !["Postgres", "Kyuubi", "HiveServer2", "LDAP"]
                    .iter()
                    .any(|kind| text.contains(kind)),
                "database type leaked into help: {text}"
            );
        }
    });
    app.scroll_to(cx, "connection-response-timeout");
    app.wait_label(cx, "Seconds for setup and cancellation, from 10 to 3600.");
    app.scroll_to(cx, "connection-database-type");
    app.select(cx, "connection-database-type", "Spark (HiveServer2)");
    app.scroll_to(cx, "connection-response-timeout");
    app.wait_label(
        cx,
        "Seconds to wait for a server response, from 10 to 3600.",
    );
    cancel_form(&app, cx);
}

#[gpui_kit::test]
fn trino_connection_saves_catalog_schema_and_optional_password(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    app.select(cx, "connection-database-type", "Trino");
    app.update(cx, |window, _| {
        assert_eq!(
            crate::support::value(window, "connection-name").as_deref(),
            Some("Trino")
        );
        assert_eq!(
            crate::support::value(window, "connection-port").as_deref(),
            Some("8080")
        );
        assert_eq!(
            crate::support::value(window, "connection-database").as_deref(),
            Some("tpch")
        );
        assert_eq!(
            label(window, "connection-database").as_deref(),
            Some("Initial Catalog")
        );
        assert_eq!(
            label(window, "connection-trino-schema").as_deref(),
            Some("Initial Schema")
        );
        assert!(window.try_find("connection-authentication").is_some());
        assert!(window.try_find("connection-postgres-ssl-mode").is_none());
    });
    app.fill(cx, "connection-host", "localhost");
    app.fill(cx, "connection-username", "synthetic-user");
    app.scroll_to(cx, "connection-trino-schema");
    app.fill(cx, "connection-trino-schema", "tiny");
    app.press(cx, "secondary-enter");
    app.wait_gone(cx, "connection-name");
    app.wait_until(
        cx,
        "the saved Trino profile",
        Duration::from_secs(10),
        |_, _| !app.saved().profiles.is_empty(),
    );
    let profile = &app.saved().profiles[0];
    assert_eq!(profile.database_type, qrow::model::DatabaseType::Trino);
    assert_eq!(profile.database, "tpch");
    assert_eq!(profile.trino_schema, "tiny");
    assert_eq!(app.credentials.get(profile.id).as_deref(), Some(""));
    app.context_menu(cx, connection_row(profile.id));
    app.choose(cx, "popup-menu", "Edit");
    app.wait_for(cx, "connection-trino-schema");
    app.update(cx, |window, _| {
        assert_eq!(
            crate::support::value(window, "connection-trino-schema").as_deref(),
            Some("tiny")
        );
    });
    app.scroll_to(cx, "connection-database-type");
    app.select(cx, "connection-database-type", "Postgres");
    app.wait_gone(cx, "connection-trino-schema");
    app.select(cx, "connection-database-type", "Trino");
    app.wait_for(cx, "connection-trino-schema");
    app.press(cx, "escape");
    app.wait_gone(cx, "connection-name");
}

#[gpui_kit::test]
fn a_read_only_connection_blocks_writes_before_it_connects(cx: &mut TestAppContext) {
    let profile = qrow::model::Profile {
        read_only: true,
        ..offline_profile("Production")
    };
    let id = profile.id;
    let mut tab = SavedTab::new(1, Some(id));
    tab.sql = "WITH gone AS (DELETE FROM t RETURNING *) SELECT * FROM gone".into();
    let app = TestApp::launch(
        cx,
        Workspace {
            profiles: vec![profile],
            tabs: vec![tab],
            ..Workspace::default()
        },
    );
    app.click(cx, "sql-editor");
    app.press(cx, "secondary-a");
    app.press(cx, "secondary-enter");
    assert!(
        app.logs(cx)
            .contains("The connection is read-only, and DELETE can change data or settings.")
    );
    // The statement does not open a session.
    assert_eq!(app.credentials.reads(), 0);

    app.hover_labelled(cx, "Production");
    cx.executor().advance_clock(Duration::from_millis(800));
    app.settle(cx);
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "status-tooltip-Access").as_deref(),
            Some("Access: Read-only")
        );
    });
}

#[gpui_kit::test]
fn the_read_only_switch_saves_and_clears_the_setting(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    app.select(cx, "connection-database-type", "Postgres");
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "connection-read-only").as_deref(),
            Some("Read-only")
        );
        assert_eq!(
            label(window, "setting-help-Read-only").as_deref(),
            Some("Runs only SQL that reads data.")
        );
    });
    fill_connection(&app, cx, "Reporting");
    app.fill(cx, "connection-port", "5432");
    app.scroll_to(cx, "connection-read-only");
    app.click(cx, "connection-read-only");
    app.click(cx, "save-profile");
    app.wait_gone(cx, "save-profile");
    app.wait_until(
        cx,
        "the read-only profile",
        Duration::from_secs(10),
        |_, _| app.saved().profiles.first().is_some_and(|p| p.read_only),
    );

    let id = app.saved().profiles[0].id;
    app.context_menu(cx, connection_row(id));
    app.choose(cx, "popup-menu", "Edit");
    app.wait_for(cx, "connection-read-only");
    app.scroll_to(cx, "connection-read-only");
    app.click(cx, "connection-read-only");
    app.click(cx, "save-profile");
    app.wait_gone(cx, "save-profile");
    app.update(cx, |window, _| {
        assert!(window.try_find("mcp-access-removed").is_none());
    });
    app.wait_until(
        cx,
        "the writable profile",
        Duration::from_secs(10),
        |_, _| app.saved().profiles.first().is_some_and(|p| !p.read_only),
    );
}

/// Escape during a save closes the form, but the save goes on.
#[gpui_kit::test]
fn a_new_form_waits_for_the_save_of_a_dismissed_form(cx: &mut TestAppContext) {
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    fill_connection(&app, cx, "First");
    let credentials = app.credentials.clone();
    let held = credentials.saves.lock().unwrap();
    app.click(cx, "save-profile");
    app.press(cx, "escape");
    app.wait_gone(cx, "save-profile");
    app.click(cx, "add-connection");
    assert!(!app.update(cx, |window, _| present(window, &"connection-name".into())));
    let notice = "Wait for the connection to finish saving";
    assert!(app.update(cx, |window, _| shows(window, notice)));
    drop(held);
    app.wait_until(cx, "first connection", Duration::from_secs(10), |_, _| {
        saved_names(&app) == ["First"]
    });
    assert!(!app.update(cx, |window, _| shows(window, notice)));
    open_new_connection(&app, cx);
    fill_connection(&app, cx, "Second");
    app.click(cx, "save-profile");
    app.wait_gone(cx, "save-profile");
    app.wait_until(cx, "second connection", Duration::from_secs(10), |_, _| {
        saved_names(&app) == ["First", "Second"]
    });
}

#[gpui_kit::test]
fn a_failed_save_of_a_dismissed_form_shows_its_error(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;
    let app = TestApp::launch(cx, Workspace::default());
    open_new_connection(&app, cx);
    fill_connection(&app, cx, "Refused");
    let credentials = app.credentials.clone();
    credentials.refuse_saves.store(true, Ordering::SeqCst);
    let held = credentials.saves.lock().unwrap();
    app.click(cx, "save-profile");
    app.press(cx, "escape");
    app.wait_gone(cx, "save-profile");
    drop(held);
    app.wait_until(cx, "the error", Duration::from_secs(10), |window, _| {
        shows(window, "The synthetic password store refuses the save")
    });
    // The form is gone, so a new one can open.
    open_new_connection(&app, cx);
}
