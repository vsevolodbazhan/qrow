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
            let tab_id = self.tabs[self.active].saved.id;
            let text_revision = editor.read(cx).text_revision();
            self.suppress_auto_completion(tab_id, text_revision);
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
) -> Menu {
    use gpui_kit::component::input::{Copy, Cut, Paste, SelectAll};
    let enabled = !capabilities.is_disabled();
    let editable = capabilities.is_editable();
    Menu {
        name: "SQL Editor".into(),
        disabled: false,
        items: vec![
            MenuItem::action("Go to definition", GoToDefinition)
                .disabled(!(enabled && capabilities.has_definition())),
            MenuItem::action("Show in schema tree", ShowInSchemaTree)
                .disabled(!(enabled && capabilities.has_definition())),
            MenuItem::action("Format", FormatSql).disabled(!editable),
            MenuItem::action("Toggle line comment", ToggleComment).disabled(!editable),
            MenuItem::separator(),
            MenuItem::action("Cut", Cut).disabled(!(editable && capabilities.is_copyable())),
            MenuItem::action("Copy", Copy).disabled(!capabilities.is_copyable()),
            MenuItem::action("Paste", Paste).disabled(!(editable && has_clipboard)),
            MenuItem::separator(),
            MenuItem::action("Select all", SelectAll),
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
            let menu = editor_menu(capabilities, clipboard);
            let entries = entries(&menu);
            assert_eq!(
                entries.iter().map(|(label, _)| *label).collect::<Vec<_>>(),
                [
                    "Go to definition",
                    "Show in schema tree",
                    "Format",
                    "Toggle line comment",
                    "---",
                    "Cut",
                    "Copy",
                    "Paste",
                    "---",
                    "Select all"
                ]
            );
            assert_eq!(entries[2].1, expected[0]);
            assert_eq!(
                [entries[3].1, entries[5].1, entries[6].1, entries[7].1],
                expected
            );
            let MenuItem::Action { action, .. } = &menu.items[2] else {
                unreachable!()
            };
            assert!(action.as_any().is::<crate::ui::FormatSql>());
            let MenuItem::Action { action, .. } = &menu.items[3] else {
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
    fn editor_menu_goes_to_definitions_and_shows_names_in_the_schema_tree() {
        let capabilities = InputContextMenuCapabilities::new().go_to_definition(true);
        let menu = editor_menu(capabilities, false);
        let entries_of = entries(&menu);
        assert_eq!(entries_of[0], ("Go to definition", true));
        assert_eq!(entries_of[1], ("Show in schema tree", true));
        let MenuItem::Action { action, .. } = &menu.items[0] else {
            unreachable!()
        };
        assert!(action.as_any().is::<crate::ui::GoToDefinition>());
        let MenuItem::Action { action, .. } = &menu.items[1] else {
            unreachable!()
        };
        assert!(action.as_any().is::<crate::ui::ShowInSchemaTree>());
        let disabled = editor_menu(capabilities.disabled(true), false);
        assert_eq!(entries(&disabled)[0], ("Go to definition", false));
        assert_eq!(entries(&disabled)[1], ("Show in schema tree", false));
    }
}
