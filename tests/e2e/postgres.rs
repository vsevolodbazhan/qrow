use crate::support::{MemoryCredentials, REVEAL_LABEL, TestApp, cell, connection_row, header};
use gpui_kit::{TestAppContext, test::TestWindowExt};
use qrow::{
    model::{DatabaseType, PostgresSslMode, Profile, SavedTab, Workspace},
    storage::Credentials,
};

fn workspace(sql: &str) -> (Workspace, MemoryCredentials) {
    let fixture = std::env::var("QROW_POSTGRES_FIXTURE").expect("Run with ./qtest run postgres");
    assert!(fixture.starts_with("qrow-e2e-postgres-"));
    let profile = Profile {
        database_type: DatabaseType::Postgres,
        postgres_ssl_mode: Some(PostgresSslMode::Require),
        name: "Postgres".into(),
        host: "127.0.0.1".into(),
        port: std::env::var("QROW_POSTGRES_PORT")
            .unwrap()
            .parse()
            .unwrap(),
        username: "qrow".into(),
        database: "qrow".into(),
        ..Profile::default()
    };
    let credentials = MemoryCredentials::default();
    credentials
        .set_password(profile.id, "qrow-test-password")
        .unwrap();
    let mut tab = SavedTab::new(1, Some(profile.id));
    tab.sql = sql.into();
    (
        Workspace {
            profiles: vec![profile],
            tabs: vec![tab],
            ..Workspace::default()
        },
        credentials,
    )
}

fn save_export(app: &TestApp, cx: &mut TestAppContext, path: &std::path::Path) {
    app.click(cx, "export-save");
    cx.simulate_new_path_selection(|_| Some(path.to_owned()));
    app.wait_gone(cx, "export-save");
    app.wait_until(
        cx,
        "the published export",
        std::time::Duration::from_secs(30),
        |_, _| path.is_file(),
    );
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn command_c_copies_postgres_selection_as_pretty_markdown(cx: &mut TestAppContext) {
    use crate::support::{find_in, pointer_click_with};
    use gpui_kit::{ClipboardItem, Modifiers, MouseButton};
    let (workspace, credentials) =
        workspace("SELECT i AS id, 'row ' || i AS name FROM generate_series(1,2) i");
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_cell(cx, 0, 1, "1");
    app.update(cx, |window, cx| {
        let cell = find_in(window, ("row", 0usize), ("cell", 1usize)).unwrap();
        pointer_click_with(window, &cell, MouseButton::Left, Modifiers::default(), cx);
    });
    app.press(cx, "shift-right");
    app.press(cx, "shift-down");
    cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
    app.press(cx, "secondary-c");
    app.wait_until(
        cx,
        "Markdown selection",
        std::time::Duration::from_secs(10),
        |_, cx| {
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .is_some_and(|text| text.starts_with("| id ") && text.contains("row 2"))
        },
    );
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn copy_as_plain_text_copies_a_date_value(cx: &mut TestAppContext) {
    use crate::support::{find_in, pointer_click_with};
    use gpui_kit::{ClipboardItem, Modifiers, MouseButton};
    let (workspace, credentials) = workspace("SELECT DATE '2026-11-03' AS pdate");
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_cell(cx, 0, 1, "2026-11-03");
    app.update(cx, |window, cx| {
        let cell = find_in(window, ("row", 0usize), ("cell", 1usize)).unwrap();
        pointer_click_with(window, &cell, MouseButton::Right, Modifiers::default(), cx);
    });
    app.wait_for(cx, "popup-menu");
    cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
    app.choose_in_submenu(cx, "Copy as", "Plain text");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("2026-11-03")
    );
    assert_eq!(
        app.saved().settings.copy_format,
        qrow::model::CopyFormat::Markdown
    );
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn menu_copy_commands_use_the_saved_copy_format(cx: &mut TestAppContext) {
    use crate::support::{find_in, pointer_click_with};
    use gpui_kit::{ClipboardItem, Modifiers, MouseButton};
    let (mut workspace, credentials) =
        workspace("SELECT i AS id, 'row ' || i AS name FROM generate_series(1,2) i");
    workspace.settings.copy_format = qrow::model::CopyFormat::PlainText;
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_cell(cx, 1, 2, "row 2");
    let menu_copy = |cx: &mut TestAppContext, command: &str| {
        app.update(cx, |window, cx| {
            let cell = find_in(window, ("row", 1usize), ("cell", 2usize)).unwrap();
            pointer_click_with(window, &cell, MouseButton::Right, Modifiers::default(), cx);
        });
        app.wait_for(cx, "popup-menu");
        cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
        app.choose(cx, "popup-menu", command);
        app.wait_until(cx, command, std::time::Duration::from_secs(10), |_, cx| {
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .is_some_and(|text| text != "before")
        });
        cx.read_from_clipboard().and_then(|item| item.text())
    };
    assert_eq!(menu_copy(cx, "Copy cell").as_deref(), Some("row 2"));
    assert_eq!(menu_copy(cx, "Copy row").as_deref(), Some("2\trow 2"));
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn postgres_export_uses_direct_concurrency_setting(cx: &mut TestAppContext) {
    let (workspace, credentials) = workspace("SELECT i AS value FROM generate_series(1,1001) i");
    let id = workspace.profiles[0].id;
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.context_menu(cx, connection_row(id));
    app.choose(cx, "popup-menu", "Edit");
    app.connection_page(cx, "Export");
    app.update(cx, |window, _| {
        assert!(window.try_find("connection-transfer-preset").is_none());
    });
    app.fill(cx, "connection-transfer-count", "0");
    app.click(cx, "save-profile");
    app.wait_gone(cx, "save-profile");
    app.wait_until(
        cx,
        "saved Postgres export limit",
        std::time::Duration::from_secs(5),
        |_, _| {
            app.saved().profiles[0]
                .transfer
                .settings()
                .concurrent_exports
                == 0
        },
    );
    app.click(cx, "run");
    app.wait_status(cx, "Preview: More rows available");
    app.click(cx, "export-results");
    app.update(cx, |window, _| {
        assert!(window.try_find("export-transfer-preset").is_none());
    });
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("postgres.csv");
    save_export(&app, cx, &output);
    app.wait_for(cx, "export-complete-detail");
    app.update(cx, |window, _| {
        assert_eq!(
            window
                .within("export-complete-notice")
                .find("export-notification-filename")
                .label(),
            Some("postgres.csv")
        );
        assert_eq!(
            window.find("export-complete-detail").label(),
            Some("Exported 1001 rows")
        );
        assert!(window.find("reveal-export").visible());
    });
    assert_eq!(
        csv::Reader::from_path(output).unwrap().records().count(),
        1001
    );
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn run_export_keeps_temp_tables_uncommitted_rows_and_exact_values(cx: &mut TestAppContext) {
    let (mut workspace, credentials) = workspace("SELECT 1");
    workspace.profiles[0]
        .parameters
        .insert("DateStyle".into(), "SQL, DMY".into());
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.run_complete(cx, "CREATE TEMP TABLE qrow_export_state AS SELECT i, 123456789012345.12345::numeric(20,5) AS amount FROM generate_series(1,100123) i");
    app.run_complete(cx, "BEGIN");
    app.run_complete(
        cx,
        "INSERT INTO qrow_export_state VALUES (999999, -0.00001)",
    );
    app.type_sql(
        cx,
        "SELECT i, amount, DATE '2026-10-09' AS day FROM qrow_export_state ORDER BY i",
    );
    app.run_export(cx);
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("all.csv");
    save_export(&app, cx, &output);
    let mut count = 0;
    for (index, row) in csv::Reader::from_path(&output)
        .unwrap()
        .records()
        .enumerate()
    {
        let row = row.unwrap();
        assert_eq!(
            &row[0],
            if index == 100123 {
                "999999".into()
            } else {
                (index + 1).to_string()
            }
        );
        assert_eq!(
            &row[1],
            if index == 100123 {
                "-0.00001"
            } else {
                "123456789012345.12345"
            }
        );
        assert_eq!(&row[2], "09/10/2026");
        count += 1;
    }
    assert_eq!(count, 100124);
    app.wait_status(cx, "Preview: Export download complete");
    app.wait_cell(cx, 0, 1, "1");
    app.update(cx, |window, _| {
        assert_eq!(window.find("result-loaded").label(), Some("100,000 loaded"))
    });
    assert_eq!(app.logs(cx).matches("Submitted query:").count(), 4);
    assert_eq!(app.logs(cx).matches("Connected to").count(), 1);
    // All rows reuses the completed spool and its captured DateStyle.
    app.click(cx, "export-results");
    app.select(cx, "export-format", "Parquet");
    app.update(cx, |window, _| {
        assert!(window.try_find("export-session-date-style").is_none());
    });
    app.wait_for(cx, "export-date-style-warning");
    let replay = directory.path().join("replay.parquet");
    save_export(&app, cx, &replay);
    use parquet::{
        file::reader::{FileReader, SerializedFileReader},
        record::RowAccessor,
    };
    let reader = SerializedFileReader::new(std::fs::File::open(replay).unwrap()).unwrap();
    assert_eq!(reader.metadata().file_metadata().num_rows(), 100124);
    let row = reader.get_row_iter(None).unwrap().next().unwrap().unwrap();
    assert_eq!(row.get_string(2).unwrap(), "09/10/2026");
    assert_eq!(app.logs(cx).matches("Submitted query:").count(), 4);
    app.run_complete(cx, "ROLLBACK");
    app.run_complete(cx, "SELECT count(*) AS value FROM qrow_export_state");
    app.wait_cell(cx, 0, 1, "100123");
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn run_export_exceeds_the_preview_byte_limit(cx: &mut TestAppContext) {
    let (workspace, credentials) =
        workspace("SELECT i, repeat('x',80000) AS wide FROM generate_series(1,2000) i");
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.run_export(cx);
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("wide.csv");
    save_export(&app, cx, &output);
    let mut count = 0;
    for (index, row) in csv::Reader::from_path(output)
        .unwrap()
        .records()
        .enumerate()
    {
        let row = row.unwrap();
        assert_eq!(&row[0], (index + 1).to_string());
        assert_eq!(row[1].len(), 80000);
        count += 1;
    }
    assert_eq!(count, 2000);
    app.wait_status(cx, "Preview: Export download complete");
    app.update(cx, |window, _| {
        let loaded = window.find("result-loaded").label().unwrap().to_owned();
        let rows: usize = loaded.strip_suffix(" loaded").unwrap().parse().unwrap();
        assert!(rows > 0 && rows < 1000, "{loaded}");
    });
    assert_eq!(app.logs(cx).matches("Submitted query:").count(), 1);
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn run_again_uses_result_sql_after_disconnect_without_session_warning(cx: &mut TestAppContext) {
    let sql = "SELECT i AS value FROM generate_series(1,2001) i";
    let (workspace, credentials) = workspace(sql);
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_status(cx, "Preview: More rows available");
    app.type_sql(cx, "SELECT 987654 AS must_not_run");
    app.click(cx, "disconnect");
    app.wait_status(cx, "Disconnected");
    app.click(cx, "export-results");
    app.update(cx, |window, _| {
        assert!(window.try_find("export-session-warning").is_none());
    });
    app.select_json(cx, "Lines");
    let text = super::export::copy_query(cx, &app);
    assert_eq!(text.lines().count(), 2001);
    for (index, line) in text.lines().enumerate() {
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(line).unwrap()["value"],
            index + 1
        );
    }
    assert_eq!(app.logs(cx).matches("Submitted query:").count(), 2);
    assert!(!app.logs(cx).contains("987654"));
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn completed_spool_retry_survives_new_sql_and_tab_close(cx: &mut TestAppContext) {
    let (workspace, credentials) =
        workspace("SELECT i AS value, '未知😀' AS text FROM generate_series(1,2001) i");
    let app = TestApp::launch_with(cx, workspace, credentials);
    let directory = tempfile::tempdir().unwrap();
    let blocked = directory.path().join("blocked.csv");
    std::fs::create_dir(&blocked).unwrap();
    app.run_export(cx);
    app.click(cx, "export-save");
    cx.simulate_new_path_selection(|_| Some(blocked.clone()));
    app.wait_gone(cx, "export-save");
    app.wait_label(cx, "Retry…");
    app.wait_status(cx, "Preview: Export download complete");
    app.run_complete(cx, "SELECT 43 AS value");
    app.wait_cell(cx, 0, 1, "43");
    let closed = app.saved().tabs[0].id;
    app.click(cx, format!("close-tab-{closed}"));
    app.wait_until(
        cx,
        "the originating tab to close",
        std::time::Duration::from_secs(5),
        |_, _| !app.saved().tabs.iter().any(|tab| tab.id == closed),
    );
    let reads = app.credentials.reads();
    app.click_labelled(cx, "Retry…");
    app.select_json(cx, "Lines");
    let retry = directory.path().join("retry.jsonl");
    save_export(&app, cx, &retry);
    let text = std::fs::read_to_string(retry).unwrap();
    assert_eq!(text.lines().count(), 2001);
    for (index, line) in text.lines().enumerate() {
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(row["value"], index + 1);
        assert_eq!(row["text"], "未知😀");
    }
    assert_eq!(app.credentials.reads(), reads);
    assert!(!app.logs(cx).contains("Submitted query:"));
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn empty_export_writes_a_header_and_a_statement_without_results_preserves_output(
    cx: &mut TestAppContext,
) {
    let (workspace, credentials) = workspace("SELECT 1 AS empty WHERE false");
    let app = TestApp::launch_with(cx, workspace, credentials);
    let directory = tempfile::tempdir().unwrap();
    let empty = directory.path().join("empty.csv");
    app.run_export(cx);
    save_export(&app, cx, &empty);
    assert_eq!(std::fs::read_to_string(empty).unwrap(), "empty\r\n");
    app.wait_status(cx, "Preview: Export download complete");
    app.type_sql(cx, "CREATE TEMP TABLE qrow_no_export (i int)");
    app.run_export(cx);
    let output = directory.path().join("preserved.csv");
    std::fs::write(&output, "previous output").unwrap();
    app.click(cx, "export-save");
    cx.simulate_new_path_selection(|_| Some(output.clone()));
    app.wait_gone(cx, "export-save");
    app.wait_label(cx, "preserved.csv");
    // The toast keeps the raw error out. Retry… opens the dialog with it.
    app.wait_label(cx, "Select Retry… to see the error.");
    app.click_labelled(cx, "Retry…");
    app.wait_label(
        cx,
        "The statement completed without a result set. No export file was written.",
    );
    app.press(cx, "escape");
    app.wait_gone(cx, "export-save");
    assert_eq!(std::fs::read_to_string(output).unwrap(), "previous output");
    app.run_complete(cx, "SELECT count(*) AS value FROM qrow_no_export");
    app.wait_cell(cx, 0, 1, "0");
    assert_eq!(app.logs(cx).matches("Submitted query:").count(), 3);
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn csv_export_preserves_postgres_decimal_text_and_nulls(cx: &mut TestAppContext) {
    let (workspace, credentials) = workspace(
        "SELECT 'a,b' AS value, NULL::text AS absent, ''::text AS empty, 12345678901234567890.12345::numeric AS amount UNION ALL SELECT 'NULL', 'NULL', E'\\\\N', -0.01::numeric",
    );
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_status(cx, "Complete");
    app.click(cx, "export-results");
    app.select(cx, "export-null", "NULL");
    let text = super::export::copy_query(cx, &app);
    super::export::assert_reader_rows(
        &text,
        "NULL",
        serde_json::json!([
            ["a,b", null, "", "12345678901234567890.12345"],
            ["NULL", "NULL", "\\N", "-0.01"]
        ]),
    );
    assert_eq!(app.logs(cx).matches("Submitted query:").count(), 1);
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn markdown_json_export_normalizes_real_postgres_values(cx: &mut TestAppContext) {
    let (workspace, credentials) = workspace(
        "SELECT 'a|b' AS text, NULL::text AS absent, ''::text AS empty, 123.45::numeric AS amount, 9223372036854775807::bigint AS id, TRUE AS ok, decode('005cff','hex') AS bytes, '[\n1,\r\n2\n]'::json AS items, DATE '2026-10-09' AS day, TIMESTAMP '2026-10-09 01:02:03.123456' AS moment",
    );
    let app = TestApp::launch_with(cx, workspace, credentials);
    super::export::assert_markdown_json(cx, &app);
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn query_results_page_and_recover_after_a_sql_error(cx: &mut TestAppContext) {
    let (workspace, credentials) = workspace("SELECT i AS value FROM generate_series(1,1001) i");
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.wait_label(cx, "Postgres database");
    app.context_menu(cx, connection_row(app.saved().profiles[0].id));
    app.choose(cx, "popup-menu", "Edit");
    app.wait_label(cx, "Connection Type");
    app.wait_label(cx, "TLS Mode");
    app.wait_label(cx, "The database account used to connect.");
    app.click(cx, "cancel-profile");
    app.wait_gone(cx, "connection-name");
    app.click(cx, "run");
    app.wait_status(cx, "Preview: More rows available");
    app.update(cx, |window, _| {
        assert_eq!(header(window, 1).as_deref(), Some("value"));
        assert_eq!(cell(window, 0, 1).as_deref(), Some("1"));
    });
    app.click(cx, "next-page");
    app.wait_cell(cx, 0, 1, "1001");
    app.run_sql(cx, "SELECT missing_column");
    app.wait_status(cx, "Error: Query failed");
    app.run_complete(
        cx,
        "SELECT ssl AS value FROM pg_stat_ssl WHERE pid = pg_backend_pid()",
    );
    app.wait_cell(cx, 0, 1, "t");
    app.run_complete(cx, "SELECT $$a;b$$ AS value");
    app.wait_cell(cx, 0, 1, "a;b");
    app.click(cx, "disconnect");
    app.wait_status(cx, "Disconnected");
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn result_widths_fit_the_first_rows_and_stay_fixed_on_fetch(cx: &mut TestAppContext) {
    let (workspace, credentials) = workspace(
        "SELECT i AS id, CASE WHEN i = 1001 THEN repeat('w', 100) ELSE 'Singapore Airlines' END AS name \
         FROM generate_series(1, 1001) i",
    );
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_status(cx, "Preview: More rows available");
    let widths = |cx: &mut TestAppContext| {
        app.update(cx, |window, _| {
            [1usize, 2].map(|i| window.find(("col-header", i)).bounds().size.width)
        })
    };
    let original = widths(cx);
    assert!(original[0] < original[1]);
    app.click(cx, "next-page");
    app.wait_cell(cx, 0, 1, "1001");
    assert_eq!(widths(cx), original);
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn a_statement_without_a_result_set_shows_the_rows_it_changed(cx: &mut TestAppContext) {
    let (workspace, credentials) = workspace("CREATE TEMP TABLE row_count (id int)");
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_status(cx, "Complete");
    app.wait_label(cx, "Statement completed without a result set");
    app.run_complete(cx, "INSERT INTO row_count SELECT generate_series(1, 50000)");
    app.wait_label(cx, "50,000 rows affected");
    app.run_complete(cx, "DELETE FROM row_count WHERE id = 1");
    app.wait_label(cx, "1 row affected");
    let logs = app.logs(cx);
    assert!(logs.contains("Query finished on the server: 50,000 rows affected"));
    assert!(logs.contains("Query finished on the server: 1 row affected"));
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn cancel_a_query_and_reuse_its_tab(cx: &mut TestAppContext) {
    let (workspace, credentials) = workspace("SELECT pg_sleep(30)");
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_status(cx, "Executing");
    app.click(cx, "cancel");
    app.wait_status(cx, "Cancelled");
    app.run_complete(cx, "SELECT 42 AS value");
    app.wait_cell(cx, 0, 1, "42");
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn the_first_page_is_visible_while_the_server_tail_is_blocked(cx: &mut TestAppContext) {
    use qrow::connector::{Connector, Secret, postgres::PostgresConnector, wait_for_completion};
    let key = (uuid::Uuid::new_v4().as_u128() as u64) & i64::MAX as u64;
    let sql =
        format!("SELECT i AS value, pg_temp.export_tail(i, {key}) FROM generate_series(1, 1001) i");
    let (workspace, credentials) = workspace(&sql);
    let mut observer = PostgresConnector::default()
        .connect(
            &workspace.profiles[0],
            Secret::password("qrow-test-password"),
        )
        .unwrap();
    observer
        .execute(&format!("SELECT pg_advisory_lock({key})"))
        .unwrap();
    wait_for_completion(&mut *observer, None).unwrap();
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.run_complete(cx, "CREATE FUNCTION pg_temp.export_tail(i int, key bigint) RETURNS bool LANGUAGE plpgsql AS $$ BEGIN IF i = 1001 THEN RAISE NOTICE 'flush first page'; PERFORM pg_advisory_lock(key); END IF; RETURN true; END $$");
    app.run_sql(cx, &sql);
    app.wait_cell(cx, 0, 1, "1");
    app.update(cx, |window, _| {
        assert!(window.try_find("cancel").is_some());
        assert!(window.try_find("run").is_none());
    });
    observer
        .execute(&format!("SELECT pg_advisory_unlock({key})"))
        .unwrap();
    wait_for_completion(&mut *observer, None).unwrap();
    app.wait_status(cx, "Preview: More rows available");
    app.click(cx, "next-page");
    app.wait_cell(cx, 0, 1, "1001");
    app.wait_status(cx, "Complete");
    assert_eq!(app.logs(cx).matches("Submitted query:").count(), 2);
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn parquet_non_iso_dates_remain_text_and_keep_the_session_setting(cx: &mut TestAppContext) {
    use parquet::{
        file::reader::{FileReader, SerializedFileReader},
        record::RowAccessor,
    };
    let (mut workspace, credentials) = workspace(
        "SELECT DATE '2026-10-09' AS day, TIMESTAMP '2026-10-09 01:02:03.123456' AS moment",
    );
    workspace.profiles[0]
        .parameters
        .insert("DateStyle".into(), "SQL, DMY".into());
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_status(cx, "Complete");
    app.wait_cell(cx, 0, 1, "09/10/2026");
    app.click(cx, "export-results");
    app.select(cx, "export-format", "Parquet");
    app.wait_label(
        cx,
        "The result uses a non-ISO DateStyle. Dates and timestamps remain text.",
    );
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("dates.parquet");
    app.click(cx, "export-save");
    cx.simulate_new_path_selection(|_| Some(path.clone()));
    app.wait_gone(cx, "export-save");
    let reader = SerializedFileReader::new(std::fs::File::open(&path).unwrap()).unwrap();
    let row = reader.get_row_iter(None).unwrap().next().unwrap().unwrap();
    assert_eq!(row.get_string(0).unwrap(), "09/10/2026");
    assert_eq!(row.get_string(1).unwrap(), "09/10/2026 01:02:03.123456");
    assert_eq!(app.logs(cx).matches("Submitted query:").count(), 1);
    app.run_complete(cx, "SELECT current_setting('DateStyle') AS style");
    app.wait_cell(cx, 0, 1, "SQL, DMY");
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn format_sql_preserves_dialect_literals_and_undo(cx: &mut TestAppContext) {
    let sql = r#"select $body$日本語😀; select$body$ as "Mixed Case""#;
    let (workspace, credentials) = workspace(sql);
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "sql-editor");
    app.press(cx, "secondary-a");
    app.press(cx, "alt-secondary-l");
    app.wait_until(
        cx,
        "formatted SQL",
        std::time::Duration::from_secs(10),
        |_, _| app.saved().tabs[0].sql.starts_with("SELECT"),
    );
    app.press(cx, "secondary-enter");
    app.wait_status(cx, "Complete");
    app.wait_cell(cx, 0, 1, "日本語😀; select");
    app.click(cx, "sql-editor");
    app.press(cx, "secondary-z");
    app.wait_until(
        cx,
        "format undo",
        std::time::Duration::from_secs(10),
        |_, _| app.saved().tabs[0].sql == sql,
    );
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn imported_sql_file_runs_and_saves_as_a_query_tab(cx: &mut TestAppContext) {
    let (workspace, credentials) = workspace("SELECT 1");
    let app = TestApp::launch_with(cx, workspace, credentials);
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("imported.sql");
    let output = directory.path().join("saved.sql");
    let sql = "SELECT 42 AS imported_value";
    std::fs::write(&input, sql).unwrap();
    app.press(cx, "secondary-o");
    cx.simulate_path_prompt_response(|_| Some(vec![input]));
    app.wait_until(
        cx,
        "imported tab",
        std::time::Duration::from_secs(10),
        |_, _| {
            app.saved()
                .tabs
                .iter()
                .any(|tab| tab.title == "imported" && tab.sql == sql)
        },
    );
    app.press(cx, "secondary-enter");
    app.wait_status(cx, "Complete");
    app.wait_cell(cx, 0, 1, "42");
    app.press(cx, "secondary-shift-s");
    cx.simulate_new_path_selection(|_| Some(output.clone()));
    app.wait_until(
        cx,
        "saved SQL",
        std::time::Duration::from_secs(10),
        |_, _| std::fs::read_to_string(&output).ok().as_deref() == Some(sql),
    );
    app.wait_for(cx, "sql-file-saved-detail");
    app.update(cx, |window, _| {
        assert_eq!(
            window.find("sql-file-saved-filename").label(),
            Some("saved.sql")
        );
        assert_eq!(window.find("reveal-sql-file").label(), Some(REVEAL_LABEL));
        assert!(window.find("reveal-sql-file").visible());
    });
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn logged_query_actions_remain_inside_code_after_execution(cx: &mut TestAppContext) {
    use crate::support::{bounds_of, elements};
    let sql = format!(
        "SELECT\n'{}' AS value\nFROM\n(\nSELECT 1\n) AS source",
        "東京".repeat(300)
    );
    let (workspace, credentials) = workspace(&sql);
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_status(cx, "Complete");
    app.click(cx, "output-panel-tab");
    app.update(cx, |window, _| {
        let block = bounds_of(window, "sql");
        let text = bounds_of(window, "sql-text");
        for name in ["output-copy-query", "output-expand"] {
            let button = elements(window).into_iter().find(|element| {
                element.path().iter().any(|id| matches!(id, gpui_kit::ElementId::NamedInteger(id, _) if id.as_ref() == name))
            }).expect("query action").bounds();
            assert!(button.top() >= block.top() && button.bottom() <= block.bottom());
            assert!(button.right() <= block.right() && button.left() >= text.right());
        }
    });
    app.click_labelled(cx, "Copy query");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(sql)
    );
    app.click_labelled(cx, "Expand query");
    app.wait_until(
        cx,
        "expanded SQL",
        std::time::Duration::from_secs(10),
        |window, _| crate::support::labelled(window, "Collapse query").is_some(),
    );
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn selected_transaction_statements_run_sequentially_and_keep_select_results(
    cx: &mut TestAppContext,
) {
    let sql = concat!(
        "BEGIN;\n",
        "CREATE TEMP TABLE qrow_seq_tx (id int, label text) ON COMMIT DROP;\n",
        "INSERT INTO qrow_seq_tx VALUES (1, 'first;row'), (2, '日本語😀');\n",
        "SELECT id, label FROM qrow_seq_tx ORDER BY id;\n",
        "COMMIT;",
    );
    let (workspace, credentials) = workspace(sql);
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "sql-editor");
    app.press(cx, "secondary-a");
    app.press(cx, "secondary-enter");
    app.wait_status(cx, "Complete");
    app.wait_cell(cx, 0, 2, "first;row");
    app.wait_cell(cx, 1, 2, "日本語😀");
    app.click(cx, "copy-result-query");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("SELECT id, label FROM qrow_seq_tx ORDER BY id;".into())
    );
    let logs = app.logs(cx);
    assert!(logs.contains("Submitted statement 1 of 5:\nBEGIN;"));
    assert!(logs.contains("Submitted statement 5 of 5:\nCOMMIT;"));
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn a_read_only_connection_reads_blocks_writes_and_keeps_its_session(cx: &mut TestAppContext) {
    let (mut workspace, credentials) =
        workspace("SELECT current_setting('default_transaction_read_only') AS value");
    workspace.profiles[0].read_only = true;
    let id = workspace.profiles[0].id;
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.click(cx, "run");
    app.wait_cell(cx, 0, 1, "on");
    app.run_complete(cx, "SELECT date'2026-11-01'::text AS value");
    app.wait_cell(cx, 0, 1, "2026-11-01");
    app.run_complete(cx, "SELECT pg_backend_pid()::text AS value");
    let pid = app.update(cx, |window, _| cell(window, 0, 1)).unwrap();

    app.run_sql(cx, "CREATE TEMP TABLE scratch (a int)");
    assert!(
        app.logs(cx)
            .contains("The connection is read-only. Qrow cannot confirm that CREATE")
    );
    // The blocked statement keeps the session of the tab.
    app.run_complete(cx, "SELECT pg_backend_pid()::text AS value");
    app.wait_cell(cx, 0, 1, &pid);

    let mut client = crate::support::mcp::Client::enable(&app, cx, id);
    app.context_menu(cx, connection_row(id));
    app.choose(cx, "popup-menu", "Edit");
    app.wait_for(cx, "connection-read-only");
    app.scroll_to(cx, "connection-read-only");
    app.click(cx, "connection-read-only");
    app.click(cx, "save-profile");
    app.wait_gone(cx, "save-profile");
    app.wait_for(cx, "mcp-access-removed");
    let listed = client
        .tool(&app, cx, "connection_list", serde_json::json!({}))
        .unwrap();
    assert_eq!(listed["connections"], serde_json::json!([]));
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn autocomplete_on_pause_completes_live_postgres_schema_table_and_keyword(cx: &mut TestAppContext) {
    let schema = format!("qrow_pause_{}", uuid::Uuid::new_v4().simple());
    let (mut workspace, credentials) = workspace("");
    workspace.settings.editor_autocomplete_on_pause = true;
    workspace.profiles[0].catalog.include = vec![schema.clone()];
    workspace.profiles[0].catalog.refresh = qrow::model::CatalogRefresh::Manual;
    let profile_id = workspace.profiles[0].id;
    let app = TestApp::launch_with(cx, workspace, credentials);

    app.run_complete(cx, &format!("CREATE SCHEMA {schema}"));
    app.run_complete(
        cx,
        &format!("CREATE TABLE {schema}.flights (flight_id INT, fare INT)"),
    );
    app.run_complete(
        cx,
        &format!("INSERT INTO {schema}.flights VALUES (42, 100)"),
    );

    // Cache metadata for the new schema and table via the tree.
    app.toggle_connection(cx, profile_id);
    app.wait_until(
        cx,
        "the schema in the tree",
        std::time::Duration::from_secs(15),
        |window, _| crate::support::labelled(window, &schema).is_some(),
    );
    app.click_labelled(cx, &schema);
    app.wait_until(
        cx,
        "the table in the tree",
        std::time::Duration::from_secs(15),
        |window, _| crate::support::labelled(window, "flights").is_some(),
    );

    // Pause after a partial schema name opens completion and inserts the schema.
    let prefix = &schema[..10];
    app.type_sql(cx, &format!("SELECT * FROM {prefix}"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(850));
    app.wait_for(cx, "sql-completion");
    app.press(cx, "enter");
    app.wait_gone(cx, "sql-completion");

    // Pause after a dot opens the cached table and inserts it.
    app.update(cx, |window, cx| window.input(".", cx));
    app.settle(cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(450));
    app.wait_for(cx, "sql-completion");
    app.press(cx, "enter");
    app.wait_gone(cx, "sql-completion");

    // Pause after " or" suggests ORDER BY; run the completed query.
    app.update(cx, |window, cx| window.input(" or", cx));
    app.settle(cx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(850));
    app.wait_for(cx, "sql-completion");
    app.press(cx, "enter");
    app.wait_gone(cx, "sql-completion");
    app.update(cx, |window, cx| window.input(" 1", cx));
    app.settle(cx);
    app.click(cx, "run");
    app.wait_cell(cx, 0, 1, "42");
    app.wait_cell(cx, 0, 2, "100");
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn mcp_reads_a_catalog_that_qrow_never_loaded(cx: &mut TestAppContext) {
    use crate::support::mcp::Client;
    use serde_json::json;
    let schema = format!("qrow_mcp_{}", uuid::Uuid::new_v4().simple());
    let (mut workspace, credentials) = workspace("");
    workspace.profiles[0].catalog.include = vec![schema.clone()];
    workspace.profiles[0].catalog.refresh = qrow::model::CatalogRefresh::Manual;
    let id = workspace.profiles[0].id;
    let app = TestApp::launch_with(cx, workspace, credentials);
    app.run_complete(cx, &format!("CREATE SCHEMA {schema}"));
    app.run_complete(
        cx,
        &format!(
            "CREATE TABLE {schema}.flights AS SELECT n % 3 AS fare, 'a' || n AS code, \
             n % 2 = 0 AS direct, NULL::uuid AS missing, ARRAY[n] AS legs, \
             now() + n * interval '1 day' AS leaves_at FROM (SELECT generate_series(1, 1500) AS n) s"
        ),
    );
    // After the restart, no tab has a session.
    let app = app.relaunch(cx);
    let mut client = Client::enable(&app, cx, id);
    let table = client
        .tool(
            &app,
            cx,
            "catalog_describe_relation",
            json!({"connection_id":id,"schema":schema,"relation":"flights"}),
        )
        .unwrap();
    assert_eq!(table["columns"][0]["name"], "fare");
    let tables = client
        .tool(
            &app,
            cx,
            "catalog_list_relations",
            json!({"connection_id":id,"schema":schema}),
        )
        .unwrap();
    assert_eq!(tables["relations"][0]["name"], "flights");
    let mut profile = |arguments: serde_json::Value| {
        client
            .tool(&app, cx, "catalog_profile_relation", arguments)
            .unwrap()
    };
    let sample = profile(json!({"connection_id":id,"schema":schema,"relation":"flights"}));
    assert_eq!(
        (&sample["rows"], &sample["complete"]),
        (&json!(1000), &json!(false))
    );
    assert_eq!(sample["columns"][0]["distinct"], 3);
    assert_eq!(sample["columns"][0]["top_values"][0]["value"], "1");
    let scan = profile(
        json!({"connection_id":id,"schema":schema,"relation":"flights",
        "columns":["fare", "code", "direct", "missing", "legs", "leaves_at"],
        "full_scan":true,"filter":"fare > 0 -- all fares"}),
    );
    assert_eq!(
        (&scan["rows"], &scan["complete"]),
        (&json!(1000), &json!(true))
    );
    let columns = &scan["columns"];
    assert_eq!(
        columns[0],
        json!({"name":"fare","data_type":"integer","nulls":0,"distinct":2,"min":"1","max":"2","top_values":[]})
    );
    assert_eq!(columns[1]["distinct"], 1000);
    assert_eq!(
        (&columns[2]["distinct"], &columns[2]["min"]),
        (&json!(2), &json!(null))
    );
    assert_eq!(
        (&columns[3]["nulls"], &columns[3]["distinct"]),
        (&json!(1000), &json!(0))
    );
    assert_eq!(
        (&columns[4]["nulls"], &columns[4]["distinct"]),
        (&json!(0), &json!(null))
    );
    assert!(columns[5]["min"].is_string());
}

#[gpui_kit::test]
#[ignore = "needs the server fixture: ./qtest run postgres"]
fn mcp_enforces_read_only_on_a_writable_postgres_profile(cx: &mut TestAppContext) {
    use crate::support::mcp::Client;
    use serde_json::json;
    let (workspace, credentials) = workspace("SELECT 1");
    let id = workspace.profiles[0].id;
    assert!(!workspace.profiles[0].read_only);
    let app = TestApp::launch_with(cx, workspace, credentials);
    let mut client = Client::enable(&app, cx, id);
    let sql = "SELECT current_setting('transaction_read_only') AS mode";
    let result = client
        .tool(&app, cx, "query_run", json!({"connection_id":id,"sql":sql}))
        .unwrap();
    assert_eq!(result["rows"], json!([["on"]]));
    let sql = r"SELECT 'a_b' LIKE 'a\_b' AS copy, length('\')";
    let result = client
        .tool(&app, cx, "query_run", json!({"connection_id":id,"sql":sql}))
        .unwrap();
    assert_eq!(result["rows"], json!([["t", "1"]]));
    let sql = "SELECT relnam FROM pg_class";
    let error = client
        .tool(&app, cx, "query_run", json!({"connection_id":id,"sql":sql}))
        .unwrap_err();
    assert!(
        error.starts_with(
            "Query failed: 42703: column \"relnam\" does not exist\nAt character 8 of the SQL.\n\
             Hint: Perhaps you meant to reference the column \"pg_class.relname\""
        ),
        "{error}"
    );
    let sql = "SELECT pg_sleep(30)";
    let error = client
        .tool(
            &app,
            cx,
            "query_run",
            json!({"connection_id":id,"sql":sql,"timeout_seconds":2}),
        )
        .unwrap_err();
    assert!(error.contains("finish the query"), "{error}");
    assert!(!app.saved().profiles[0].read_only);
}
