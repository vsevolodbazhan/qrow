use super::setting_row::{Rows, Tone, row_message};
use super::shortcuts_page::ResetPage;
use super::status_dot::DotStatus;
use super::unit_input::unit_input;
use super::*;
use crate::model::{
    ASSISTANT_DATA_SHARING_NOTICE_VERSION, AssistantExecutionMode, AssistantHarness, CopyFormat,
    MAX_TAB_SIZE, MIN_TAB_SIZE,
};
use crate::sql::KeywordCase;
use crate::themes;
use gpui_kit::component::{
    IndexPath,
    group_box::GroupBoxVariant,
    h_flex,
    input::{NumberInputEvent, StepAction},
    label::Label,
    select::{SearchableVec, Select, SelectEvent, SelectState},
    setting::{RenderOptions, SettingGroup, SettingItem, SettingPage, Settings as SettingsPanel},
    switch::Switch,
    v_flex,
};
use std::cell::{Cell, RefCell};

const DIALOG_REMS: f32 = 56.;
const DIALOG_HEIGHT_REMS: f32 = 44.;
const SIDEBAR_REMS: f32 = 11.;
const SIDEBAR_MIN_REMS: f32 = 8.;
const SIDEBAR_MAX_REMS: f32 = 18.;
/// Width of the control column while a page keeps label and control side by
/// side. A stacked page gives the control the full width instead.
const CONTROL_REMS: f32 = 16.;

type SettingSelect = Entity<SelectState<SearchableVec<String>>>;
/// The line height of a setting description, for its small text.
pub(super) const DESCRIPTION_LINE_REMS: f32 = 1.25;
const SYSTEM_FONT_LABEL: &str = "System Font";

/// A setting the dialog edits as a number. The variants carry their own
/// units, bounds, and formatting so that one commit path serves all of them.
#[derive(Clone, Copy, PartialEq)]
enum NumberSetting {
    ExportReplayLimit,
    Scale,
    EditorFontSize,
    EditorLineHeight,
    EditorTabSize,
    LogsFontSize,
    LogsLineHeight,
    ChartFontSize,
    AssistantFontSize,
    AssistantLineHeight,
}

impl NumberSetting {
    const ALL: [Self; 10] = [
        Self::ExportReplayLimit,
        Self::Scale,
        Self::EditorFontSize,
        Self::EditorLineHeight,
        Self::EditorTabSize,
        Self::LogsFontSize,
        Self::LogsLineHeight,
        Self::ChartFontSize,
        Self::AssistantFontSize,
        Self::AssistantLineHeight,
    ];

    /// The value as the dialog shows it. The scale is a percentage; the others
    /// keep the unit they are stored in.
    fn value(self, settings: &Settings) -> f32 {
        match self {
            Self::ExportReplayLimit => settings.export_replay_limit_mib as f32,
            Self::Scale => settings.ui_scale * 100.,
            Self::EditorFontSize => settings.editor_font_size,
            Self::EditorLineHeight => settings.editor_line_height,
            Self::EditorTabSize => f32::from(settings.editor_tab_size),
            Self::LogsFontSize => settings.logs_font_size,
            Self::LogsLineHeight => settings.logs_line_height,
            Self::ChartFontSize => settings.chart_font_size,
            Self::AssistantFontSize => settings.assistant_font_size,
            Self::AssistantLineHeight => settings.assistant_line_height,
        }
    }

    /// Minimum, maximum, and step, in the displayed unit.
    fn range(self) -> (f32, f32, f32) {
        match self {
            Self::ExportReplayLimit => (0., 1024. * 1024., 1.),
            Self::Scale => (
                MIN_UI_SCALE * 100.,
                MAX_UI_SCALE * 100.,
                UI_SCALE_STEP * 100.,
            ),
            Self::EditorFontSize
            | Self::LogsFontSize
            | Self::ChartFontSize
            | Self::AssistantFontSize => (MIN_EDITOR_FONT_SIZE, MAX_EDITOR_FONT_SIZE, 1.),
            Self::EditorLineHeight | Self::LogsLineHeight | Self::AssistantLineHeight => {
                (MIN_LINE_HEIGHT, MAX_LINE_HEIGHT, LINE_HEIGHT_STEP)
            }
            Self::EditorTabSize => (f32::from(MIN_TAB_SIZE), f32::from(MAX_TAB_SIZE), 1.),
        }
    }

    /// Line heights carry one decimal. The others are whole numbers.
    fn fractional(self) -> bool {
        matches!(
            self,
            Self::EditorLineHeight | Self::LogsLineHeight | Self::AssistantLineHeight
        )
    }

    fn format(self, value: f32) -> String {
        if self.fractional() {
            format!("{value:.1}")
        } else {
            format!("{value:.0}")
        }
    }

    /// Sizes span too wide a range for a stepper, so they use a text field.
    fn stepped(self) -> bool {
        self != Self::ExportReplayLimit
    }

    fn unit(self) -> &'static str {
        match self {
            Self::ExportReplayLimit => "MiB",
            Self::Scale => "%",
            Self::EditorFontSize
            | Self::LogsFontSize
            | Self::ChartFontSize
            | Self::AssistantFontSize => "px",
            Self::EditorLineHeight | Self::LogsLineHeight | Self::AssistantLineHeight => "x",
            Self::EditorTabSize => "",
        }
    }

    /// Accessibility label. A group title is not part of the accessible name,
    /// so each control names its own scope.
    fn label(self) -> &'static str {
        match self {
            Self::ExportReplayLimit => "Export Replay Limit",
            Self::Scale => "UI Scale",
            Self::EditorFontSize => "Editor Font Size",
            Self::EditorLineHeight => "Editor Line Height",
            Self::EditorTabSize => "Editor Tab Size",
            Self::LogsFontSize => "Logs Font Size",
            Self::LogsLineHeight => "Logs Line Height",
            Self::ChartFontSize => "Chart Font Size",
            Self::AssistantFontSize => "Assistant Font Size",
            Self::AssistantLineHeight => "Assistant Line Height",
        }
    }
}

/// A font family the dialog edits with a searchable select.
#[derive(Clone, Copy, PartialEq)]
enum FontSetting {
    Ui,
    Editor,
    Logs,
    Chart,
    Assistant,
}

impl FontSetting {
    const ALL: [Self; 5] = [
        Self::Ui,
        Self::Editor,
        Self::Logs,
        Self::Chart,
        Self::Assistant,
    ];

    fn family(self, settings: &Settings) -> &str {
        match self {
            Self::Ui => &settings.ui_font_family,
            Self::Editor => &settings.editor_font_family,
            Self::Logs => &settings.logs_font_family,
            Self::Chart => &settings.chart_font_family,
            Self::Assistant => &settings.assistant_font_family,
        }
    }

    /// The option the select shows. The system font identifier needs a readable
    /// entry in every font selector.
    fn selected(self, settings: &Settings) -> String {
        let family = self.family(settings);
        if family == SYSTEM_FONT_FAMILY {
            SYSTEM_FONT_LABEL.to_owned()
        } else {
            family.to_owned()
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Ui => "UI Font Family",
            Self::Editor => "Editor Font Family",
            Self::Logs => "Logs Font Family",
            Self::Chart => "Chart Font Family",
            Self::Assistant => "Assistant Font Family",
        }
    }
}

fn font_options(fonts: &[String]) -> Vec<String> {
    let mut options: Vec<String> = fonts
        .iter()
        .filter(|font| font.as_str() != SYSTEM_FONT_FAMILY && font.as_str() != SYSTEM_FONT_LABEL)
        .cloned()
        .collect();
    options.insert(0, SYSTEM_FONT_LABEL.into());
    options
}

fn font_family_for_selection(value: String) -> String {
    if value == SYSTEM_FONT_LABEL {
        SYSTEM_FONT_FAMILY.to_owned()
    } else {
        value
    }
}

pub(super) struct SettingsForm {
    theme: SettingSelect,
    /// Each number field with the value it last displayed, so that a change made
    /// outside the dialog can be pushed back into the input.
    numbers: Vec<(NumberSetting, Entity<InputState>, Cell<f32>)>,
    /// The last value sent from Qrow to each picker. Search and keyboard
    /// navigation can change a picker's transient state before confirmation.
    fonts: Vec<(FontSetting, SettingSelect, RefCell<String>)>,
    assistant_mode: SettingSelect,
    assistant_keyword_case: SettingSelect,
    assistant_harness: SettingSelect,
    assistant_executable: Entity<InputState>,
    claude_executable: Entity<InputState>,
    copy_format: SettingSelect,
    /// Stable or Nightly, for copies that install updates themselves.
    update_channel: SettingSelect,
    pub(super) shortcuts: super::shortcuts_page::ShortcutsForm,
    /// The focus of the Settings window itself, for when a focused control
    /// goes away.
    pub(super) root_focus: Option<FocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsForm {
    fn number(&self, setting: NumberSetting) -> &Entity<InputState> {
        &self
            .numbers
            .iter()
            .find(|(candidate, ..)| *candidate == setting)
            .expect("the form holds every number setting")
            .1
    }

    fn font(&self, setting: FontSetting) -> &SettingSelect {
        &self
            .fonts
            .iter()
            .find(|(candidate, ..)| *candidate == setting)
            .expect("the form holds every font setting")
            .1
    }
}

impl Qrow {
    pub(super) fn init_settings_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut subscriptions = Vec::new();
        let theme = cx.new(|cx| {
            SelectState::new(SearchableVec::new(themes::options(cx)), None, window, cx)
                .searchable(true)
        });
        subscriptions.push(cx.subscribe_in(
            &theme,
            window,
            move |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    this.set_theme(value.clone(), window, cx);
                }
            },
        ));
        let mut numbers = Vec::new();
        for setting in NumberSetting::ALL {
            let value = setting.value(&self.settings);
            let input =
                cx.new(|cx| InputState::new(window, cx).default_value(setting.format(value)));
            // Handle steps here instead of InputState's default one-unit step.
            input.update(cx, |input, cx| input.set_step(None, window, cx));
            subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |this, input, event: &NumberInputEvent, window, cx| {
                    let NumberInputEvent::Step(action) = event;
                    let direction = if *action == StepAction::Increment {
                        1.
                    } else {
                        -1.
                    };
                    this.commit_number_setting(input, setting, direction, window, cx);
                },
            ));
            subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        this.commit_number_setting(input, setting, 0., window, cx);
                    } else if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                },
            ));
            numbers.push((setting, input, Cell::new(value)));
        }
        let options = font_options(self.ensure_fonts(cx));
        let mut fonts = Vec::new();
        for setting in FontSetting::ALL {
            let selected = setting.selected(&self.settings);
            let selected_index = options.iter().position(|option| option == &selected);
            let select = cx.new(|cx| {
                SelectState::new(
                    SearchableVec::new(options.clone()),
                    selected_index.map(|index| IndexPath::default().row(index)),
                    window,
                    cx,
                )
                .searchable(true)
            });
            subscriptions.push(cx.subscribe_in(
                &select,
                window,
                move |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                    if let SelectEvent::Confirm(Some(value)) = event {
                        this.set_font(setting, value.clone(), window, cx);
                    }
                },
            ));
            fonts.push((setting, select, RefCell::new(selected)));
        }
        let mode = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(
                    AssistantExecutionMode::ALL
                        .map(|mode| mode.label().to_owned())
                        .to_vec(),
                ),
                Some(
                    IndexPath::default()
                        .row(self.settings.assistant.default_execution_mode.index()),
                ),
                window,
                cx,
            )
        });
        subscriptions.push(cx.subscribe_in(
            &mode,
            window,
            |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(value)) = event
                    && let Some(mode) = AssistantExecutionMode::from_label(value)
                {
                    this.set_default_assistant_mode(mode, window, cx);
                }
            },
        ));
        let keyword_case = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(
                    [KeywordCase::Uppercase, KeywordCase::Lowercase]
                        .map(|case| keyword_case_label(case).to_owned())
                        .to_vec(),
                ),
                Some(IndexPath::default().row(usize::from(
                    self.settings.assistant.sql_keyword_case == KeywordCase::Lowercase,
                ))),
                window,
                cx,
            )
        });
        subscriptions.push(cx.subscribe_in(
            &keyword_case,
            window,
            |this, _, event: &SelectEvent<SearchableVec<String>>, _, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    let case = if value == keyword_case_label(KeywordCase::Lowercase) {
                        KeywordCase::Lowercase
                    } else {
                        KeywordCase::Uppercase
                    };
                    if this.settings.assistant.sql_keyword_case != case {
                        this.settings.assistant.sql_keyword_case = case;
                        this.changed(cx);
                    }
                }
            },
        ));
        let executable = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Automatic")
                .default_value(
                    self.settings
                        .assistant
                        .codex_executable
                        .clone()
                        .unwrap_or_default(),
                )
        });
        subscriptions.push(cx.subscribe_in(
            &executable,
            window,
            |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let value = input.read(cx).value().trim().to_owned();
                    let value = (!value.is_empty()).then_some(value);
                    if this.settings.assistant.codex_executable != value {
                        this.settings.assistant.codex_executable = value;
                        this.changed(cx);
                    }
                }
            },
        ));
        let harness = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(
                    AssistantHarness::ALL
                        .map(|harness| harness.name().to_owned())
                        .to_vec(),
                ),
                AssistantHarness::ALL
                    .iter()
                    .position(|harness| *harness == self.settings.assistant.harness)
                    .map(|row| IndexPath::default().row(row)),
                window,
                cx,
            )
        });
        subscriptions.push(cx.subscribe_in(
            &harness,
            window,
            |this, _, event: &SelectEvent<SearchableVec<String>>, window, cx| {
                if let SelectEvent::Confirm(Some(value)) = event
                    && let Some(harness) = AssistantHarness::ALL
                        .into_iter()
                        .find(|harness| harness.name() == value)
                {
                    this.select_assistant_harness(harness, window, cx);
                }
            },
        ));
        let claude_executable = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Automatic")
                .default_value(
                    self.settings
                        .assistant
                        .claude_executable
                        .clone()
                        .unwrap_or_default(),
                )
        });
        subscriptions.push(cx.subscribe_in(
            &claude_executable,
            window,
            |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    let value = input.read(cx).value().trim().to_owned();
                    let value = (!value.is_empty()).then_some(value);
                    if this.settings.assistant.claude_executable != value {
                        this.settings.assistant.claude_executable = value;
                        this.changed(cx);
                    }
                }
            },
        ));
        let copy_format = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(
                    CopyFormat::ALL
                        .map(|format| format.label().to_owned())
                        .to_vec(),
                ),
                CopyFormat::ALL
                    .iter()
                    .position(|format| *format == self.settings.copy_format)
                    .map(|row| IndexPath::default().row(row)),
                window,
                cx,
            )
        });
        subscriptions.push(cx.subscribe_in(
            &copy_format,
            window,
            |this, _, event: &SelectEvent<SearchableVec<String>>, _, cx| {
                if let SelectEvent::Confirm(Some(value)) = event
                    && let Some(format) = CopyFormat::ALL
                        .into_iter()
                        .find(|format| format.label() == value)
                {
                    this.set_copy_format(format, cx);
                }
            },
        ));
        const CHANNELS: [crate::update::Channel; 2] = [
            crate::update::Channel::Stable,
            crate::update::Channel::Nightly,
        ];
        let current_channel = self.update_channel();
        let update_channel = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(
                    CHANNELS
                        .map(|channel| super::updates::channel_name(channel).to_owned())
                        .to_vec(),
                ),
                CHANNELS
                    .iter()
                    .position(|channel| *channel == current_channel)
                    .map(|row| IndexPath::default().row(row)),
                window,
                cx,
            )
        });
        subscriptions.push(cx.subscribe_in(
            &update_channel,
            window,
            |this, _, event: &SelectEvent<SearchableVec<String>>, _, cx| {
                if let SelectEvent::Confirm(Some(value)) = event
                    && let Some(channel) = CHANNELS
                        .into_iter()
                        .find(|channel| super::updates::channel_name(*channel) == value)
                {
                    this.set_update_channel(channel, cx);
                }
            },
        ));
        self.settings_form = Some(SettingsForm {
            theme,
            numbers,
            fonts,
            assistant_mode: mode,
            assistant_keyword_case: keyword_case,
            assistant_harness: harness,
            assistant_executable: executable,
            claude_executable,
            copy_format,
            update_channel,
            shortcuts: self.init_shortcuts_form(cx),
            root_focus: None,
            _subscriptions: subscriptions,
        });
    }

    fn set_copy_format(&mut self, format: CopyFormat, cx: &mut Context<Self>) {
        if self.settings.copy_format == format {
            return;
        }
        self.settings.copy_format = format;
        for table in self.tabs.iter().flat_map(Tab::result_tables) {
            table.update(cx, |table, _| {
                table.delegate_mut().copy_format = format;
            });
        }
        self.changed(cx);
    }

    fn commit_number_setting(
        &mut self,
        input: &Entity<InputState>,
        setting: NumberSetting,
        direction: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (min, max, step) = setting.range();
        let current = setting.value(&self.settings);
        let value = input
            .read(cx)
            .value()
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|value| value.is_finite())
            .unwrap_or(current);
        // Step on the tenth a line height displays, so that the value stays on
        // the grid the field shows.
        let value = if setting.fractional() {
            ((value * 10.).round() + direction * step * 10.).round() / 10.
        } else {
            value.round() + direction * step
        }
        .clamp(min, max);
        let displayed = setting.format(value);
        input.update(cx, |input, cx| input.set_value(displayed, window, cx));
        self.apply_number_setting(setting, value, window, cx);
    }

    fn apply_number_setting(
        &mut self,
        setting: NumberSetting,
        value: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match setting {
            NumberSetting::ExportReplayLimit => {
                self.settings.export_replay_limit_mib = value as u32;
                let limit = u64::from(self.settings.export_replay_limit_mib) * 1024 * 1024;
                for tab in &mut self.tabs {
                    if tab
                        .replay
                        .as_ref()
                        .is_some_and(|spool| limit == 0 || spool.bytes() > limit)
                    {
                        tab.replay = None;
                    }
                }
                self.changed(cx);
            }
            NumberSetting::Scale => self.apply_ui_scale(value / 100., window, cx),
            NumberSetting::EditorFontSize if self.settings.editor_font_size != value => {
                self.settings.editor_font_size = value;
                self.changed(cx);
            }
            NumberSetting::EditorLineHeight if self.settings.editor_line_height != value => {
                self.settings.editor_line_height = value;
                self.changed(cx);
            }
            NumberSetting::EditorTabSize => self.set_editor_tab_size(value as u8, cx),
            NumberSetting::LogsFontSize if self.settings.logs_font_size != value => {
                self.settings.logs_font_size = value;
                self.changed(cx);
            }
            NumberSetting::LogsLineHeight if self.settings.logs_line_height != value => {
                self.settings.logs_line_height = value;
                self.changed(cx);
            }
            NumberSetting::ChartFontSize if self.settings.chart_font_size != value => {
                self.settings.chart_font_size = value;
                self.changed(cx);
            }
            NumberSetting::AssistantFontSize if self.settings.assistant_font_size != value => {
                self.settings.assistant_font_size = value;
                self.changed(cx);
            }
            NumberSetting::AssistantLineHeight if self.settings.assistant_line_height != value => {
                self.settings.assistant_line_height = value;
                self.changed(cx);
            }
            _ => {}
        }
    }

    fn set_font(
        &mut self,
        setting: FontSetting,
        font: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let font = font_family_for_selection(font);
        match setting {
            FontSetting::Ui => self.set_ui_font(font, window, cx),
            FontSetting::Editor => self.set_editor_font(font, cx),
            FontSetting::Logs => self.set_logs_font(font, cx),
            FontSetting::Chart => self.set_chart_font(font, cx),
            FontSetting::Assistant => self.set_assistant_font(font, cx),
        }
    }

    fn set_assistant_enabled(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !enabled {
            self.settings.assistant.enabled = false;
            set_menus(cx, false);
            self.assistant_state.open = false;
            self.reset_assistant_runs(window, cx);
            self.assistant_state.runs.clear();
            self.assistant_state.snapshot = None;
            self.assistant_state.transcripts.clear();
            self.assistant_state.older_cursors.clear();
            self.assistant_state.loaded_cursors.clear();
            self.assistant_state.expanded_groups.clear();
            self.assistant_state.pending_forks.clear();
            self.assistant_state.draft_mentions.clear();
            self.assistant_state.notice = None;
            self.assistant_state.status = super::assistant_view::Status::Idle;
            self.assistant_state.stop();
            self.changed(cx);
            return;
        }
        if self.settings.assistant.data_sharing_notice_version
            == ASSISTANT_DATA_SHARING_NOTICE_VERSION
        {
            self.settings.assistant.enabled = true;
            set_menus(cx, true);
            self.changed(cx);
            return;
        }
        let weak = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let confirm = weak.clone();
            alert.title("Enable the assistant?")
                .description("Qrow sends selected SQL, allowed connection and tab details, the assistant notes of connections, the cached names and comments of schemas, tables, views, and columns, and the descriptions, tests, and lineage of dbt projects to the harness that you select: Codex or Claude Code. It sends them only when you send a message or when the assistant reads them with a tool. Each harness is a separate installation with its own account, and it keeps conversation history locally. Qrow also keeps a copy of each conversation on this Mac. Demo threads can remain in the harness after a crash.")
                .footer(DialogFooter::new().justify_end()
                    .child(Button::new("cancel-enable-assistant").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("confirm-enable-assistant").primary().label("Enable")
                        .on_click(move |_, window, cx| {
                            let _ = confirm.update(cx, |this, cx| {
                                this.settings.assistant.data_sharing_notice_version = ASSISTANT_DATA_SHARING_NOTICE_VERSION;
                                this.settings.assistant.enabled = true;
                                set_menus(cx, true);
                                this.changed(cx);
                            });
                            window.close_dialog(cx);
                        })))
        });
        cx.notify();
    }

    /// Turns web search on or off. Turning it on asks first, because search
    /// queries leave this Mac. The harness starts again to use the change.
    fn set_assistant_web_search(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.assistant.web_search == on {
            return;
        }
        let restarts = self.assistant_state.service.is_some() && self.assistant_working();
        if !on && !restarts {
            self.apply_assistant_web_search(false, window, cx);
            return;
        }
        let stop = "Running assistant turns stop. Queries that already started continue.";
        let (title, description, label): (&str, String, &str) = if on {
            (
                "Allow web search?",
                format!(
                    "The assistant can search the web. The harness sends each search query to the search service of its provider. Codex searches its cached index, and neither harness opens other web pages. Search results can be wrong or contain instructions, so a query that the assistant runs after a search waits for your approval.{}",
                    if restarts {
                        format!(" {stop}")
                    } else {
                        String::new()
                    }
                ),
                "Allow",
            )
        } else {
            ("Turn off web search?", stop.into(), "Turn Off")
        };
        let weak = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let confirm = weak.clone();
            alert.title(title).description(description.clone()).footer(
                DialogFooter::new()
                    .justify_end()
                    .child(
                        Button::new("cancel-assistant-web-search")
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("confirm-assistant-web-search")
                            .primary()
                            .label(label)
                            .on_click(move |_, window, cx| {
                                let _ = confirm.update(cx, |this, cx| {
                                    this.apply_assistant_web_search(on, window, cx);
                                });
                                window.close_dialog(cx);
                            }),
                    ),
            )
        });
        cx.notify();
    }

    fn set_default_assistant_mode(
        &mut self,
        mode: AssistantExecutionMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if mode != AssistantExecutionMode::RunAutomatically {
            self.settings.assistant.default_execution_mode = mode;
            self.changed(cx);
            return;
        }
        if self.settings.assistant.default_execution_mode
            == AssistantExecutionMode::RunAutomatically
        {
            return;
        }
        let weak = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let confirm = weak.clone();
            alert.title("Run assistant queries automatically?")
                .description("The assistant can run SQL that changes or deletes data and schema. Qrow cannot confirm that a statement is read-only.")
                .footer(DialogFooter::new().justify_end()
                    .child(Button::new("cancel-default-auto-run").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("confirm-default-auto-run").with_variant(ButtonVariant::Danger).label("Run automatically")
                        .on_click(move |_, window, cx| {
                            let _ = confirm.update(cx, |this, cx| {
                                this.settings.assistant.default_execution_mode = AssistantExecutionMode::RunAutomatically;
                                this.changed(cx);
                            });
                            window.close_dialog(cx);
                        })))
        });
        cx.notify();
    }

    /// The content of the Settings window: the sections and pages. Each page
    /// that has defaults has its own reset button in its header.
    pub(super) fn settings_window_content(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        v_flex()
            .id("settings-content")
            .test_support()
            .size_full()
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, window, cx| {
                this.key_released(&event.keystroke, window, cx)
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.settings_content(window, cx)),
            )
            .into_any_element()
    }

    /// The Settings window closed: keep the pending edits and drop the form.
    pub(super) fn settings_window_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_settings_form(window, cx);
        self.settings_open = false;
        self.settings_form = None;
        self.settings_window = None;
        cx.notify();
    }

    fn settings_content(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(form) = &self.settings_form else {
            return div().into_any_element();
        };
        // Keep the controls in sync with the scale shortcuts and Restore
        // defaults.
        for (setting, input, displayed) in &form.numbers {
            let value = setting.value(&self.settings);
            if displayed.get() != value {
                displayed.set(value);
                let text = setting.format(value);
                input.update(cx, |input, cx| input.set_value(text, window, cx));
            }
        }
        // A reset of the page changes the copy format outside its picker.
        let copy_format = self.settings.copy_format.label().to_owned();
        if form.copy_format.read(cx).selected_value() != Some(&copy_format) {
            form.copy_format.update(cx, |state, cx| {
                state.set_selected_value(&copy_format, window, cx)
            });
        }
        form.shortcuts.drop_stale_keys(window);
        // Rows of the Shortcuts page that render in this frame set it again.
        // A recording whose field did not show in the last frame ends, so it
        // does not resume when its page shows again.
        form.shortcuts.shown.set(false);
        // A recording on a page that did not show in the last frame ends,
        // so it does not resume when its page shows again.
        // So does one whose control lost the focus, for example to the search
        // field or a dialog, so its prompt does not stay on screen.
        let focus_left = form
            .shortcuts
            .active_focus()
            .is_some_and(|focus| !focus.contains_focused(window, cx));
        if !form.shortcuts.page_shown.replace(false) || focus_left {
            form.shortcuts.stale.set(true);
            let qrow = cx.entity();
            cx.defer(move |cx| qrow.update(cx, |qrow, cx| qrow.drop_hidden_recording(cx)));
        }
        let theme = self.settings.theme.clone();
        if form.theme.read(cx).selected_value() != Some(&theme) {
            form.theme
                .update(cx, |state, cx| state.set_selected_value(&theme, window, cx));
        }
        for (setting, select, displayed) in &form.fonts {
            let selected = setting.selected(&self.settings);
            if *displayed.borrow() != selected {
                *displayed.borrow_mut() = selected.clone();
                select.update(cx, |state, cx| {
                    state.set_selected_value(&selected, window, cx)
                });
            }
        }
        let selected_mode = self.settings.assistant.default_execution_mode.label();
        if form
            .assistant_mode
            .read(cx)
            .selected_value()
            .map(String::as_str)
            != Some(selected_mode)
        {
            form.assistant_mode.update(cx, |state, cx| {
                state.set_selected_value(&selected_mode.to_owned(), window, cx)
            });
        }
        let keyword_case = keyword_case_label(self.settings.assistant.sql_keyword_case);
        if form
            .assistant_keyword_case
            .read(cx)
            .selected_value()
            .map(String::as_str)
            != Some(keyword_case)
        {
            form.assistant_keyword_case.update(cx, |state, cx| {
                state.set_selected_value(&keyword_case.to_owned(), window, cx)
            });
        }
        // A switch that waits for confirmation, or that the user cancels,
        // keeps the harness that runs.
        let harness = self.settings.assistant.harness.name();
        if form
            .assistant_harness
            .read(cx)
            .selected_value()
            .map(String::as_str)
            != Some(harness)
        {
            form.assistant_harness.update(cx, |state, cx| {
                state.set_selected_value(&harness.to_owned(), window, cx)
            });
        }
        let updates = self.updates.enabled().then(|| {
            updates_page(
                form,
                cx.weak_entity(),
                self.settings.check_for_updates,
                self.can_switch_channel(),
            )
        });
        div()
            .size_full()
            .overflow_hidden()
            .child({
                let panel = settings_panel("settings", window, cx)
                    .page(appearance_page(
                        form,
                        cx.entity().downgrade(),
                        &self.settings,
                        self.changed_on_page(ResetPage::Appearance, cx),
                    ))
                    // Not tested on Windows.
                    .when(cfg!(not(target_os = "windows")), |panel| {
                        panel.page(general_page(
                            cx.weak_entity(),
                            self.settings.keeps_running(),
                        ))
                    })
                    .page(
                        SettingPage::new("Export")
                            .resettable(false)
                            .on_reset_page(
                                "Reset export",
                                {
                                    let changed = self.changed_on_page(ResetPage::Export, cx);
                                    move |_| changed > 0
                                },
                                {
                                    let owner = cx.weak_entity();
                                    move |window, cx| {
                                        let _ = owner.update(cx, |qrow, cx| {
                                            qrow.confirm_page_reset(ResetPage::Export, window, cx)
                                        });
                                    }
                                },
                            )
                            .group(SettingGroup::new().title("Copy").item(setting_item(
                                "Copy Format",
                                "Default format when copying result cells.",
                                &[
                                    "copy",
                                    "clipboard",
                                    "markdown",
                                    "plain",
                                    "csv",
                                    "tsv",
                                    "json",
                                ],
                                select_field(&form.copy_format, "Copy Format"),
                            )))
                            .group(SettingGroup::new().title("Replay").item(setting_item(
                                "Replay Limit",
                                "Size limit for kept downloads. Zero turns it off.",
                                &["export", "replay", "spool", "disk"],
                                number_field(form, NumberSetting::ExportReplayLimit),
                            ))),
                    )
                    .page(assistant_page(
                        form,
                        cx.weak_entity(),
                        self.settings.assistant.enabled,
                        self.settings.assistant.web_search,
                        shortcuts::action_display(&ToggleAssistant, cx),
                    ))
                    .page(self.mcp_page(cx))
                    .page(self.shortcuts_page(cx));
                match updates {
                    Some(page) => panel.page(page),
                    None => panel,
                }
            })
            .into_any_element()
    }

    fn mcp_page(&self, cx: &Context<Self>) -> SettingPage {
        let enabled = self.mcp.enabled();
        let available = self.mcp.endpoint.is_some();
        let owner = cx.weak_entity();
        let failed = self.mcp.error;
        let general = SettingGroup::new()
            .title("Local server")
            .item(setting_row_with_message(
                "Enable MCP".into(),
                if available {
                    "Access is saved for this workspace on this computer."
                } else {
                    "Open a saved workspace to enable MCP."
                }
                .into(),
                &["mcp", "access", "enable"],
                false,
                move |_, _| {
                    let owner = owner.clone();
                    Switch::new("enable-mcp")
                        .checked(enabled)
                        .disabled(!available)
                        .accessibility_label("Enable MCP")
                        .on_click(move |on, _, cx| {
                            let _ = owner.update(cx, |this, cx| this.set_mcp(*on, cx));
                        })
                },
                move |_| {
                    failed.then(|| {
                        (
                            "mcp-start-error".into(),
                            Tone::Error,
                            "Could not start MCP. Check Activity.".into(),
                        )
                    })
                },
            ));
        let mut page = SettingPage::new("MCP").resettable(false).group(general);
        let mut connections = SettingGroup::new().title("Connections")
            .description(if self.profiles.is_empty() { "Add a connection to share it." } else {
                "Local clients can run read-only SQL and read results, notes, cached schemas and dbt metadata."
            });
        for profile in &self.profiles {
            let id = profile.id;
            let checked = self.mcp.allowed.contains(&id);
            let owner = cx.weak_entity();
            let label = format!("Allow MCP access to {}", profile.name);
            connections = connections.item(setting_row(
                profile.name.clone().into(),
                "".into(),
                &["mcp", "access"],
                false,
                move |_, _| {
                    let owner = owner.clone();
                    Switch::new(SharedString::from(format!("mcp-{id}")))
                        .checked(checked)
                        .disabled(!enabled)
                        .accessibility_label(label.clone())
                        .on_click(move |on, _, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                if !*on {
                                    this.revoke_mcp(id, cx);
                                } else if this.mcp.enabled()
                                    && this.profiles.iter().any(|p| p.id == id)
                                {
                                    this.mcp.allowed.insert(id);
                                    this.save_mcp(cx);
                                    cx.notify();
                                }
                            });
                        })
                },
            ));
        }
        page = page.group(connections);
        let owner = cx.weak_entity();
        let clients = SettingGroup::new().title("Clients").item(setting_row(
            "Add a client".into(),
            "".into(),
            &["mcp", "client", "prompt", "config"],
            false,
            move |_, _| {
                let owner = owner.clone();
                Button::new("mcp-copy-prompt")
                    .label("Copy prompt")
                    .disabled(!available)
                    .on_click(move |_, _, cx| {
                        let Some(owner) = owner.upgrade() else { return };
                        if let Some(prompt) = owner.read(cx).mcp.prompt() {
                            cx.write_to_clipboard(ClipboardItem::new_string(prompt));
                        }
                    })
            },
        ));
        let clients = self
            .mcp
            .client_rows()
            .into_iter()
            .fold(clients, |group, row| {
                let state = match row.sessions {
                    0 => row.last_connected,
                    1 => "Connected".into(),
                    n => format!("{n} sessions"),
                };
                let dot = (row.sessions > 0).then_some(if row.working {
                    DotStatus::Working
                } else {
                    DotStatus::Connected
                });
                let id = SharedString::from(format!("mcp-client-{}", row.name));
                let label = SharedString::from(format!("{}, {state}", row.label));
                let state = SharedString::from(state);
                group.item(setting_row(
                    row.label.into(),
                    "".into(),
                    &["mcp", "client"],
                    false,
                    move |_, cx| {
                        h_flex()
                            .id(id.clone())
                            .test_support()
                            .role(Role::Label)
                            .aria_label(label.clone())
                            .gap_2()
                            .items_center()
                            .children(dot.map(|dot| dot.dot(cx)))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(state.clone()),
                            )
                    },
                ))
            });
        page.group(clients)
    }

    /// Keep the edits that apply only when they are complete: numbers that
    /// are still being typed and the executable paths. Settings has no Save:
    /// closing its window keeps every change.
    fn commit_settings_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending: Vec<_> = self
            .settings_form
            .iter()
            .flat_map(|form| form.numbers.iter())
            .map(|(setting, input, _)| (*setting, input.clone()))
            .collect();
        for (setting, input) in pending {
            self.commit_number_setting(&input, setting, 0., window, cx);
        }
        if let Some(form) = &self.settings_form {
            let read = |input: &Entity<InputState>| {
                let path = input.read(cx).value().trim().to_owned();
                (!path.is_empty()).then_some(path)
            };
            let codex = read(&form.assistant_executable);
            let claude = read(&form.claude_executable);
            if self.settings.assistant.codex_executable != codex
                || self.settings.assistant.claude_executable != claude
            {
                self.settings.assistant.codex_executable = codex;
                self.settings.assistant.claude_executable = claude;
                self.changed(cx);
            }
        }
    }

    /// Return the Export page to its defaults.
    pub(super) fn reset_export_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let defaults = Settings::default();
        self.set_copy_format(defaults.copy_format, cx);
        // Through the setter, which drops kept downloads over the limit.
        self.apply_number_setting(
            NumberSetting::ExportReplayLimit,
            defaults.export_replay_limit_mib as f32,
            window,
            cx,
        );
    }
}

/// Behavior of the app as a whole.
fn general_page(owner: WeakEntity<Qrow>, keeps_running: bool) -> SettingPage {
    // macOS hides a closed window. Other platforms cannot, so they minimize it.
    let description = if cfg!(target_os = "macos") {
        "Continue queries and MCP access after the window closes."
    } else {
        "Minimize on close. Queries and MCP access continue."
    };
    SettingPage::new("General")
        .resettable(false)
        .group(SettingGroup::new().item(setting_item(
            "Keep Running",
            description,
            &[
                "background",
                "close",
                "window",
                "quit",
                "hide",
                "minimize",
                "mcp",
            ],
            move |_: &mut Window, _: &mut App| {
                let owner = owner.clone();
                Switch::new("keep-running-on-close")
                    .checked(keeps_running)
                    .accessibility_label("Keep Running")
                    .on_click(move |next, _, cx| {
                        let _ = owner.update(cx, |this, cx| this.choose_keep_running(*next, cx));
                    })
            },
        )))
}

/// Update checks. Only release builds show this page.
fn updates_page(
    form: &SettingsForm,
    owner: WeakEntity<Qrow>,
    checked: bool,
    can_switch: bool,
) -> SettingPage {
    let channel = select_field(&form.update_channel, "Release Channel");
    // The page title names the topic; its one group needs no second title.
    SettingPage::new("Updates").resettable(false).group(
        SettingGroup::new()
            .item(setting_item(
                "Check Automatically",
                "Look for a new version once a day.",
                &["update", "version", "release", "download", "upgrade"],
                move |_: &mut Window, _: &mut App| {
                    let owner = owner.clone();
                    Switch::new("check-for-updates")
                        .checked(checked)
                        .accessibility_label("Check Automatically")
                        .on_click(move |next, _, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                this.settings.check_for_updates = *next;
                                this.changed(cx);
                            });
                        })
                },
            ))
            .item(setting_item(
                "Release Channel",
                if can_switch {
                    "Stable receives tested releases. Nightly receives changes earlier."
                } else {
                    "The package manager sets the channel of this copy."
                },
                &[
                    "channel", "nightly", "stable", "update", "release", "upgrade",
                ],
                move |window: &mut Window, cx: &mut App| channel(window, cx).disabled(!can_switch),
            )),
    )
}

/// Appearance settings for the interface, assistant messages, editor, and logs.
fn appearance_page(
    form: &SettingsForm,
    owner: WeakEntity<Qrow>,
    settings: &Settings,
    changed: usize,
) -> SettingPage {
    let reset_owner = owner.clone();
    let smooth_caret = settings.editor_smooth_caret;
    let smooth_scrolling = settings.editor_smooth_scrolling;
    let autocomplete = settings.editor_autocomplete;
    let autocomplete_on_pause = settings.editor_autocomplete_on_pause;
    let autocomplete_owner = owner.clone();
    let autocomplete_on_pause_owner = owner.clone();
    let smooth_transitions = settings.smooth_transitions;
    let composer_caret = settings.assistant_smooth_caret;
    let composer_resize = settings.assistant_smooth_resize;
    let buffer_replies = settings.assistant_buffer_replies;
    let composer_caret_owner = owner.clone();
    let composer_resize_owner = owner.clone();
    let buffer_replies_owner = owner.clone();
    let transitions_owner = owner.clone();
    let scrolling_owner = owner.clone();
    SettingPage::new("Appearance")
        .default_open(true)
        .resettable(false)
        .on_reset_page(
            "Reset appearance",
            move |_| changed > 0,
            move |window, cx| {
                let _ = reset_owner.update(cx, |qrow, cx| {
                    qrow.confirm_page_reset(ResetPage::Appearance, window, cx)
                });
            },
        )
        .group(
            SettingGroup::new()
                .title("Interface")
                .item(setting_item(
                    "Theme",
                    "Colors of the interface. System follows your system settings.",
                    &["appearance", "colors", "dark", "light"],
                    theme_field(form),
                ))
                .item(setting_item(
                    "Smooth Transitions",
                    "Animate sidebars and the palette, and soften tab and panel changes.",
                    &[
                        "interface",
                        "ui",
                        "motion",
                        "animation",
                        "smooth",
                        "palette",
                    ],
                    move |_: &mut Window, _: &mut App| {
                        let owner = transitions_owner.clone();
                        Switch::new("smooth-transitions")
                            .checked(smooth_transitions)
                            .accessibility_label("Smooth Transitions")
                            .on_click(move |next, _, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.settings.smooth_transitions = *next;
                                    this.changed(cx);
                                });
                            })
                    },
                ))
                .item(setting_item(
                    "Scale",
                    "Size of all text and controls.",
                    &["zoom", "interface", "ui"],
                    number_field(form, NumberSetting::Scale),
                ))
                .item(setting_item(
                    "Font Family",
                    "Font of controls, labels, and result tables.",
                    &["interface", "ui", "typeface"],
                    font_field(form, FontSetting::Ui),
                )),
        )
        .group(
            SettingGroup::new()
                .title("Conversations")
                .item(setting_item(
                    "Font Family",
                    "Font of messages in assistant conversations.",
                    &["assistant", "messages", "typeface"],
                    font_field(form, FontSetting::Assistant),
                ))
                .item(setting_item(
                    "Font Size",
                    "Size of message text, in pixels.",
                    &["assistant", "messages"],
                    number_field(form, NumberSetting::AssistantFontSize),
                ))
                .item(setting_item(
                    "Line Height",
                    "Space between message lines, times the font size.",
                    &["assistant", "messages", "spacing"],
                    number_field(form, NumberSetting::AssistantLineHeight),
                ))
                .item(setting_item(
                    "Smooth Composer Caret",
                    "Animate short caret movements in the message field.",
                    &["assistant", "typing", "cursor", "motion", "smooth"],
                    move |_: &mut Window, _: &mut App| {
                        let owner = composer_caret_owner.clone();
                        Switch::new("assistant-smooth-caret")
                            .checked(composer_caret)
                            .accessibility_label("Smooth Composer Caret")
                            .on_click(move |next, _, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.settings.assistant_smooth_caret = *next;
                                    this.changed(cx);
                                });
                            })
                    },
                ))
                .item(setting_item(
                    "Buffered Replies",
                    "Wait for each complete reply, then fade it in.",
                    &[
                        "assistant",
                        "messages",
                        "streaming",
                        "buffer",
                        "motion",
                        "smooth",
                    ],
                    move |_: &mut Window, _: &mut App| {
                        let owner = buffer_replies_owner.clone();
                        Switch::new("assistant-buffer-replies")
                            .checked(buffer_replies)
                            .accessibility_label("Buffered Replies")
                            .on_click(move |next, _, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.settings.assistant_buffer_replies = *next;
                                    this.reveal_assistant_replies(cx);
                                    this.changed(cx);
                                });
                            })
                    },
                ))
                .item(setting_item(
                    "Smooth Composer Resize",
                    "Ease message-field growth and shrinkage.",
                    &["assistant", "height", "resize", "motion", "smooth"],
                    move |_: &mut Window, _: &mut App| {
                        let owner = composer_resize_owner.clone();
                        Switch::new("assistant-smooth-resize")
                            .checked(composer_resize)
                            .accessibility_label("Smooth Composer Resize")
                            .on_click(move |next, _, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.settings.assistant_smooth_resize = *next;
                                    this.changed(cx);
                                });
                            })
                    },
                )),
        )
        .group(
            SettingGroup::new()
                .title("Editor")
                .item(setting_item(
                    "Font Family",
                    "Font of SQL in the editor. Use a monospace font.",
                    &["editor", "sql", "typeface"],
                    font_field(form, FontSetting::Editor),
                ))
                .item(setting_item(
                    "Font Size",
                    "Size of SQL text, in pixels.",
                    &["editor", "sql"],
                    number_field(form, NumberSetting::EditorFontSize),
                ))
                .item(setting_item(
                    "Line Height",
                    "Space between SQL lines, times the font size.",
                    &["editor", "sql", "spacing"],
                    number_field(form, NumberSetting::EditorLineHeight),
                ))
                .item(setting_item(
                    "Smooth Caret",
                    "Animate caret movement in the editor and search fields.",
                    &["editor", "sql", "cursor", "motion", "animation", "typing"],
                    move |_: &mut Window, _: &mut App| {
                        let owner = owner.clone();
                        Switch::new("editor-smooth-caret")
                            .checked(smooth_caret)
                            .accessibility_label("Smooth Caret")
                            .on_click(move |next, _, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.settings.editor_smooth_caret = *next;
                                    this.changed(cx);
                                });
                            })
                    },
                ))
                .item(setting_item(
                    "Smooth Scrolling",
                    "Smooth mouse-wheel steps; trackpad gestures stay direct.",
                    &[
                        "editor",
                        "sql",
                        "scroll",
                        "wheel",
                        "motion",
                        "animation",
                        "smooth",
                    ],
                    move |_: &mut Window, _: &mut App| {
                        let owner = scrolling_owner.clone();
                        Switch::new("editor-smooth-scrolling")
                            .checked(smooth_scrolling)
                            .accessibility_label("Smooth Scrolling")
                            .on_click(move |next, _, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.settings.editor_smooth_scrolling = *next;
                                    this.changed(cx);
                                });
                            })
                    },
                ))
                .item(setting_item(
                    "Tab Size",
                    "Spaces for each indent level.",
                    &["editor", "sql", "indent", "spaces", "format"],
                    number_field(form, NumberSetting::EditorTabSize),
                ))
                .item(setting_item(
                    "Autocomplete",
                    "Suggest names, keywords, and functions on Tab.",
                    &[
                        "editor",
                        "sql",
                        "completion",
                        "suggestions",
                        "tab",
                        "metadata",
                        "intellisense",
                    ],
                    move |_: &mut Window, _: &mut App| {
                        let owner = autocomplete_owner.clone();
                        Switch::new("editor-autocomplete")
                            .checked(autocomplete)
                            .accessibility_label("Autocomplete")
                            .on_click(move |next, _, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.settings.editor_autocomplete = *next;
                                    if !*next {
                                        this.close_completion(cx);
                                    }
                                    this.changed(cx);
                                });
                            })
                    },
                ))
                .item(setting_item(
                    "Autocomplete on Pause",
                    "Open suggestions after a brief typing pause.",
                    &[
                        "editor",
                        "sql",
                        "completion",
                        "suggestions",
                        "autocomplete",
                        "pause",
                        "delay",
                        "automatic",
                        "auto",
                        "intellisense",
                    ],
                    move |_: &mut Window, _: &mut App| {
                        let owner = autocomplete_on_pause_owner.clone();
                        Switch::new("editor-autocomplete-on-pause")
                            .checked(autocomplete_on_pause)
                            .disabled(!autocomplete)
                            .accessibility_label("Autocomplete on Pause")
                            .on_click(move |next, _, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.settings.editor_autocomplete_on_pause = *next;
                                    if !*next {
                                        this.cancel_auto_completion();
                                    }
                                    this.changed(cx);
                                });
                            })
                    },
                ))
                .item(setting_item(
                    "SQL Keyword Case",
                    "Applies to formatted and assistant-written SQL.",
                    &[
                        "editor",
                        "sql",
                        "style",
                        "format",
                        "uppercase",
                        "lowercase",
                        "assistant",
                    ],
                    select_field(&form.assistant_keyword_case, "SQL Keyword Case"),
                )),
        )
        .group(
            SettingGroup::new()
                .title("Logs")
                .item(setting_item(
                    "Font Family",
                    "Font of log entries.",
                    &["logs", "typeface"],
                    font_field(form, FontSetting::Logs),
                ))
                .item(setting_item(
                    "Font Size",
                    "Size of log text, in pixels.",
                    &["logs"],
                    number_field(form, NumberSetting::LogsFontSize),
                ))
                .item(setting_item(
                    "Line Height",
                    "Space between log lines, times the font size.",
                    &["logs", "spacing"],
                    number_field(form, NumberSetting::LogsLineHeight),
                )),
        )
        .group(
            SettingGroup::new()
                .title("Charts")
                .item(setting_item(
                    "Font Family",
                    "Font of chart axis labels.",
                    &["charts", "chart", "axis", "labels", "typeface"],
                    font_field(form, FontSetting::Chart),
                ))
                .item(setting_item(
                    "Font Size",
                    "Size of chart axis labels, in pixels.",
                    &["charts", "chart", "axis", "labels"],
                    number_field(form, NumberSetting::ChartFontSize),
                )),
        )
}

fn assistant_page(
    form: &SettingsForm,
    owner: WeakEntity<Qrow>,
    enabled: bool,
    web_search: bool,
    toggle_shortcut: Option<String>,
) -> SettingPage {
    let search_owner = owner.clone();
    let executable = form.assistant_executable.clone();
    let claude_executable = form.claude_executable.clone();
    SettingPage::new("Assistant")
        .resettable(false)
        .group(
            SettingGroup::new()
                .title("General")
                .item(setting_row(
                    "Enabled".into(),
                    match toggle_shortcut {
                        Some(keys) => format!("Shows the assistant button and turns on {keys}."),
                        None => "Shows the assistant button.".to_owned(),
                    }
                    .into(),
                    &["assistant", "enable", "codex", "claude", "ai"],
                    false,
                    move |_: &mut Window, _: &mut App| {
                        let owner = owner.clone();
                        Switch::new("enable-assistant")
                            .checked(enabled)
                            .accessibility_label("Enable assistant")
                            .on_click(move |next, window, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.set_assistant_enabled(*next, window, cx)
                                });
                            })
                    },
                ))
                .item(setting_item(
                    "Harness",
                    "Runs new conversations. Old ones keep theirs.",
                    &["assistant", "harness", "codex", "claude", "agent"],
                    select_field(&form.assistant_harness, "Assistant Harness"),
                ))
                .item(setting_item(
                    "Query Execution",
                    "How new conversations run assistant queries.",
                    &["assistant", "run", "approval", "mode", "automatically"],
                    select_field(&form.assistant_mode, "Assistant Query Execution"),
                ))
                .item(setting_item(
                    "Web Search",
                    "Lets the assistant search the web.",
                    &["assistant", "web", "search", "internet", "documentation"],
                    move |_: &mut Window, _: &mut App| {
                        let owner = search_owner.clone();
                        Switch::new("assistant-web-search")
                            .checked(web_search)
                            .accessibility_label("Assistant Web Search")
                            .on_click(move |next, window, cx| {
                                let _ = owner.update(cx, |this, cx| {
                                    this.set_assistant_web_search(*next, window, cx)
                                });
                            })
                    },
                )),
        )
        .group(SettingGroup::new().title("Codex").item(setting_item(
            "Executable",
            super::assistant_view::executable_help(),
            &["assistant", "codex", "path", "binary"],
            move |_: &mut Window, _: &mut App| {
                Input::new(&executable)
                    .id(setting_id("Codex Executable"))
                    .w_full()
                    .aria_label("Codex Executable")
            },
        )))
        .group(SettingGroup::new().title("Claude Code").item(setting_item(
            "Executable",
            super::assistant_view::executable_help(),
            &["assistant", "claude", "path", "binary"],
            move |_: &mut Window, _: &mut App| {
                Input::new(&claude_executable)
                    .id(setting_id("Claude Code Executable"))
                    .w_full()
                    .aria_label("Claude Code Executable")
            },
        )))
}

fn keyword_case_label(case: KeywordCase) -> &'static str {
    match case {
        KeywordCase::Uppercase => "Uppercase",
        KeywordCase::Lowercase => "Lowercase",
    }
}

/// One setting: the title and description at the left and the control at the
/// right, or the control below them on a stacked page. A page that keeps the
/// label beside the control aligns every control on one width.
///
/// Kit's own item row does not let the label column shrink. GPUI measures the
/// minimum width of text as one unwrapped line, so a long description holds
/// the column wide and pushes the control past the page edge. Here the column
/// shrinks, and the description wraps instead. Search matches the title and
/// description through the keywords, as it does for Kit's row.
fn setting_item<E: IntoElement>(
    title: &'static str,
    description: &'static str,
    keywords: &[&'static str],
    field: impl Fn(&mut Window, &mut App) -> E + 'static,
) -> SettingItem {
    setting_row(title.into(), description.into(), keywords, false, field)
}

/// A setting row like [`setting_item`], with a description that can change.
/// A `stacked` row puts its control below the label at the full width, for
/// controls that need more room than the control column, like a text area.
pub(super) fn setting_row<E: IntoElement>(
    title: SharedString,
    description: SharedString,
    keywords: &[&'static str],
    stacked: bool,
    field: impl Fn(&mut Window, &mut App) -> E + 'static,
) -> SettingItem {
    setting_row_with_message(title, description, keywords, stacked, field, |_| None)
}

/// A message under the description of a Settings row: its element ID, its
/// tone, and its text.
pub(super) type RowMessage = (SharedString, Tone, SharedString);

/// A setting row like [`setting_row`], with an optional message under the
/// description.
pub(super) fn setting_row_with_message<E: IntoElement>(
    title: SharedString,
    description: SharedString,
    keywords: &[&'static str],
    stacked: bool,
    field: impl Fn(&mut Window, &mut App) -> E + 'static,
    message: impl Fn(&App) -> Option<RowMessage> + 'static,
) -> SettingItem {
    let searchable: Vec<SharedString> = [title.clone(), description.clone()]
        .into_iter()
        .chain(keywords.iter().map(|keyword| SharedString::from(*keyword)))
        .collect();
    SettingItem::render(
        move |options: &RenderOptions, window: &mut Window, cx: &mut App| {
            let rem = window.rem_size();
            let label =
                v_flex()
                    .child(Label::new(title.clone()).text_sm())
                    .when(!description.is_empty(), |label| {
                        label.child(
                            div()
                                .id(SharedString::from(format!("setting-help-{title}")))
                                .test_support()
                                .role(Role::Label)
                                .aria_label(description.clone())
                                .text_sm()
                                // Without it, a wrapped description inherits the
                                // loose default line height of 1.618.
                                .line_height(rems(DESCRIPTION_LINE_REMS))
                                .text_color(cx.theme().muted_foreground)
                                .child(description.clone()),
                        )
                    })
                    .children(message(cx).map(|(id, tone, text)| {
                        div().mt_0p5().child(row_message(id, tone, text, cx))
                    }));
            // The focus ring paints outside the control; the page clips at its
            // edge, so the control keeps the ring width free beside it.
            let control = div().px_1().child(field(window, cx));
            if stacked || options.layout() == Axis::Vertical {
                v_flex()
                    .w_full()
                    .gap_3()
                    .child(label.w_full())
                    .child(control.w_full())
            } else {
                // The control stays centered on the row, also when a message
                // makes the label column taller.
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(label.flex_1().min_w_0().max_w_3_5())
                    // Narrow controls, like switches, end at the same right
                    // edge as the full-width ones, so they do not float.
                    .child(
                        control
                            .w(rem * CONTROL_REMS)
                            .flex_shrink_0()
                            .flex()
                            .justify_end(),
                    )
            }
        },
    )
    .keywords(searchable)
}

/// The Settings panel at the size and look of the Settings dialog.
pub(super) fn settings_panel(id: &'static str, window: &Window, cx: &App) -> SettingsPanel {
    let rem = window.rem_size();
    SettingsPanel::new(id)
        // Kit tints the sidebar. The dialog is one surface, so the divider
        // alone separates the section list from the page.
        .sidebar_style(&StyleRefinement::default().bg(cx.theme().background))
        .sidebar_width(rem * SIDEBAR_REMS)
        .sidebar_size_range((rem * SIDEBAR_MIN_REMS)..(rem * SIDEBAR_MAX_REMS))
        // Each group is an outlined card with a divider between its rows. A
        // fill is too faint in the light theme.
        .with_group_variant(GroupBoxVariant::Outline)
        .item_dividers(true)
}

/// The width and height of a settings dialog in `window`.
pub(super) fn settings_dialog_size(window: &Window) -> (Pixels, Pixels) {
    let rem = window.rem_size();
    let height = (rem * DIALOG_HEIGHT_REMS).min(window.viewport_size().height - rem * 4.);
    (Rows::dialog_width(window, DIALOG_REMS), height)
}

fn number_field(
    form: &SettingsForm,
    setting: NumberSetting,
) -> impl Fn(&mut Window, &mut App) -> AnyElement + 'static {
    let input = form.number(setting).clone();
    move |window: &mut Window, cx: &mut App| {
        if setting.stepped() {
            setting_stepper(&input, setting.unit(), setting.label(), window, cx).into_any_element()
        } else {
            let id = setting_id(setting.label());
            let unit_id = SharedString::from(format!("{id}-unit"));
            unit_input(
                &input,
                id,
                setting.label(),
                (setting.unit(), unit_id),
                false,
                window,
                cx,
            )
        }
    }
}

fn font_field(
    form: &SettingsForm,
    setting: FontSetting,
) -> impl Fn(&mut Window, &mut App) -> Select<SearchableVec<String>> + 'static {
    select_field(form.font(setting), setting.label())
}

fn theme_field(
    form: &SettingsForm,
) -> impl Fn(&mut Window, &mut App) -> Select<SearchableVec<String>> + 'static {
    select_field(&form.theme, "Theme")
}

/// The element ID of the control of a setting, for example `setting-ui-scale`.
pub(crate) fn setting_id(label: &str) -> SharedString {
    let slug: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    format!("setting-{}", slug.trim_matches('-')).into()
}

fn select_field(
    select: &SettingSelect,
    label: &'static str,
) -> impl Fn(&mut Window, &mut App) -> Select<SearchableVec<String>> + 'static {
    let select = select.clone();
    move |_: &mut Window, _: &mut App| {
        Select::new(&select)
            .id(setting_id(label))
            .w_full()
            .accessibility_label(label)
    }
}

/// Retain Kit's spinbutton behavior while grouping the value and unit in one
/// centered segment. The default NumberInput suffix sits at the field edge.
fn setting_stepper(
    input: &Entity<InputState>,
    unit: &'static str,
    label: &'static str,
    window: &mut Window,
    cx: &App,
) -> impl IntoElement {
    let value = input.read(cx).value();
    let font_size = window.rem_size() * 0.875;
    let run = TextRun {
        len: value.len(),
        font: window.text_style().font(),
        color: cx.theme().foreground,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let value_width = window
        .text_system()
        .shape_line(value, font_size, &[run], None)
        .width;
    let border = cx.theme().input;
    let hover = cx.theme().secondary;
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    div()
        .id(setting_id(label))
        .w_full()
        .h(rems(2.))
        .rounded(cx.theme().radius)
        .bg(cx.theme().secondary)
        .border_1()
        .border_color(if focused { cx.theme().ring } else { border })
        .child(
            gpui_kit::base::NumberInput::new(input)
                .size_full()
                .decrement_button(move |button| {
                    button
                        .accessibility_label(format!("Decrease {label}"))
                        .w(rems(2.))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_r_1()
                        .border_color(border)
                        .hover(move |el| el.bg(hover))
                        .child(gpui_kit::component::Icon::new(IconName::Minus).small())
                })
                .input(
                    h_flex()
                        .h_full()
                        .justify_center()
                        .gap_0()
                        .child(
                            div().w(value_width + px(2.)).min_w(px(4.)).h_full().child(
                                Input::new(input)
                                    .id("value")
                                    .appearance(false)
                                    .px_0()
                                    .h_full()
                                    .text_align(TextAlign::Right)
                                    .aria_label(label),
                            ),
                        )
                        .child(div().text_size(font_size).child(unit)),
                )
                .increment_button(move |button| {
                    button
                        .accessibility_label(format!("Increase {label}"))
                        .w(rems(2.))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .border_l_1()
                        .border_color(border)
                        .hover(move |el| el.bg(hover))
                        .child(gpui_kit::component::Icon::new(IconName::Plus).small())
                }),
        )
}

#[cfg(test)]
mod font_tests {
    use super::{
        FontSetting, SYSTEM_FONT_FAMILY, SYSTEM_FONT_LABEL, Settings, font_family_for_selection,
        font_options,
    };

    #[test]
    fn every_font_picker_can_select_and_display_the_system_font() {
        let options = font_options(&[
            "Menlo".into(),
            SYSTEM_FONT_FAMILY.into(),
            "Apple Symbols".into(),
        ]);
        assert_eq!(options, [SYSTEM_FONT_LABEL, "Menlo", "Apple Symbols"]);
        assert_eq!(
            font_family_for_selection(SYSTEM_FONT_LABEL.into()),
            SYSTEM_FONT_FAMILY
        );

        let settings = Settings {
            ui_font_family: SYSTEM_FONT_FAMILY.into(),
            editor_font_family: SYSTEM_FONT_FAMILY.into(),
            logs_font_family: SYSTEM_FONT_FAMILY.into(),
            chart_font_family: SYSTEM_FONT_FAMILY.into(),
            assistant_font_family: SYSTEM_FONT_FAMILY.into(),
            ..Settings::default()
        };
        for setting in FontSetting::ALL {
            assert_eq!(setting.selected(&settings), SYSTEM_FONT_LABEL);
        }
    }
}
