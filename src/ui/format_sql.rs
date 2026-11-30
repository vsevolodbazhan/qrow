use super::*;

impl Qrow {
    pub(super) fn format_sql(
        &mut self,
        _: &FormatSql,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.form.is_some() || self.assistant_covers_workspace(cx) {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let database_type = self.tab_database_type(tab.saved.profile);
        let editor = tab.input.clone();
        let text = editor.read(cx).value().to_string();
        let selected = editor.read(cx).selected_range();
        let range = if selected.is_empty() {
            sql::statement_range_at_for(&text, selected.start, database_type)
        } else {
            Some(selected.clone())
        };
        let Some(range) = range else {
            format_notice(
                "Nothing to format",
                "Move the cursor into a SQL statement or select SQL to format.",
                window,
                cx,
            );
            return;
        };
        let slice = &text[range.clone()];
        let statements = sql::statement_ranges_for(slice, database_type);
        let mut replacement = String::with_capacity(slice.len());
        let mut cursor = 0;
        let mut unsupported = statements.is_empty();
        let mut rejected = false;
        for statement in statements {
            replacement.push_str(&slice[cursor..statement.start]);
            let original = &slice[statement.clone()];
            match sql::format_statement_for(
                original,
                self.settings.sql_style(),
                sql::FormatMode::Manual,
                database_type,
            ) {
                sql::FormatOutcome::Formatted(formatted) => replacement.push_str(&formatted),
                sql::FormatOutcome::Unsupported => {
                    unsupported = true;
                    replacement.push_str(original);
                }
                sql::FormatOutcome::Rejected => {
                    rejected = true;
                    replacement.push_str(original);
                }
                _ => replacement.push_str(original),
            }
            cursor = statement.end;
        }
        replacement.push_str(&slice[cursor..]);
        if replacement != slice {
            let end = range.start + replacement.len();
            let mut formatted = text.clone();
            formatted.replace_range(range.clone(), &replacement);
            // A selection can begin inside a quoted token. Check the surrounding
            // document too, so formatting cannot change a literal or identifier.
            if !sql::same_tokens_for(&text, &formatted, database_type) {
                format_notice(
                    "Could not format SQL",
                    "Some SQL could not be formatted safely.",
                    window,
                    cx,
                );
                return;
            }
            editor.update(cx, |editor, cx| {
                let scroll = editor.scroll_offset();
                editor.replace_all(formatted, window, cx);
                let selection = if selected.is_empty() {
                    range.start..range.start
                } else {
                    range.start..end
                };
                editor.set_selected_range(selection, cx);
                editor.set_scroll_offset(scroll, cx);
            });
        }
        if rejected {
            format_notice(
                "Could not format all SQL",
                "Some SQL could not be formatted safely.",
                window,
                cx,
            );
        } else if unsupported {
            format_notice(
                "Could not format all SQL",
                "Some SQL statements are not supported by the formatter.",
                window,
                cx,
            );
        }
    }
}

fn format_notice(title: &'static str, message: &'static str, window: &mut Window, cx: &mut App) {
    use gpui_kit::component::notification::NotificationType;
    window.push_notification(
        super::toast::notice(
            NotificationType::Warning,
            "format-sql-notice",
            title,
            Some(message.into()),
        )
        .id::<FormatSql>(),
        cx,
    );
}

/// Keep editor commands in the native right-click menu, with clipboard commands below.
pub(super) fn editor_menu(
    capabilities: gpui_kit::base::input::InputContextMenuCapabilities,
    has_clipboard: bool,
    has_dbt: bool,
) -> Menu {
    use gpui_kit::component::input::{Copy, Cut, Paste, SelectAll, ToggleCodeActions};
    let enabled = !capabilities.is_disabled();
    let editable = capabilities.is_editable();
    Menu {
        name: "SQL Editor".into(),
        disabled: false,
        items: vec![
            MenuItem::action("Go to definition", GoToDefinition)
                .disabled(!(enabled && capabilities.has_definition())),
            MenuItem::action("Show dbt details", ShowDbtDetails).disabled(!(enabled && has_dbt)),
            MenuItem::action("Show Code Actions", ToggleCodeActions)
                .disabled(!(editable && capabilities.has_code_actions())),
            MenuItem::action("Format", FormatSql).disabled(!editable),
            MenuItem::action("Toggle line comment", ToggleComment).disabled(!editable),
            MenuItem::separator(),
            MenuItem::action("Cut", Cut).disabled(!(editable && capabilities.is_copyable())),
            MenuItem::action("Copy", Copy).disabled(!capabilities.is_copyable()),
            MenuItem::action("Paste", Paste).disabled(!(editable && has_clipboard)),
            MenuItem::separator(),
            MenuItem::action("Select All", SelectAll),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::editor_menu;
    use gpui_kit::{MenuItem, base::input::InputContextMenuCapabilities};

    #[test]
    fn editor_menu_orders_format_before_clipboard_commands_and_obeys_editability() {
        for (capabilities, clipboard, expected) in [
            (
                InputContextMenuCapabilities::new(),
                false,
                [true, false, false, false],
            ),
            (
                InputContextMenuCapabilities::new().selection(true),
                true,
                [true, true, true, true],
            ),
            (
                InputContextMenuCapabilities::new()
                    .selection(true)
                    .readonly(true),
                true,
                [false, false, true, false],
            ),
            (
                InputContextMenuCapabilities::new().disabled(true),
                true,
                [false, false, false, false],
            ),
        ] {
            let menu = editor_menu(capabilities, clipboard, false);
            let entries = entries(&menu);
            assert_eq!(
                entries.iter().map(|(label, _)| *label).collect::<Vec<_>>(),
                [
                    "Go to definition",
                    "Show dbt details",
                    "Show Code Actions",
                    "Format",
                    "Toggle line comment",
                    "---",
                    "Cut",
                    "Copy",
                    "Paste",
                    "---",
                    "Select All"
                ]
            );
            assert_eq!(entries[3].1, expected[0]);
            assert_eq!(
                [entries[4].1, entries[6].1, entries[7].1, entries[8].1],
                expected
            );
            let MenuItem::Action { action, .. } = &menu.items[3] else {
                unreachable!()
            };
            assert!(action.as_any().is::<crate::ui::FormatSql>());
            let MenuItem::Action { action, .. } = &menu.items[4] else {
                unreachable!()
            };
            assert!(action.as_any().is::<crate::ui::ToggleComment>());
        }
    }

    fn entries(menu: &gpui_kit::Menu) -> Vec<(&str, bool)> {
        menu.items
            .iter()
            .map(|item| match item {
                MenuItem::Action { name, disabled, .. } => (name.as_ref(), !disabled),
                MenuItem::Separator => ("---", false),
                _ => panic!("Unexpected editor menu entry"),
            })
            .collect()
    }

    #[test]
    fn editor_menu_goes_to_definitions_and_shows_dbt_details_of_a_connection_with_dbt() {
        let capabilities = InputContextMenuCapabilities::new().go_to_definition(true);
        for (has_dbt, dbt_enabled) in [(false, false), (true, true)] {
            let menu = editor_menu(capabilities, false, has_dbt);
            let entries = entries(&menu);
            assert_eq!(entries[0], ("Go to definition", true));
            assert_eq!(entries[1], ("Show dbt details", dbt_enabled));
            let MenuItem::Action { action, .. } = &menu.items[0] else {
                unreachable!()
            };
            assert!(action.as_any().is::<crate::ui::GoToDefinition>());
            let MenuItem::Action { action, .. } = &menu.items[1] else {
                unreachable!()
            };
            assert!(action.as_any().is::<crate::ui::ShowDbtDetails>());
        }
        let disabled = editor_menu(capabilities.disabled(true), false, true);
        assert_eq!(entries(&disabled)[1], ("Show dbt details", false));
    }
}
