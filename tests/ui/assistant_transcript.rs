//! The transcript list: pages of older messages, and frames that render only
//! the views that changed, like the window does.
use crate::support::assistant::{FakeCodex, REPLY_TIMEOUT, composer_text, transcript};
use crate::support::{MemoryCredentials, TestApp, label, offline_profile, present};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{ElementId, Keystroke, TestAppContext, Window};
use qrow::model::{AssistantConversation, SavedTab, Workspace};
use qrow::ui::NewTab;
use std::time::{Duration, Instant};

/// A workspace whose tab has a saved conversation with three pages of history.
fn with_history(codex: &FakeCodex) -> Workspace {
    let thread = "synthetic-history-1";
    codex.save_rollout(thread);
    let tab = SavedTab::new(1, None);
    let mut conversation = AssistantConversation::new(thread, Default::default());
    conversation.tab_id = Some(tab.id);
    let mut workspace = codex.workspace(Workspace {
        tabs: vec![tab],
        ..Workspace::default()
    });
    workspace.assistant.conversations.push(conversation);
    workspace
}

fn history(turns: std::ops::RangeInclusive<u32>) -> Vec<String> {
    turns
        .flat_map(|turn| {
            [
                format!("You: History question {turn}"),
                format!("Assistant: History reply {turn}"),
            ]
        })
        .collect()
}

#[gpui_kit::test]
fn older_messages_load_above_the_conversation(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let workspace = with_history(&codex);
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.wait_reply(cx, "History reply 6");
    app.wait_for(cx, "assistant-load-older");
    app.update(cx, |window, _| {
        assert_eq!(transcript(window), history(5..=6))
    });

    app.click(cx, "assistant-load-older");
    app.wait_reply(cx, "History reply 4");
    app.update(cx, |window, _| {
        assert_eq!(transcript(window), history(3..=6))
    });

    // The last page has no older messages.
    app.click(cx, "assistant-load-older");
    app.wait_reply(cx, "History reply 2");
    app.wait_gone(cx, "assistant-load-older");
    app.update(cx, |window, _| {
        assert_eq!(transcript(window), history(1..=6))
    });
}

#[gpui_kit::test]
fn a_saved_partial_history_still_loads_older_messages(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let workspace = with_history(&codex);
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.wait_reply(cx, "History reply 6");
    app.wait_for(cx, "assistant-load-older");

    // After a restart the saved copy shows the latest page, and the older
    // pages still come from Codex.
    let app = app.relaunch(cx);
    app.open_assistant(cx);
    app.wait_for(cx, "assistant-load-older");
    app.update(cx, |window, _| {
        assert_eq!(transcript(window), history(5..=6))
    });
    app.click(cx, "assistant-load-older");
    app.wait_reply(cx, "History reply 4");
    app.update(cx, |window, _| {
        assert_eq!(transcript(window), history(3..=6))
    });
}

/// Draws a frame without a full refresh, so that a view that did not change
/// shows its last frame again.
fn draw(window: &mut Window, cx: &mut gpui_kit::App) {
    window.draw(cx).clear(cx);
}

/// Types `text` into the focused input, one frame for each character.
fn type_text(app: &TestApp, cx: &mut TestAppContext, text: &str) {
    app.update(cx, |window, cx| {
        for character in text.chars() {
            let mut key = Keystroke::parse(&character.to_string()).unwrap();
            key.key_char = Some(character.to_string());
            window.dispatch_keystroke(key, cx);
            draw(window, cx);
        }
    });
}

/// Waits until `done` is true, with frames that do not refresh the window.
fn wait_drawn(
    app: &TestApp,
    cx: &mut TestAppContext,
    what: &str,
    mut done: impl FnMut(&Window) -> bool,
) {
    let deadline = Instant::now() + REPLY_TIMEOUT;
    loop {
        cx.executor().advance_clock(Duration::from_millis(10));
        cx.run_until_parked();
        if app.update(cx, |window, cx| {
            draw(window, cx);
            done(window)
        }) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for {what}. Labels: {:?}",
            app.update(cx, |window, _| crate::support::labels(window))
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui_kit::test]
fn the_pane_and_the_workspace_stay_current_between_their_own_changes(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let profile = offline_profile("Synthetic");
    let workspace = codex.workspace(Workspace {
        tabs: vec![SavedTab::new(1, Some(profile.id))],
        profiles: vec![profile],
        ..Workspace::default()
    });
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.click(cx, "assistant-composer");

    // The message field shows each typed character.
    type_text(&app, cx, "Stream a long reply");
    app.update(cx, |window, _| {
        assert_eq!(
            composer_text(window).as_deref(),
            Some("Stream a long reply")
        )
    });

    // A reply streams into the pane without a change of the workspace.
    app.update(cx, |window, cx| {
        gpui_kit::test::TestWindowExt::click(window, "assistant-send", cx)
    });
    wait_drawn(&app, cx, "the streamed reply", |window| {
        transcript(window)
            .iter()
            .any(|entry| entry.contains("End of Stream a long reply"))
    });
    wait_drawn(&app, cx, "the end of the turn", |window| {
        !present(window, &ElementId::from("assistant-working"))
    });
    // Codex names the conversation. Only the workspace state changes.
    wait_drawn(&app, cx, "the generated title", |window| {
        label(window, "assistant-conversation-title").as_deref()
            == Some("Conversation title: Title: Stream a long")
    });

    // A new tab changes the workspace and the pane: its conversation is new,
    // and the message field shows the empty draft of the tab.
    app.dispatch(cx, NewTab);
    wait_drawn(&app, cx, "the new tab", |window| {
        present(window, &ElementId::from("Close Query 2"))
            || crate::support::labelled(window, "Query 2").is_some()
    });
    wait_drawn(&app, cx, "the conversation of the new tab", |window| {
        label(window, "assistant-conversation-title").as_deref()
            == Some("Conversation title: New conversation")
            && composer_text(window).as_deref() == Some("")
            && transcript(window).is_empty()
    });
}

/// The parts of the reply "Stream a reply in bursts", and the reply.
fn bursts() -> (usize, String) {
    let burst = |number: usize| -> String {
        (0..20)
            .map(|index| format!("burst{number}word{index} "))
            .collect()
    };
    let reply = (0..3).map(burst).collect::<String>() + "End of Stream a reply in bursts";
    (burst(0).len(), reply)
}

/// The texts of the reply that the transcript showed until the whole reply
/// showed, each one time.
fn shown_steps(app: &TestApp, cx: &mut TestAppContext, reply: &str) -> Vec<String> {
    let mut steps: Vec<String> = Vec::new();
    app.wait_until(cx, "the whole reply", REPLY_TIMEOUT, |window, _| {
        let Some(shown) = transcript(window)
            .into_iter()
            .find_map(|entry| entry.strip_prefix("Assistant: ").map(str::to_owned))
        else {
            return false;
        };
        let done = shown == reply;
        if !shown.is_empty() && steps.last() != Some(&shown) {
            steps.push(shown);
        }
        done
    });
    steps
}

#[gpui_kit::test]
fn a_streamed_reply_shows_word_by_word(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let workspace = codex.workspace(Workspace::default());
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    // The reveal steps use the test clock.
    cx.update(|cx| cx.set_reduce_motion(false));
    app.open_assistant(cx);
    app.send(cx, "Stream a reply in bursts");
    let (first_burst, reply) = bursts();
    let steps = shown_steps(&app, cx, &reply);

    // Each step adds whole words to the text before it.
    for (before, after) in std::iter::once("")
        .chain(steps.iter().map(String::as_str))
        .zip(&steps)
    {
        assert!(
            after.starts_with(before) && after.len() > before.len(),
            "{steps:?}"
        );
        assert!(
            after.ends_with(' ')
                || reply[after.len()..].is_empty()
                || reply[after.len()..].starts_with(' '),
            "a step ends in a word: {after:?}"
        );
    }
    // Codex sent the first 20 words at once. They show in several steps.
    let first = steps
        .iter()
        .filter(|step| step.len() <= first_burst)
        .count();
    assert!(
        first >= 4,
        "the first part showed in {first} steps: {steps:?}"
    );
}

#[gpui_kit::test]
fn arriving_replies_do_not_move_the_transcript_down(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let mut workspace = codex.workspace(Workspace::default());
    workspace.settings.smooth_transitions = true;
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.show_conversation(cx);
    for _ in 0..5 {
        app.send(cx, "select 1");
        app.wait_reply(cx, "| Result | 1 |");
        app.wait_idle(cx);
    }
    cx.update(|cx| cx.set_reduce_motion(false));
    for message in ["select 1 again", "Show leading whitespace reply"] {
        app.send(cx, message);
        let prefix = format!("You: {message}");
        let mut previous = None;
        let mut samples = Vec::new();
        wait_drawn(&app, cx, "the stable streamed reply", |window| {
            let entries = crate::support::labelled_starting(window, &prefix);
            if let Some(entry) = entries.first() {
                let y = f32::from(entry.bounds().top());
                if previous != Some(y) {
                    samples.push(y);
                    previous = Some(y);
                }
            }
            transcript(window)
                .last()
                .is_some_and(|text| text.contains("| Result | 1 |"))
        });
        app.wait_idle(cx);
        let settled = app.update(cx, |window, _| {
            f32::from(
                crate::support::labelled_starting(window, &prefix)[0]
                    .bounds()
                    .top(),
            )
        });
        samples.push(settled);
        assert!(
            samples.windows(2).all(|pair| pair[1] <= pair[0] + 1.),
            "transcript moved down for {message}: {samples:?}"
        );
        assert!(
            samples.len() > 1,
            "did not exercise tail following: {samples:?}"
        );
    }
}

#[gpui_kit::test]
fn a_streamed_reply_shows_at_once_with_reduced_motion(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let workspace = codex.workspace(Workspace::default());
    // TestApp turns on reduced motion.
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.send(cx, "Stream a reply in bursts");
    let (first_burst, reply) = bursts();
    let steps = shown_steps(&app, cx, &reply);

    // Each part shows when it arrives.
    assert_eq!(steps[0].len(), first_burst, "{steps:?}");
    assert!(steps.len() <= 4, "{steps:?}");
}

#[gpui_kit::test]
fn buffered_replies_wait_for_completion_with_and_without_reduced_motion(cx: &mut TestAppContext) {
    for reduced in [false, true] {
        let (directory, codex) = FakeCodex::new();
        let mut workspace = codex.workspace(Workspace::default());
        workspace.settings.assistant_buffer_replies = true;
        let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
        app.open_assistant(cx);
        app.show_conversation(cx);
        cx.update(|cx| cx.set_reduce_motion(reduced));
        crate::support::assistant::assert_buffered_reply_completion(&app, cx, &codex);
    }
}

#[gpui_kit::test]
fn new_message_fades_keep_full_text_and_fixed_bounds(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let mut workspace = codex.workspace(Workspace::default());
    workspace.settings.smooth_transitions = true;
    workspace.settings.assistant_buffer_replies = true;
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.show_conversation(cx);
    cx.update(|cx| cx.set_reduce_motion(false));
    let message = "Hold a buffered reply\nAll of this message appears together.\nПример 你好";
    app.send(cx, message);
    let expected = format!("You: {message}");
    let bounds = app.update(cx, |window, _| {
        crate::support::labelled_starting(window, &expected)[0].bounds()
    });
    for _ in 0..8 {
        cx.executor().advance_clock(Duration::from_millis(40));
        app.update(cx, |window, cx| {
            window.simulate_next_frame(cx);
            draw(window, cx);
            let entry = &crate::support::labelled_starting(window, &expected)[0];
            assert_eq!(entry.label(), Some(expected.as_str()));
            assert_eq!(entry.bounds(), bounds);
        });
    }
    codex.mark("buffered-release");
    app.wait_reply(cx, crate::support::assistant::BUFFERED_REPLY);
    codex.mark("buffered-turn-release");
    app.wait_idle(cx);
}

#[gpui_kit::test]
fn buffered_replies_redraw_without_a_full_window_refresh(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let mut workspace = codex.workspace(Workspace::default());
    workspace.settings.assistant_buffer_replies = true;
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.show_conversation(cx);
    cx.update(|cx| cx.set_reduce_motion(false));
    app.send(cx, "Hold a buffered reply");
    wait_drawn(&app, cx, "the buffered partial", |_| {
        codex.marked("buffered-partial")
    });
    codex.mark("buffered-release");
    wait_drawn(&app, cx, "the completed buffered reply", |window| {
        transcript(window)
            .iter()
            .any(|text| text.contains(crate::support::assistant::BUFFERED_REPLY))
    });
    codex.mark("buffered-turn-release");
    wait_drawn(&app, cx, "the completed buffered turn", |window| {
        !present(window, &ElementId::from("assistant-working"))
    });
}

#[gpui_kit::test]
fn buffered_replies_hold_each_message_of_the_same_turn(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let mut workspace = codex.workspace(Workspace::default());
    workspace.settings.assistant_buffer_replies = true;
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.show_conversation(cx);
    cx.update(|cx| cx.set_reduce_motion(false));
    app.send(cx, "Hold a buffered reply twice");
    app.wait_for(cx, "assistant-stop");
    codex.mark("buffered-release");
    app.wait_reply(cx, crate::support::assistant::BUFFERED_REPLY);
    codex.mark("buffered-second-start");
    app.wait_until(cx, "the second partial message", REPLY_TIMEOUT, |_, _| {
        codex.marked("buffered-second-partial")
    });
    cx.executor().advance_clock(Duration::from_millis(500));
    app.settle(cx);
    app.update(cx, |window, _| {
        let expected = format!("Assistant: {}", crate::support::assistant::BUFFERED_REPLY);
        assert_eq!(transcript(window).last(), Some(&expected));
    });
    codex.mark("buffered-second-release");
    app.wait_reply(cx, "Second buffered reply.");
    app.update(cx, |window, _| {
        let expected = format!(
            "Assistant: {}\n\nSecond buffered reply.",
            crate::support::assistant::BUFFERED_REPLY
        );
        assert_eq!(transcript(window).last(), Some(&expected));
    });
    codex.mark("buffered-turn-release");
    app.wait_idle(cx);
}

#[gpui_kit::test]
fn buffered_replies_keep_large_markdown_stable_during_the_fade(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let mut workspace = codex.workspace(Workspace::default());
    workspace.settings.assistant_buffer_replies = true;
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.show_conversation(cx);
    cx.update(|cx| cx.set_reduce_motion(false));
    crate::support::assistant::assert_large_buffered_reply_completion(&app, cx, &codex);
}

#[gpui_kit::test]
fn buffered_replies_keep_partial_text_on_cancel_failure_and_disconnect(cx: &mut TestAppContext) {
    for ending in ["cancel", "failure", "disconnect"] {
        let (directory, codex) = FakeCodex::new();
        let mut workspace = codex.workspace(Workspace::default());
        workspace.settings.assistant_buffer_replies = true;
        let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
        app.open_assistant(cx);
        app.show_conversation(cx);
        cx.update(|cx| cx.set_reduce_motion(false));
        app.send(cx, &format!("Hold a buffered reply {ending}"));
        app.wait_until(cx, "the held reply", REPLY_TIMEOUT, |_, _| {
            codex.marked("buffered-partial")
        });
        app.wait_for(cx, "assistant-stop");
        if ending == "cancel" {
            app.click(cx, "assistant-stop");
            app.wait_reply(cx, "Assistant: **Buffered reply**");
            codex.mark("buffered-turn-release");
        }
        codex.mark("buffered-release");
        app.wait_reply(cx, "Assistant: **Buffered reply**");
        if ending == "failure" {
            app.wait_reply(cx, "Synthetic buffered failure");
        }
    }
}

#[gpui_kit::test]
fn buffered_replies_resume_streaming_when_disabled(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let mut workspace = codex.workspace(Workspace::default());
    workspace.settings.assistant_buffer_replies = true;
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.show_conversation(cx);
    cx.update(|cx| cx.set_reduce_motion(false));
    app.send(cx, "Hold a buffered reply");
    app.wait_until(cx, "the held reply", REPLY_TIMEOUT, |_, _| {
        codex.marked("buffered-partial")
    });
    app.dispatch(cx, qrow::ui::OpenSettings);
    app.fill_labelled(cx, "Search...", "buffered");
    app.click(cx, "assistant-buffer-replies");
    app.press(cx, "secondary-w");
    app.wait_reply(cx, "Assistant: **Buffered reply**");
    codex.mark("buffered-release");
    codex.mark("buffered-turn-release");
    app.wait_idle(cx);
}

#[gpui_kit::test]
fn buffered_replies_also_release_when_only_the_turn_completes(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let mut workspace = codex.workspace(Workspace::default());
    workspace.settings.assistant_buffer_replies = true;
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.show_conversation(cx);
    cx.update(|cx| cx.set_reduce_motion(false));
    app.send(cx, "select 1");
    app.wait_reply(cx, "| Result | 1 |");
    app.wait_idle(cx);
}

/// Each step of a streamed reply parses the message again, so the paragraphs
/// of the new parse replace the paragraphs that the frame before drew. The
/// shaped text of a replaced paragraph must not stay in memory.
#[gpui_kit::test]
fn replaced_paragraphs_release_their_shaped_text(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let workspace = codex.workspace(Workspace::default());
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    // The reveal steps use the test clock.
    cx.update(|cx| cx.set_reduce_motion(false));
    app.open_assistant(cx);
    for reply in 1..=3 {
        let message = format!("Stream a long reply {reply}");
        app.send(cx, &message);
        let end = format!("End of {message}");
        wait_drawn(&app, cx, "the end of the reply", |window| {
            transcript(window).iter().any(|entry| entry.contains(&end))
        });
    }
    let retained = gpui_kit::base::text::retained_layout_count();
    assert!(
        retained <= 256,
        "{retained} paragraph layouts stay in memory"
    );
}

/// The messages and tool cards of the shown transcript, top to bottom, with
/// the ID of each tool card.
fn rows(window: &Window) -> Vec<(String, Option<String>)> {
    let mut rows: Vec<_> = crate::support::elements(window)
        .into_iter()
        .filter_map(|element| {
            let id = element.path().last().map(|id| format!("{id:?}"))?;
            let name = id.trim_start_matches("Name(\"").trim_end_matches("\")");
            let card = name
                .strip_prefix("assistant-tool-")
                .filter(|rest| uuid::Uuid::parse_str(rest).is_ok());
            if !name.starts_with("assistant-entry-") && card.is_none() {
                return None;
            }
            let label = element.label()?.to_owned();
            Some((element.bounds().top(), label, card.map(str::to_owned)))
        })
        .collect();
    rows.sort_by(|a, b| f32::from(a.0).total_cmp(&f32::from(b.0)));
    rows.into_iter()
        .map(|(_, label, card)| (label, card))
        .collect()
}

/// Opens the tool card `card` and returns its tab and detail.
fn card_detail(app: &TestApp, cx: &mut TestAppContext, card: &str) -> (String, String) {
    let detail = format!("assistant-tool-detail-{card}");
    app.click(cx, ElementId::Name(format!("assistant-tool-{card}").into()));
    app.wait_for(cx, ElementId::Name(detail.clone().into()));
    app.update(cx, |window, _| {
        (
            label(window, format!("assistant-tool-tab-{card}")).unwrap_or_default(),
            label(window, detail.clone()).unwrap(),
        )
    })
}

#[gpui_kit::test]
fn a_saved_conversation_shows_as_it_did_live_without_codex(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let profile = offline_profile("Synthetic");
    let workspace = codex.workspace(Workspace {
        tabs: vec![SavedTab::new(1, Some(profile.id))],
        profiles: vec![profile],
        ..Workspace::default()
    });
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);
    app.send(cx, "Write SELECT 1 into this tab");
    app.wait_editor(cx, "SELECT 1");
    app.wait_idle(cx);
    app.send(cx, "Show a bold reply");
    app.wait_idle(cx);
    // Turn completion precedes the last reveal frame. Compare the persisted
    // transcript only after the complete synthetic reply is on screen.
    app.wait_reply(cx, "right edge.**");
    let live = app.update(cx, |window, _| rows(window));
    let card = live
        .iter()
        .find_map(|(_, card)| card.clone())
        .unwrap_or_else(|| panic!("The live turn has no tool card: {live:?}"));
    let live_detail = card_detail(&app, cx, &card);
    // The card closes again, as a loaded card starts.
    app.click(cx, ElementId::Name(format!("assistant-tool-{card}").into()));
    app.wait_gone(
        cx,
        ElementId::Name(format!("assistant-tool-detail-{card}").into()),
    );

    // Codex does not start after the restart. The conversation still shows
    // the messages, the reply, and the tool card with its detail.
    codex.mark("hold-initialize");
    let app = app.relaunch(cx);
    app.dispatch(cx, qrow::ui::ToggleAssistant);
    app.wait_until(cx, "the saved transcript", REPLY_TIMEOUT, |window, _| {
        rows(window) == live
    });
    assert_eq!(card_detail(&app, cx, &card), live_detail);
    assert!(app.update(cx, |window, _| {
        present(window, &"assistant-controls-waiting".into())
            && !present(window, &"assistant-model".into())
    }));
}

#[gpui_kit::test]
fn assistant_code_blocks_copy_only_their_own_contents(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let app = TestApp::launch_in(
        cx,
        directory,
        codex.workspace(Workspace::default()),
        MemoryCredentials::default(),
    );
    app.open_assistant(cx);
    crate::support::assistant::assert_copyable_code_blocks(&app, cx);
    let app = app.relaunch(cx);
    app.open_assistant(cx);
    app.wait_reply(cx, "last line");
    app.update(cx, |window, cx| {
        let mut buttons = crate::support::assistant::code_copy_buttons(window);
        buttons.sort_by(|a, b| a.bounds().top().partial_cmp(&b.bounds().top()).unwrap());
        crate::support::click_element(window, &buttons[0], cx);
    });
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().as_deref(),
        Some("-- Пример\nSELECT '你好',\n    42;")
    );
}

#[gpui_kit::test]
fn assistant_code_block_copy_is_keyboard_accessible(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{InputEvent, KeyDownEvent, KeyUpEvent};

    let (directory, codex) = FakeCodex::new();
    let app = TestApp::launch_in(
        cx,
        directory,
        codex.workspace(Workspace::default()),
        MemoryCredentials::default(),
    );
    app.open_assistant(cx);
    crate::support::assistant::assert_copyable_code_blocks(&app, cx);
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("sentinel".into()));
    app.update(cx, |window, cx| {
        for _ in 0..100 {
            window.focus_next(cx);
            window.render_frame(cx);
            if crate::support::assistant::code_copy_buttons(window)
                .iter()
                .any(|button| button.focused() == Some(true))
            {
                let keystroke = Keystroke::parse("enter").unwrap();
                window.dispatch_event(
                    KeyDownEvent {
                        keystroke: keystroke.clone(),
                        is_held: false,
                        prefer_character_input: false,
                    }
                    .to_platform_input(),
                    cx,
                );
                window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
                return;
            }
        }
        panic!("The copy buttons are not in the keyboard focus order");
    });
    let copied = cx.read_from_clipboard().unwrap().text().unwrap();
    assert!(
        copied == "-- Пример\nSELECT '你好',\n    42;" || copied == "  second block\n\nlast line"
    );
}

#[gpui_kit::test]
fn grouped_exploration_calls_and_structured_edit_diff_jump_and_revert_work(
    cx: &mut TestAppContext,
) {
    let (directory, codex) = FakeCodex::new();
    let profile = offline_profile("Synthetic");
    let mut tab = SavedTab::new(1, Some(profile.id));
    tab.sql = "SELECT 1".into();
    let workspace = codex.workspace(Workspace {
        tabs: vec![tab],
        profiles: vec![profile],
        ..Workspace::default()
    });
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);

    app.send(cx, "Explore and edit SQL");
    app.wait_reply(cx, "Explored and appended");
    app.wait_editor(cx, "SELECT 1;\n\n-- Explored query\nSELECT 42 AS answer");
    app.wait_idle(cx);

    // Consecutive workspace-read-context + tab-read-sql collapse into one group.
    app.update(cx, |window, _| {
        assert!(crate::support::labelled(window, "Explored 2 steps").is_some());
        assert!(crate::support::labelled(window, "Tool Call: Read workspace").is_none());
        assert!(crate::support::labelled(window, "Tool Call: Read query").is_none());
    });
    app.click_labelled(cx, "Explored 2 steps");
    app.wait_until(
        cx,
        "expanded exploration children",
        REPLY_TIMEOUT,
        |window, _| {
            crate::support::labelled(window, "Tool Call: Read workspace").is_some()
                && crate::support::labelled(window, "Tool Call: Read query").is_some()
        },
    );

    // Expanding Append query shows the structured diff, Jump to query, and Revert edit.
    let append_card = app.update(cx, |window, _| {
        rows(window)
            .into_iter()
            .find_map(|(label, card)| {
                (label == "Tool Call: Append query")
                    .then_some(card)
                    .flatten()
            })
            .expect("Append query card should be visible")
    });
    app.click(
        cx,
        ElementId::Name(format!("assistant-tool-{append_card}").into()),
    );
    app.wait_for(
        cx,
        ElementId::Name(format!("assistant-tool-diff-{append_card}").into()),
    );
    app.update(cx, |window, _| {
        assert!(present(
            window,
            &ElementId::Name(format!("assistant-tool-jump-{append_card}").into())
        ));
        assert!(present(
            window,
            &ElementId::Name(format!("assistant-tool-revert-{append_card}").into())
        ));
    });

    // Jump to query focuses the editor and selects the appended SQL.
    app.click(
        cx,
        ElementId::Name(format!("assistant-tool-jump-{append_card}").into()),
    );
    app.press(cx, "secondary-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("SELECT 42 AS answer")
    );

    // Reverting restores the pre-edit SQL and marks the card reverted.
    app.click(
        cx,
        ElementId::Name(format!("assistant-tool-revert-{append_card}").into()),
    );
    app.wait_until(cx, "reverted editor SQL", REPLY_TIMEOUT, |window, _| {
        crate::support::assistant::editor_text(window).as_deref() == Some("SELECT 1")
    });
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, format!("assistant-tool-revert-{append_card}")).as_deref(),
            Some("Reverted")
        );
    });

    // A second edit whose post-edit SQL is modified by the user refuses to clobber.
    app.send(cx, "Write SELECT 2 into this tab");
    app.wait_until(cx, "second appended SQL", REPLY_TIMEOUT, |window, _| {
        crate::support::assistant::editor_text(window).is_some_and(|sql| sql.contains("SELECT 2"))
    });
    app.wait_idle(cx);
    let second_card = app.update(cx, |window, _| {
        rows(window)
            .into_iter()
            .rev()
            .find_map(|(label, card)| {
                (label == "Tool Call: Append query"
                    && card.as_deref() != Some(append_card.as_str()))
                .then_some(card)
                .flatten()
            })
            .expect("second Append query card should be visible")
    });
    app.click(cx, "sql-editor");
    app.press(cx, "secondary-a");
    app.type_sql(cx, "SELECT 999 AS user_edit");
    app.click(
        cx,
        ElementId::Name(format!("assistant-tool-{second_card}").into()),
    );
    app.wait_for(
        cx,
        ElementId::Name(format!("assistant-tool-revert-{second_card}").into()),
    );
    app.click(
        cx,
        ElementId::Name(format!("assistant-tool-revert-{second_card}").into()),
    );
    app.update(cx, |window, _| {
        assert_eq!(
            crate::support::assistant::editor_text(window).as_deref(),
            Some("SELECT 999 AS user_edit")
        );
    });
}

#[gpui_kit::test]
fn message_actions_copy_retry_and_fork_conversation_work(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let profile = offline_profile("Synthetic");
    let mut tab = SavedTab::new(1, Some(profile.id));
    tab.sql = "SELECT 'fork_source' AS origin".into();
    let workspace = codex.workspace(Workspace {
        tabs: vec![tab],
        profiles: vec![profile],
        ..Workspace::default()
    });
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);

    // Trigger a failed turn, then click Retry specifically on the error entry.
    app.send(cx, "Fail once then succeed");
    app.wait_until(cx, "transient error entry", REPLY_TIMEOUT, |window, _| {
        crate::support::labels(window)
            .iter()
            .any(|label| label.contains("Transient test error"))
    });
    app.wait_idle(cx);
    let error_id = app.update(cx, |window, _| {
        crate::support::elements(window)
            .into_iter()
            .filter_map(|el| {
                let id = el.path().last().map(|id| format!("{id:?}"))?;
                let name = id.trim_start_matches("Name(\"").trim_end_matches("\")");
                let uuid = name.strip_prefix("assistant-entry-")?;
                el.label()
                    .is_some_and(|label| label.contains("Transient test error"))
                    .then(|| uuid.to_owned())
            })
            .next()
            .expect("error entry should exist")
    });
    app.click(
        cx,
        ElementId::Name(format!("assistant-msg-retry-{error_id}").into()),
    );
    app.wait_reply(cx, "Recovered on retry");
    app.wait_idle(cx);

    // Copy message copies the raw Markdown of the assistant reply.
    let reply_id = app.update(cx, |window, _| {
        crate::support::elements(window)
            .into_iter()
            .filter_map(|el| {
                let id = el.path().last().map(|id| format!("{id:?}"))?;
                let name = id.trim_start_matches("Name(\"").trim_end_matches("\")");
                let uuid = name.strip_prefix("assistant-entry-")?;
                (el.label() == Some("Assistant: Recovered on retry")).then(|| uuid.to_owned())
            })
            .next()
            .expect("assistant reply entry should exist")
    });
    // Hover the assistant reply to reveal its message actions, then copy its raw Markdown.
    app.hover_labelled(cx, "Assistant: Recovered on retry");
    app.click(
        cx,
        ElementId::Name(format!("assistant-msg-copy-{reply_id}").into()),
    );
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("Recovered on retry")
    );

    // Fork from the assistant reply opens a new tab with copied SQL and
    // prior transcript prefix, and sends prior_conversation_prefix once.
    app.hover_labelled(cx, "Assistant: Recovered on retry");
    app.click(
        cx,
        ElementId::Name(format!("assistant-msg-fork-{reply_id}").into()),
    );
    app.wait_until(cx, "forked tab and title", REPLY_TIMEOUT, |window, _| {
        label(window, "assistant-conversation-title").is_some_and(|title| title.contains("(fork)"))
            && crate::support::assistant::editor_text(window).as_deref()
                == Some("SELECT 'fork_source' AS origin")
            && crate::support::labelled(window, "Assistant: Recovered on retry").is_some()
    });
    app.send(cx, "Report fork context");
    app.wait_reply(cx, "Fork prefix received:");
    app.wait_idle(cx);

    // A second turn in the forked conversation does NOT re-send fork_context.
    app.send(cx, "Report fork context");
    app.wait_reply(cx, "No fork prefix");
    app.wait_idle(cx);
}

#[gpui_kit::test]
fn composer_at_mentions_popup_and_context_injection(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let profile = offline_profile("Warehouse");
    let mut tab1 = SavedTab::new(1, Some(profile.id));
    tab1.title = "Active Tab".into();
    tab1.sql = "SELECT 1".into();
    let mut tab2 = SavedTab::new(2, Some(profile.id));
    tab2.title = "Revenue Report".into();
    tab2.sql = "SELECT SUM(amount) FROM revenue".into();
    let workspace = codex.workspace(Workspace {
        tabs: vec![tab1, tab2],
        profiles: vec![profile],
        ..Workspace::default()
    });
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);

    // Typing `@tab:` opens the mention popup with both open tabs.
    app.type_message(cx, "Report mentioned items @tab:");
    app.wait_for(cx, "assistant-mention-popup");

    // Blurring the composer hides the popup; refocusing restores it.
    app.click(cx, "sql-editor");
    app.wait_until(
        cx,
        "mention popup hidden on blur",
        REPLY_TIMEOUT,
        |window, _| label(window, "assistant-mention-popup").is_none(),
    );
    app.click(cx, "assistant-composer");
    app.wait_for(cx, "assistant-mention-popup");

    // Pressing Escape dismisses the popup while keeping focus in the composer.
    app.press(cx, "escape");
    app.wait_until(cx, "mention popup dismissed", REPLY_TIMEOUT, |window, _| {
        label(window, "assistant-mention-popup").is_none()
    });

    // Continuing to type without re-focusing proves Escape kept focus in the
    // composer and re-opens the popup; Down selects Revenue Report, and Enter
    // accepts the suggestion WITHOUT submitting the message.
    app.update(cx, |window, cx| {
        gpui_kit::test::TestWindowExt::input(window, "Rev", cx);
    });
    app.wait_for(cx, "assistant-mention-popup");
    app.press(cx, "enter");
    app.wait_until(
        cx,
        "mention token inserted without sending",
        REPLY_TIMEOUT,
        |window, _| {
            label(window, "assistant-mention-popup").is_none()
                && crate::support::assistant::composer_text(window).as_deref()
                    == Some("Report mentioned items @tab:\"Revenue Report\"")
        },
    );

    // Pressing Enter again submits the message with `mentioned_items` attached.
    app.press(cx, "enter");
    app.wait_reply(
        cx,
        "Mentioned tabs=['Revenue Report'] sql=['SELECT SUM(amount) FROM revenue']",
    );
    app.wait_idle(cx);
}

#[gpui_kit::test]
fn mention_popup_scrolls_without_scrolling_transcript_and_omits_table_cols_and_hex(
    cx: &mut TestAppContext,
) {
    let (directory, codex) = FakeCodex::new();
    let warehouse = offline_profile("Warehouse");
    let analytics = offline_profile("Analytics");

    // Seed a cached catalog with 20 tables (with columns) on Warehouse.
    let mut catalog = qrow::catalog::Catalog::new(&warehouse);
    catalog.apply_schemas(
        vec!["public".into()],
        &qrow::model::CatalogSettings::default(),
        1,
    );
    let relations: Vec<qrow::catalog::RelationEntry> = (0..20)
        .map(|i| qrow::catalog::RelationEntry {
            name: format!("tbl_{i:02}"),
            kind: qrow::catalog::RelationKind::Table,
            comment: None,
        })
        .collect();
    catalog.apply_relations("public", None, relations, 1);
    let cols: std::collections::BTreeMap<String, Vec<qrow::catalog::CatalogColumn>> = (0..20)
        .map(|i| {
            (
                format!("tbl_{i:02}"),
                vec![qrow::catalog::CatalogColumn {
                    name: "id".into(),
                    data_type: "BIGINT".into(),
                    comment: None,
                }],
            )
        })
        .collect();
    catalog.apply_columns("public", None, cols, 1);
    let cache = qrow::storage::catalog_cache_path(directory.path(), warehouse.id);
    qrow::storage::save_catalog(&cache, &catalog).unwrap();

    // Both connections have a tab titled "Query 1".
    let mut wh_tab = SavedTab::new(1, Some(warehouse.id));
    wh_tab.title = "Query 1".into();
    wh_tab.sql = "SELECT 'warehouse'".into();
    let mut an_tab = SavedTab::new(1, Some(analytics.id));
    an_tab.title = "Query 1".into();
    an_tab.sql = "SELECT 'analytics'".into();

    let workspace = codex.workspace(Workspace {
        profiles: vec![warehouse, analytics],
        tabs: vec![wh_tab, an_tab],
        ..Workspace::default()
    });
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);

    // Populate a tall transcript so we can prove scrolling the popup does not scroll it.
    for i in 0..4 {
        app.send(cx, &format!("Explain table {i}"));
        app.wait_reply(cx, "I can help with this query");
        app.wait_idle(cx);
    }

    // 1. Typing `@` surfaces open query tabs FIRST (current connection first,
    // then other connections with connection name) ahead of catalog tables.
    app.type_message(cx, "Report mentioned items @");
    app.wait_for(cx, "assistant-mention-popup");
    app.update(cx, |window, _| {
        assert_eq!(
            label(window, "assistant-mention-item-0").as_deref(),
            Some("Query 1")
        );
        assert_eq!(
            label(window, "assistant-mention-item-1").as_deref(),
            Some("Query 1 (Analytics)")
        );
    });
    // Accepting item 0 inserts clean `@tab:"Query 1"` with NO trailing space.
    app.press(cx, "enter");
    app.wait_until(
        cx,
        "clean current-connection @tab token inserted",
        REPLY_TIMEOUT,
        |window, _| {
            let text = crate::support::assistant::composer_text(window);
            text.as_deref() == Some("Report mentioned items @tab:\"Query 1\"")
        },
    );
    // Also mention the cross-connection Analytics tab via `@tab:` -> Down -> Enter.
    app.update(cx, |window, cx| {
        gpui_kit::test::TestWindowExt::input(window, " and @tab:", cx);
    });
    app.wait_for(cx, "assistant-mention-popup");
    app.press(cx, "down");
    app.press(cx, "enter");
    app.wait_until(
        cx,
        "clean cross-connection @tab token inserted",
        REPLY_TIMEOUT,
        |window, _| {
            let text = crate::support::assistant::composer_text(window);
            text.as_deref()
                == Some("Report mentioned items @tab:\"Query 1\" and @tab:\"Query 1 (Analytics)\"")
        },
    );
    app.press(cx, "enter");
    app.wait_reply(
        cx,
        "Mentioned tabs=['Query 1', 'Query 1'] sql=[\"SELECT 'warehouse'\", \"SELECT 'analytics'\"]",
    );
    app.wait_idle(cx);

    // 2. Typing `@public.` shows tables WITHOUT "table" or "cols" text, and scrolling
    // inside the popup moves the popup items without scrolling the transcript behind it.
    app.type_message(cx, "@public.");
    app.wait_for(cx, "assistant-mention-popup");
    app.wait_for(cx, "assistant-mention-item-0");
    let before_top = app.update(cx, |window, _| {
        let item0 = label(window, "assistant-mention-item-0").unwrap();
        assert_eq!(item0, "public.tbl_00");
        assert!(!item0.contains("table") && !item0.contains("cols"));
        assert!(window.try_find("assistant-mention-item-19").is_some());
        crate::support::bounds_of(window, "assistant-mention-item-0").top()
    });
    app.update(cx, |window, cx| {
        window.scroll(
            "assistant-mention-popup",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-160.))),
            cx,
        );
    });
    app.settle(cx);
    let after_down = app.update(cx, |window, _| {
        let after_top = crate::support::bounds_of(window, "assistant-mention-item-0").top();
        assert!(
            after_top < before_top,
            "Expected mention popup to scroll down (before={before_top:?}, after={after_top:?})"
        );
        after_top
    });
    // Scrolling back up (past the top of the popup) must scroll the popup back
    // to the top without leaking wheel events to the transcript behind it.
    app.update(cx, |window, cx| {
        window.scroll(
            "assistant-mention-popup",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(400.))),
            cx,
        );
    });
    app.settle(cx);
    app.update(cx, |window, _| {
        let after_up = crate::support::bounds_of(window, "assistant-mention-item-0").top();
        assert!(
            after_up > after_down,
            "Expected mention popup to scroll back up (down={after_down:?}, up={after_up:?})"
        );
        assert!(
            crate::support::labelled(window, "Jump to latest").is_none(),
            "Scrolling up over the mention popup must not scroll the transcript behind it"
        );
    });

    // Accepting an unquoted table mention inserts no trailing space and keeps
    // the popup closed so trailing punctuation (like `?`) works naturally.
    app.press(cx, "enter");
    app.wait_until(
        cx,
        "unquoted table mention accepted without trailing space",
        REPLY_TIMEOUT,
        |window, _| {
            label(window, "assistant-mention-popup").is_none()
                && crate::support::assistant::composer_text(window).as_deref()
                    == Some("@public.tbl_00")
        },
    );
    app.update(cx, |window, cx| {
        gpui_kit::test::TestWindowExt::input(window, "?", cx);
    });
    app.wait_until(
        cx,
        "question mark appended cleanly",
        REPLY_TIMEOUT,
        |window, _| {
            crate::support::assistant::composer_text(window).as_deref() == Some("@public.tbl_00?")
        },
    );
}

#[gpui_kit::test]
fn sent_messages_render_mentions_as_inline_chips(cx: &mut TestAppContext) {
    let (directory, codex) = FakeCodex::new();
    let warehouse = offline_profile("Warehouse");
    let spire_dev = offline_profile("spire (dev)");

    let mut catalog = qrow::catalog::Catalog::new(&warehouse);
    catalog.apply_schemas(
        vec!["public".into()],
        &qrow::model::CatalogSettings::default(),
        1,
    );
    catalog.apply_relations(
        "public",
        None,
        vec![qrow::catalog::RelationEntry {
            name: "orders".into(),
            kind: qrow::catalog::RelationKind::Table,
            comment: None,
        }],
        1,
    );
    let cache = qrow::storage::catalog_cache_path(directory.path(), warehouse.id);
    qrow::storage::save_catalog(&cache, &catalog).unwrap();

    let mut wh_tab = SavedTab::new(1, Some(warehouse.id));
    wh_tab.title = "Query 1".into();
    wh_tab.sql = "SELECT 1".into();
    let mut spire_tab = SavedTab::new(1, Some(spire_dev.id));
    spire_tab.title = "Query 1".into();
    spire_tab.sql = "SELECT 42".into();
    let mut quoted_tab = SavedTab::new(2, Some(warehouse.id));
    quoted_tab.title = "Sales \"East\"".into();
    quoted_tab.sql = "SELECT 99".into();

    let workspace = codex.workspace(Workspace {
        profiles: vec![warehouse, spire_dev],
        tabs: vec![wh_tab, spire_tab, quoted_tab],
        ..Workspace::default()
    });
    let app = TestApp::launch_in(cx, directory, workspace, MemoryCredentials::default());
    app.open_assistant(cx);

    // Pick cross-connection tab `Query 1` on `spire (dev)` and escaped-quote tab
    // `Sales "East"`, plus manually reference `@public.orders`, bold `**@tab:"Query 1"**`,
    // unresolved `@tab:Missing`/`@alex`, and inline code `` `@public.orders` ``.
    app.type_message(cx, "Compare @tab:");
    app.wait_for(cx, "assistant-mention-popup");
    app.press(cx, "down");
    app.press(cx, "down");
    app.press(cx, "enter");
    app.wait_until(
        cx,
        "cross-connection tab token inserted",
        REPLY_TIMEOUT,
        |window, _| {
            crate::support::assistant::composer_text(window).as_deref()
                == Some("Compare @tab:\"Query 1 (spire (dev))\"")
        },
    );
    app.update(cx, |window, cx| {
        gpui_kit::test::TestWindowExt::input(window, " and @tab:Sales", cx);
    });
    app.wait_for(cx, "assistant-mention-popup");
    app.press(cx, "enter");
    app.wait_until(
        cx,
        "escaped-quote tab token inserted",
        REPLY_TIMEOUT,
        |window, _| {
            crate::support::assistant::composer_text(window).as_deref()
                == Some("Compare @tab:\"Query 1 (spire (dev))\" and @tab:\"Sales \\\"East\\\"\"")
        },
    );
    app.update(cx, |window, cx| {
        gpui_kit::test::TestWindowExt::input(
            window,
            " with @public.orders, ping @alex, ignore @tab:Missing and `@public.orders`",
            cx,
        );
    });
    app.click(cx, "assistant-send");
    app.wait_reply(cx, "I can help with this query");
    app.wait_idle(cx);

    app.wait_until(
        cx,
        "inline reference chips rendered in sent user message",
        REPLY_TIMEOUT,
        |window, _| {
            let mut chips: Vec<(f32, f32, String)> = crate::support::elements(window)
                .into_iter()
                .filter_map(|node| {
                    let id = node.path().last().map(|id| format!("{id:?}"))?;
                    let name = id.trim_start_matches("Name(\"").trim_end_matches("\")");
                    name.starts_with("assistant-mention-chip-").then(|| {
                        let bounds = node.bounds();
                        (
                            f32::from(bounds.top()),
                            f32::from(bounds.left()),
                            node.label().unwrap_or_default().to_owned(),
                        )
                    })
                })
                .collect();
            chips.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
            let labels: Vec<String> = chips.into_iter().map(|(_, _, label)| label).collect();
            labels
                == vec![
                    "Query 1 · spire (dev)".to_owned(),
                    "Sales \"East\"".to_owned(),
                    "public.orders".to_owned(),
                ]
        },
    );

    // Hover the user message to reveal actions, then Copy message copies the exact raw text.
    let (user_label, copy_id) = app.update(cx, |window, _| {
        crate::support::elements(window)
            .into_iter()
            .filter_map(|node| {
                let id = node.path().last().map(|id| format!("{id:?}"))?;
                let name = id.trim_start_matches("Name(\"").trim_end_matches("\")");
                let uuid = name.strip_prefix("assistant-entry-")?;
                node.label()
                    .filter(|label| label.starts_with("You: Compare @tab:"))
                    .map(|label| (label.to_owned(), format!("assistant-msg-copy-{uuid}")))
            })
            .next()
            .expect("user message copy button")
    });
    app.hover_labelled(cx, &user_label);
    app.click(cx, ElementId::Name(copy_id.into()));
    app.settle(cx);
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(
            "Compare @tab:\"Query 1 (spire (dev))\" and @tab:\"Sales \\\"East\\\"\" with @public.orders, ping @alex, ignore @tab:Missing and `@public.orders`"
        )
    );

    // Leading escaped punctuation + HTML entities (`\&amp; &lt;`) still render
    // the trailing `@public.orders` chip through real `markdown-rs` parsing.
    app.send(cx, r"\&amp; &lt; @public.orders");
    app.wait_until(
        cx,
        "escaped-start entity message renders public.orders chip",
        REPLY_TIMEOUT,
        |window, _| {
            let public_orders_chips = crate::support::elements(window)
                .into_iter()
                .filter(|node| {
                    let id = node.path().last().map(|id| format!("{id:?}"));
                    id.as_deref()
                        .and_then(|s| s.strip_prefix("Name(\""))
                        .and_then(|s| s.strip_suffix("\")"))
                        .is_some_and(|name| name.starts_with("assistant-mention-chip-"))
                        && node.label() == Some("public.orders")
                })
                .count();
            public_orders_chips == 2
        },
    );
    app.wait_idle(cx);
}
