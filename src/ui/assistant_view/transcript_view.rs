//! The rows of the conversation transcript.
use super::*;
use gpui_kit::base::{Easing, text::TextViewMotion};
use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownExtensions, MarkdownNode, MarkdownParseContext,
    MarkdownPlugin, TextViewState, markdown_ast,
};
use gpui_kit::component::tooltip::Tooltip;

const MENTION_NODE_NAME: &str = "qrow-mention";

struct MentionMarkdownPlugin {
    /// Resolved mentions keyed by their exact UTF-8 byte range in the full
    /// message text (sorted, non-overlapping).
    spans: Vec<(Range<usize>, RenderedMention)>,
    max_chip_width: Pixels,
}

impl MarkdownPlugin for MentionMarkdownPlugin {
    fn name(&self) -> &str {
        MENTION_NODE_NAME
    }

    fn parse(
        &self,
        _node: &markdown_ast::Node,
        _cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        None
    }

    fn parse_inline_text(
        &self,
        text: &str,
        cx: &MarkdownParseContext<'_>,
    ) -> Vec<(Range<usize>, MarkdownNode)> {
        let Some(node_range) = cx.text_range() else {
            return Vec::new();
        };
        let exact_source = cx.text_source() == Some(text);
        let mut out: Vec<(Range<usize>, MarkdownNode)> = Vec::new();
        let mut cursor = 0;

        for (span, rendered) in &self.spans {
            if span.end <= node_range.start {
                continue;
            }
            if span.start >= node_range.end {
                break;
            }
            if span.start < node_range.start || span.end > node_range.end {
                continue;
            }
            let mapped_range = if exact_source {
                let start = span.start - node_range.start;
                let end = span.end - node_range.start;
                (start >= cursor
                    && end <= text.len()
                    && text.is_char_boundary(start)
                    && text.is_char_boundary(end))
                .then_some(start..end)
            } else {
                let decoded = unescape_commonmark_punctuation(&rendered.raw_token);
                let mut found = None;
                let mut search_from = cursor;
                while let Some(rel) = text[search_from..].find(decoded.as_str()) {
                    let start = search_from + rel;
                    let end = start + decoded.len();
                    let valid_before = text[..start]
                        .chars()
                        .next_back()
                        .is_none_or(is_allowed_before_mention);
                    let valid_after = text[end..]
                        .chars()
                        .next()
                        .is_none_or(is_allowed_after_mention_alias);
                    if valid_before && valid_after {
                        found = Some(start..end);
                        break;
                    }
                    search_from = start + 1;
                }
                found
            };
            if let Some(mapped) = mapped_range {
                cursor = mapped.end;
                let node = MarkdownNode::new(MENTION_NODE_NAME, rendered.clone())
                    .text(rendered.raw_token.clone())
                    .markdown(rendered.raw_token.clone())
                    .accessibility_label(rendered.accessible_label.clone());
                out.push((mapped, node));
            }
        }
        out
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let rendered = node.data::<RenderedMention>()?;
        let tokens = cx.theme().semantic_tokens();
        let is_dark = cx.theme().is_dark();

        let label = rendered.label.replace(['\r', '\n'], " ");
        let detail = rendered
            .detail
            .as_deref()
            .map(|detail| detail.replace(['\r', '\n'], " "));

        let chip_font_size = (context.font_size() * 0.93).max(px(11.));
        let icon_size = (chip_font_size * 0.95).round();
        let mut label_style = context.text_style().clone();
        label_style.font_weight = FontWeight::MEDIUM;
        let sample = window.text_system().shape_line(
            "Ag".into(),
            chip_font_size,
            &[label_style.to_run(2)],
            None,
        );
        let text_height = sample.ascent + sample.descent;
        let chip_height = (context.line_height() - px(3.)).max((text_height + px(3.)).ceil());
        let baseline = (chip_height + sample.ascent - sample.descent) / 2.;

        let label_width = window
            .text_system()
            .shape_line(
                label.clone().into(),
                chip_font_size,
                &[label_style.to_run(label.len())],
                None,
            )
            .width;
        let detail_max_width = (self.max_chip_width * 0.42).min(px(140.));
        let (detail_width, detail_truncated) = match &detail {
            Some(detail) => {
                let mut detail_style = context.text_style().clone();
                detail_style.font_weight = FontWeight::NORMAL;
                let width = window
                    .text_system()
                    .shape_line(
                        detail.clone().into(),
                        chip_font_size,
                        &[detail_style.to_run(detail.len())],
                        None,
                    )
                    .width;
                (width, width > detail_max_width)
            }
            None => (Pixels::ZERO, false),
        };
        let chrome = px(14.)
            + icon_size
            + px(4.)
            + if detail.is_some() {
                px(16.)
            } else {
                Pixels::ZERO
            };
        let truncated = detail_truncated
            || (chrome + label_width + detail_width.min(detail_max_width)) > self.max_chip_width;

        let bg = tokens
            .colors
            .background
            .opacity(if is_dark { 0.55 } else { 0.85 });
        let border = tokens
            .colors
            .border
            .opacity(if is_dark { 0.7 } else { 0.85 });

        let chip_id = node.source_range().map_or_else(
            || {
                let mut hash: u64 = 0xcbf29ce484222325;
                for &byte in node.as_text().as_bytes() {
                    hash ^= u64::from(byte);
                    hash = hash.wrapping_mul(0x100000001b3);
                }
                hash as usize
            },
            |range| range.start,
        );
        let tooltip_text: SharedString = rendered.accessible_label.clone().into();
        let chip = h_flex()
            .id(SharedString::from(format!(
                "assistant-mention-chip-{chip_id}"
            )))
            .test_support()
            .aria_label(rendered.accessible_label.clone())
            .h(chip_height)
            .max_w(self.max_chip_width)
            .px_1p5()
            .gap_1()
            .items_center()
            .rounded(tokens.radius.sm)
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_size(chip_font_size)
            .line_height(chip_height)
            .when(truncated, |chip| {
                chip.tooltip(move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx))
            })
            .child(
                Icon::new(rendered.icon)
                    .size(icon_size)
                    .flex_shrink_0()
                    .text_color(tokens.colors.muted_foreground),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tokens.colors.foreground)
                    .child(label),
            )
            .when_some(detail, |chip, detail| {
                chip.child(
                    div()
                        .flex_shrink_0()
                        .text_color(tokens.colors.muted_foreground.opacity(0.6))
                        .child("·"),
                )
                .child(
                    div()
                        .min_w_0()
                        .max_w(detail_max_width)
                        .truncate()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(tokens.colors.muted_foreground)
                        .child(detail),
                )
            });
        Some(InlineElement::new(chip).with_baseline(baseline))
    }
}

/// The selection order of the row at `index`, with room for up to 1,023 child
/// tool details inside an exploration group. `shift` counts the rows that
/// loaded above the first rows, so that a row keeps its order when older
/// messages load. The orders start high, after the orders that other text in
/// the window takes from the order in which it paints.
pub(super) fn selection_order(index: usize, shift: i64) -> u64 {
    ((1_i64 << 40) + 1024 * (index as i64 - shift)) as u64
}

/// The text views of the messages that the transcript draws.
///
/// A message keeps its view while the window has a text selection. A
/// selection that starts in a message then keeps its start, and copies the
/// text of messages that scrolled out of the list. Without a selection, only
/// the views that the last render drew stay.
#[derive(Default)]
pub(super) struct MessageViews {
    /// Each view, with the render that drew it last.
    views: HashMap<Uuid, (Entity<TextViewState>, u64)>,
    render: u64,
}

impl MessageViews {
    /// Starts a render of the transcript.
    pub(super) fn begin_render(&mut self, has_selection: bool) {
        self.render += 1;
        if !has_selection {
            let last = self.render - 1;
            self.views.retain(|_, (_, drawn)| *drawn >= last);
        }
    }

    /// The view of the entry `id`, for this render. A new view starts with
    /// the text of `text`, so that text which is already there does not
    /// fade in as if it streamed in.
    pub(super) fn view(
        &mut self,
        id: Uuid,
        text: impl FnOnce(&App) -> SharedString,
        cx: &mut App,
    ) -> Entity<TextViewState> {
        let render = self.render;
        let (view, drawn) = self.views.entry(id).or_insert_with(|| {
            let text = text(cx);
            (cx.new(|cx| TextViewState::markdown(&text, cx)), render)
        });
        *drawn = render;
        view.clone()
    }
}

/// One row of the transcript list. `index` is the place of the row, and
/// `order` orders its text in a selection. A message shows its text in
/// `view`.
#[allow(clippy::too_many_arguments)]
pub(super) fn transcript_row(
    qrow: &Qrow,
    handle: &WeakEntity<Qrow>,
    row: Row,
    index: usize,
    order: u64,
    view: Option<&Entity<TextViewState>>,
    pane: &WeakEntity<AssistantPane>,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let shown = qrow.shown_conversation();
    match row {
        Row::Older => {
            let run = shown.run;
            Button::new("assistant-load-older")
                .ghost()
                .small()
                .label("Load older messages")
                .disabled(run.is_some_and(|run| {
                    run.loading_older || run.active_turn.is_some() || run.pending_query.is_some()
                }))
                .on_click(on_qrow(handle, |this, _, _, cx| {
                    this.load_older_assistant_messages(cx)
                }))
                .into_any_element()
        }
        Row::Working => working_entry(qrow, cx),
        Row::ExplorationGroup {
            anchor_id,
            count,
            expanded,
            ..
        } => {
            let Some(entries) = shown.group_entries(anchor_id, count) else {
                return div().into_any_element();
            };
            let thread = shown.thread.as_deref().unwrap_or("");
            exploration_group_row(
                qrow, handle, thread, order, anchor_id, expanded, entries, cx,
            )
        }
        Row::Entry { id, .. } => {
            // The rows before the entries hold at most the button.
            let offset = usize::from(
                shown
                    .thread
                    .as_ref()
                    .is_some_and(|thread| qrow.assistant_state.older_cursors.contains_key(thread)),
            );
            let Some(entry) = shown.entry(id, index.saturating_sub(offset)) else {
                return div().into_any_element();
            };
            let thread = shown.thread.as_deref().unwrap_or("");
            match &entry.tool {
                Some(tool) => div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .opacity(entry_opacity(qrow, entry, pane, window, cx))
                    .child(tool_entry(qrow, handle, thread, order, entry, tool, cx))
                    .into_any_element(),
                None if entry.speaker == Speaker::Assistant
                    && entry.shown_text().trim().is_empty()
                    && (entry.revealing()
                        || shown.run.is_some_and(|run| {
                            run.active_turn
                                .as_deref()
                                .is_some_and(|turn| entry.turn_id.as_deref() == Some(turn))
                        }))
                    && shown.entries.last().is_some_and(|last| last.id == entry.id) =>
                {
                    working_entry(qrow, cx)
                }
                None => match view {
                    Some(view) => {
                        message_entry(qrow, handle, &shown, entry, view, order, pane, window, cx)
                    }
                    None => div().into_any_element(),
                },
            }
        }
    }
}

/// The status occupies the first reply line until its first word is ready.
fn working_entry(qrow: &Qrow, cx: &App) -> AnyElement {
    Message::new()
        .flex_shrink_0()
        .alignment(MessageAlignment::Start)
        .content(
            MessageContent::new().bubble(
                Bubble::new().with_variant(BubbleVariant::Ghost).child(
                    div()
                        .id("assistant-working")
                        .test_support()
                        .role(Role::Status)
                        .aria_label("Assistant is working")
                        .font_family(qrow.settings.assistant_font_family.clone())
                        .text_size(qrow.ui_px(qrow.settings.assistant_font_size))
                        .line_height(relative(qrow.settings.assistant_line_height))
                        .child(
                            ShimmerText::new("Working…").text_color(cx.theme().muted_foreground),
                        ),
                ),
            ),
        )
        .into_any_element()
}

fn entry_opacity(
    qrow: &Qrow,
    entry: &TranscriptEntry,
    pane: &WeakEntity<AssistantPane>,
    window: &mut Window,
    cx: &App,
) -> f32 {
    entry
        .appearance_started()
        .filter(|_| {
            !cx.reduce_motion()
                && (qrow.settings.smooth_transitions
                    || entry.speaker == Speaker::Assistant
                        && qrow.settings.assistant_buffer_replies)
        })
        .map_or(1., |started| {
            let duration = cx.theme().motion_tokens().duration_slow;
            if duration.is_zero() {
                return 1.;
            }
            let elapsed = cx
                .background_executor()
                .now()
                .saturating_duration_since(started);
            let progress = (elapsed.as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.);
            if progress < 1. {
                // Keep the fade tied to the pane that owns these virtual rows.
                let pane = pane.clone();
                window.on_next_frame(move |_, cx| {
                    let _ = pane.update(cx, |_, cx| cx.notify());
                });
            }
            Easing::EaseInOut.sample(progress)
        })
}

/// A message, a reply, or an error.
#[allow(clippy::too_many_arguments)]
fn message_entry(
    qrow: &Qrow,
    handle: &WeakEntity<Qrow>,
    shown: &Shown<'_>,
    entry: &TranscriptEntry,
    view: &Entity<TextViewState>,
    order: u64,
    pane: &WeakEntity<AssistantPane>,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let opacity = entry_opacity(qrow, entry, pane, window, cx);
    let mut table_style = StyleRefinement::default();
    table_style.overflow.x = Some(Overflow::Scroll);
    let entry_id = entry.id;
    let rendered_mentions = if entry.speaker == Speaker::User {
        resolve_rendered_mentions(qrow, shown.thread.as_deref(), entry)
    } else {
        RenderedMentions::default()
    };
    let user_extensions = (entry.speaker == Speaker::User).then(|| {
        let mut extensions = MarkdownExtensions::default().line_breaks();
        if !rendered_mentions.spans.is_empty() {
            let pane_width = pane
                .upgrade()
                .and_then(|pane| pane.read(cx).layout_width)
                .unwrap_or_else(|| qrow.assistant_width(window.viewport_size().width));
            let narrow = pane_width < qrow.ui_px(600.);
            let thread_list_width = pane
                .upgrade()
                .filter(|pane| {
                    !narrow && show_thread_list(narrow, pane.read(cx).thread_list_override)
                })
                .map_or(Pixels::ZERO, |_| qrow.ui_px(230.));
            let transcript_width = (pane_width - thread_list_width).max(qrow.ui_px(220.));
            let bubble_inner_width = ((transcript_width - qrow.ui_px(102.)) * 0.8
                - qrow.ui_px(24.))
            .max(qrow.ui_px(120.));
            let max_chip_width = bubble_inner_width.min(qrow.ui_px(480.));
            extensions = extensions
                .plugin(MentionMarkdownPlugin {
                    spans: rendered_mentions.spans,
                    max_chip_width,
                })
                .parser_revision(rendered_mentions.revision);
        }
        extensions
    });
    let content = TextView::markdown(
        format!("assistant-markdown-{}", entry.id),
        entry.shown_text().clone(),
    )
    .state(view)
    .document_order(order)
    .virtual_row()
    // Each word that a streamed reply shows fades in.
    .stream_fade(opacity == 1.)
    .when(qrow.settings.smooth_transitions && opacity == 1., |view| {
        view.motion(
            TextViewMotion::default()
                .with_stream_fade(cx.theme().motion_tokens().duration_slow)
                .with_stream_fade_easing(Easing::EaseInOut),
        )
    })
    // A line break that you type in a message stays a line break, and `@`
    // references render as inline chips. Replies keep standard Markdown rules.
    .when_some(user_extensions, |view, extensions| {
        view.markdown_extensions(extensions)
    })
    .when(entry.speaker == Speaker::Assistant, |view| {
        view.code_block_actions(move |block, _, _| {
            let code = block.code();
            Button::new(format!(
                "assistant-copy-code-{entry_id}-{}",
                block.span.map_or(0, |span| span.start)
            ))
            .ghost()
            .small()
            .icon(IconName::Copy)
            .accessibility_label("Copy code")
            .tooltip("Copy code")
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()));
                window.push_notification(
                    crate::ui::toast::notice(
                        crate::ui::toast::NotificationType::Success,
                        "code-copied",
                        "Code copied",
                        None,
                    ),
                    cx,
                );
            })
        })
    })
    .style(
        TextViewStyle::default()
            .table(table_style)
            // Leave a header for the block action so it cannot cover code.
            .code_block(if entry.speaker == Speaker::Assistant {
                StyleRefinement::default().pt_10()
            } else {
                StyleRefinement::default()
            }),
    )
    .font_family(qrow.settings.assistant_font_family.clone())
    .text_size(qrow.ui_px(qrow.settings.assistant_font_size))
    .line_height(relative(qrow.settings.assistant_line_height))
    .min_w_0()
    .max_w_full()
    .when(entry.speaker == Speaker::Error, |view| {
        view.text_color(cx.theme().semantic_tokens().colors.destructive)
    });
    let alignment = if entry.speaker == Speaker::User {
        MessageAlignment::End
    } else {
        MessageAlignment::Start
    };
    let variant = match entry.speaker {
        Speaker::User => BubbleVariant::Tinted,
        Speaker::Assistant => BubbleVariant::Ghost,
        Speaker::Activity => BubbleVariant::Outline,
        Speaker::Error => BubbleVariant::Destructive,
    };
    // Give every level a definite width before Markdown measures its wrapped
    // height. A shrink-to-fit bubble measures a table at one width and draws
    // it at another, so the transcript clips it. Replies use the full width,
    // as tool cards do.
    let full_width = entry.speaker != Speaker::User;
    let is_streaming_reply =
        entry.speaker == Speaker::Assistant && (!entry.reply_complete() || entry.revealing());
    let in_transcript = shown
        .entries
        .iter()
        .any(|candidate| candidate.id == entry.id);
    let can_retry_thread = shown.thread.as_deref().is_some_and(|thread| {
        matches!(qrow.assistant_state.status, Status::Ready)
            && qrow.conversation_runs(thread)
            && !qrow.thread_status(thread).busy()
    });
    let retry_prompt = if can_retry_thread {
        match entry.speaker {
            Speaker::User => {
                let text = entry.text();
                (!text.trim().is_empty()).then(|| text.to_owned())
            }
            Speaker::Error => entry.retry_prompt().map(str::to_owned),
            Speaker::Assistant | Speaker::Activity => None,
        }
    } else {
        None
    };
    let can_fork = in_transcript
        && matches!(entry.speaker, Speaker::User | Speaker::Assistant)
        && !is_streaming_reply;
    let show_actions = !is_streaming_reply && !entry.text().trim().is_empty();
    let copy_text = entry.text().to_owned();
    let copy_label = if entry.speaker == Speaker::Error {
        "Copy error"
    } else {
        "Copy message"
    };
    let copy_toast = if entry.speaker == Speaker::Error {
        "Error copied"
    } else {
        "Message copied"
    };
    let is_error = entry.speaker == Speaker::Error;
    let is_user = entry.speaker == Speaker::User;
    let starts_with_code_block = !is_user && entry.text().trim_start().starts_with("```");
    let popover_bg = cx.theme().popover.opacity(0.94);
    let border_color = cx.theme().border;
    let retry_mentions = entry.mentions().to_vec();
    let style_action = move |button: Button| {
        if is_error {
            button
        } else if is_user {
            button
                .opacity(0.0)
                .group_hover("assistant-msg", |style| style.opacity(1.0))
                .focus_visible(|style| style.opacity(1.0))
        } else {
            button
                .bg(popover_bg)
                .border_1()
                .border_color(border_color)
                .opacity(0.0)
                .group_hover("assistant-msg", |style| style.opacity(1.0))
                .focus_visible(|style| style.opacity(1.0))
        }
    };
    let actions = show_actions.then(|| {
        let retry_thread = shown.thread.clone();
        let fork_thread = shown.thread.clone();
        h_flex()
            .flex_shrink_0()
            .gap_0p5()
            .when(is_error, |row| row.pt_0p5().gap_1())
            .when(!is_error && is_user, |row| {
                row.w(qrow.ui_px(66.)).justify_end()
            })
            .when(!is_error && !is_user && starts_with_code_block, |row| {
                row.absolute().bottom_0p5().right_1()
            })
            .when(!is_error && !is_user && !starts_with_code_block, |row| {
                row.absolute().top_0p5().right_1()
            })
            .child(style_action(
                Button::new(format!("assistant-msg-copy-{entry_id}"))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Copy)
                    .accessibility_label(copy_label)
                    .tooltip(copy_label)
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                        window.push_notification(
                            crate::ui::toast::notice(
                                crate::ui::toast::NotificationType::Success,
                                "assistant-message-copied",
                                copy_toast,
                                None,
                            ),
                            cx,
                        );
                    }),
            ))
            .when_some(retry_prompt.zip(retry_thread), |row, (prompt, thread)| {
                let retry_mentions = retry_mentions.clone();
                row.child(style_action(
                    Button::new(format!("assistant-msg-retry-{entry_id}"))
                        .ghost()
                        .xsmall()
                        .icon(AssetIconName::RefreshCw)
                        .when(is_error, |btn| btn.label("Retry"))
                        .accessibility_label("Retry")
                        .tooltip("Retry")
                        .on_click(on_qrow(handle, move |this, _, window, cx| {
                            this.retry_assistant_message(
                                &thread,
                                prompt.clone(),
                                retry_mentions.clone(),
                                window,
                                cx,
                            );
                        })),
                ))
            })
            .when(can_fork, |row| {
                row.child(style_action(
                    Button::new(format!("assistant-msg-fork-{entry_id}"))
                        .ghost()
                        .xsmall()
                        .icon(AssetIconName::GitBranch)
                        .accessibility_label("Fork conversation from here")
                        .tooltip("Fork conversation from here")
                        .on_click(on_qrow(handle, move |this, _, window, cx| {
                            this.fork_assistant_conversation(
                                fork_thread.as_deref(),
                                entry_id,
                                window,
                                cx,
                            );
                        })),
                ))
            })
    });
    let message = Message::new()
        .flex_shrink_0()
        .opacity(opacity)
        .alignment(alignment)
        .content(
            MessageContent::new()
                .map(|content| {
                    if full_width {
                        content.w_full()
                    } else {
                        content.w(relative(0.8))
                    }
                })
                .bubble(
                    Bubble::new()
                        .with_variant(variant)
                        .max_w_full()
                        .when(full_width, |bubble| bubble.w_full())
                        .content(
                            BubbleContent::new()
                                .text_base()
                                .when(full_width, |content| content.w_full()),
                        )
                        .child(
                            div()
                                .id(format!("assistant-entry-{}", entry.id))
                                .test_support()
                                .role(Role::Paragraph)
                                .aria_label(entry.label())
                                .whitespace_normal()
                                .child(content),
                        ),
                ),
        );
    if is_error {
        v_flex()
            .group("assistant-msg")
            .flex_shrink_0()
            .w_full()
            .min_w_0()
            .child(message)
            .children(actions)
            .into_any_element()
    } else if is_user {
        // Reserve a fixed-width left rail beside right-aligned user messages so
        // actions never overlap text or shift wrapping when Retry toggles.
        h_flex()
            .group("assistant-msg")
            .flex_shrink_0()
            .w_full()
            .min_w_0()
            .items_start()
            .gap_1()
            .children(actions)
            .child(div().flex_1().min_w_0().child(message))
            .into_any_element()
    } else {
        // Keep assistant replies at full transcript width (wide tables and
        // alignment checks depend on full width) and reveal hover/focus actions
        // at the unobstructed corner.
        v_flex()
            .relative()
            .group("assistant-msg")
            .flex_shrink_0()
            .w_full()
            .min_w_0()
            .child(message)
            .children(actions)
            .into_any_element()
    }
}

/// A collapsed/expandable row grouping consecutive exploration tool calls in one turn.
#[allow(clippy::too_many_arguments)]
fn exploration_group_row(
    qrow: &Qrow,
    handle: &WeakEntity<Qrow>,
    thread: &str,
    order: u64,
    anchor_id: Uuid,
    expanded: bool,
    entries: &[TranscriptEntry],
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let destructive = cx.theme().semantic_tokens().colors.destructive;
    let title = exploration_group_title(entries);
    let subjects = exploration_group_subjects(entries);
    let running_step = entries.iter().rev().find_map(|entry| {
        entry.tool.as_ref().and_then(|tool| match &tool.state {
            ToolState::Running(step) => Some(step.clone()),
            _ => None,
        })
    });
    let failed_count = entries
        .iter()
        .filter(|entry| {
            entry
                .tool
                .as_ref()
                .is_some_and(|tool| tool.state == ToolState::Failed)
        })
        .count();
    let cancelled_count = entries
        .iter()
        .filter(|entry| {
            entry
                .tool
                .as_ref()
                .is_some_and(|tool| tool.state == ToolState::Cancelled)
        })
        .count();
    let has_subjects = subjects.is_some();
    let accessible_label = match &subjects {
        Some(subjects) => format!("{title}: {subjects}"),
        None => title.clone(),
    };
    let summary = h_flex()
        .flex_1()
        .min_w_0()
        .gap_1p5()
        .text_color(muted)
        .map(|row| {
            if running_step.is_some() {
                row.child(Spinner::new().xsmall().color(muted))
            } else if failed_count > 0 {
                row.child(
                    Icon::new(IconName::CircleX)
                        .xsmall()
                        .text_color(destructive),
                )
            } else {
                row.child(Icon::new(AssetIconName::Search).xsmall())
            }
        })
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(title),
        )
        .when_some(subjects, |row, subjects| {
            row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(muted)
                    .truncate()
                    .child(subjects),
            )
        })
        .when(!has_subjects, |row| row.child(div().flex_1()))
        .when_some(running_step, |row, step| {
            row.child(div().flex_none().text_xs().child(step))
        })
        .when(failed_count > 0, |row| {
            row.child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(destructive)
                    .child(format!("{failed_count} failed")),
            )
        })
        .when(cancelled_count > 0, |row| {
            let label = if cancelled_count == entries.len() {
                "Cancelled".to_owned()
            } else {
                format!("{cancelled_count} cancelled")
            };
            row.child(div().flex_none().text_xs().child(label))
        });
    let header = Button::new(format!("assistant-explore-group-{anchor_id}"))
        .ghost()
        .small()
        .w_full()
        .h_auto()
        .min_h_7()
        .py_1()
        .rounded(ButtonRounded::None)
        .toggled(expanded)
        .accessibility_label(accessible_label)
        .child(
            summary.child(
                Icon::new(IconName::ChevronRight)
                    .xsmall()
                    .text_color(muted)
                    .rotate(percentage(if expanded { 0.25 } else { 0. })),
            ),
        )
        .on_click(on_qrow(handle, move |this, _, _, cx| {
            if !this.assistant_state.expanded_groups.remove(&anchor_id) {
                this.assistant_state.expanded_groups.insert(anchor_id);
            }
            cx.notify();
        }));
    Collapsible::new()
        .open(expanded)
        .flex_shrink_0()
        .w_full()
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius_lg)
        .overflow_hidden()
        .child(header)
        .content(
            v_flex()
                .border_t_1()
                .border_color(cx.theme().border)
                .p_1p5()
                .gap_1p5()
                .children(entries.iter().enumerate().filter_map(|(child_idx, entry)| {
                    let tool = entry.tool.as_ref()?;
                    let child_order = order + (child_idx as u64).min(1022);
                    Some(tool_entry(
                        qrow,
                        handle,
                        thread,
                        child_order,
                        entry,
                        tool,
                        cx,
                    ))
                })),
        )
        .into_any_element()
}

/// A collapsed card of a Qrow tool call. A card with details opens.
fn tool_entry(
    qrow: &Qrow,
    handle: &WeakEntity<Qrow>,
    thread: &str,
    order: u64,
    entry: &TranscriptEntry,
    tool: &ToolActivity,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let destructive = cx.theme().semantic_tokens().colors.destructive;
    let accessible_label = entry.label();
    let subject = tool.subject.clone();
    let has_subject = subject.is_some();
    let summary = h_flex()
        .flex_1()
        .min_w_0()
        .gap_1p5()
        .text_color(muted)
        .map(|row| match tool.state {
            ToolState::Running(_) => row.child(Spinner::new().xsmall().color(muted)),
            ToolState::Failed => row.child(
                Icon::new(IconName::CircleX)
                    .xsmall()
                    .text_color(destructive),
            ),
            _ => row.child(Icon::new(tool.kind.icon()).xsmall()),
        })
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(tool.kind.title()),
        )
        .when_some(subject, |row, subject| {
            row.child(
                div()
                    .id(SharedString::from(format!(
                        "assistant-tool-subject-{}",
                        entry.id
                    )))
                    .test_support()
                    .aria_label(subject.clone())
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .text_color(muted)
                    .truncate()
                    .child(subject),
            )
        })
        .when(!has_subject, |row| row.child(div().flex_1()))
        .when_some(
            tool.state.label().map(|label| label.into_owned()),
            |row, state| {
                row.child(
                    div()
                        .id(SharedString::from(format!(
                            "assistant-tool-outcome-{}",
                            entry.id
                        )))
                        .test_support()
                        .aria_label(state.clone())
                        .flex_none()
                        .text_xs()
                        .when(tool.state == ToolState::Failed, |label| {
                            label.text_color(destructive)
                        })
                        .child(state),
                )
            },
        )
        .when_some(tool.state.elapsed(), |row, elapsed| {
            row.child(
                div()
                    .id(SharedString::from(format!(
                        "assistant-tool-elapsed-{}",
                        entry.id
                    )))
                    .test_support()
                    .aria_label(format!("Elapsed: {:.2} s", elapsed.as_secs_f64()))
                    .flex_none()
                    .text_xs()
                    .child(format!("{:.2} s", elapsed.as_secs_f64())),
            )
        });
    let has_content = entry.detail.is_some() || entry.structured.is_some();
    let header = if has_content {
        let id = entry.id;
        let thread = thread.to_owned();
        Button::new(format!("assistant-tool-{id}"))
            .ghost()
            .small()
            .w_full()
            .h_auto()
            .min_h_7()
            .py_1()
            .rounded(ButtonRounded::None)
            .toggled(entry.expanded())
            .accessibility_label(accessible_label)
            .child(
                summary.child(
                    Icon::new(IconName::ChevronRight)
                        .xsmall()
                        .text_color(muted)
                        .rotate(percentage(if entry.expanded() { 0.25 } else { 0. })),
                ),
            )
            .on_click(on_qrow(handle, move |this, _, _, cx| {
                let entry = if thread.is_empty() {
                    this.active_tab_id()
                        .and_then(|tab| this.assistant_state.pending_forks.get_mut(&tab))
                        .and_then(|fork| fork.entries.iter_mut().find(|entry| entry.id == id))
                } else {
                    this.assistant_state
                        .transcripts
                        .get_mut(&thread)
                        .and_then(|entries| entries.iter_mut().find(|entry| entry.id == id))
                };
                if let Some(entry) = entry {
                    entry.toggle_expanded();
                    cx.notify();
                }
            }))
            .into_any_element()
    } else {
        h_flex()
            .id(format!("assistant-tool-{}", entry.id))
            .role(Role::Paragraph)
            .aria_label(accessible_label)
            .min_h_7()
            .py_1()
            .px_2()
            .text_sm()
            .child(summary)
            .into_any_element()
    };
    Collapsible::new()
        .open(entry.expanded())
        .flex_shrink_0()
        .w_full()
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius_lg)
        .overflow_hidden()
        .child(header)
        .when(has_content, |card| {
            let structured_view = entry.structured.as_ref().map(|structured| {
                structured_tool_detail(qrow, handle, thread, entry.id, structured, cx)
            });
            card.content(
                v_flex()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .when_some(tool.target.clone(), |content, target| {
                        content.child(
                            h_flex()
                                .id(format!("assistant-tool-tab-{}", entry.id))
                                .test_support()
                                .role(Role::Paragraph)
                                .aria_label(format!("Tab: {target}"))
                                .px_2()
                                .pt_1p5()
                                .gap_1p5()
                                .text_xs()
                                .child(div().flex_none().text_color(muted).child("Tab"))
                                .child(div().min_w_0().text_ellipsis().child(target)),
                        )
                    })
                    .when_some(structured_view, |content, view| content.child(view))
                    .when_some(entry.detail.as_ref(), |content, detail| {
                        content.child(
                            div()
                                .id(format!("assistant-tool-detail-{}", entry.id))
                                .test_support()
                                .role(Role::Paragraph)
                                .aria_label(detail.clone())
                                .max_h_40()
                                .overflow_y_scroll()
                                .overflow_x_scroll()
                                .px_2()
                                .py_1p5()
                                .font_family(qrow.settings.editor_font_family.clone())
                                .text_xs()
                                .child(
                                    SelectableText::new("detail", detail.clone())
                                        .document_order(order + 1),
                                ),
                        )
                    }),
            )
        })
        .into_any_element()
}

/// Structured view rendered inside an expanded SQL edit, SQL run, or web search card.
fn structured_tool_detail(
    qrow: &Qrow,
    handle: &WeakEntity<Qrow>,
    thread: &str,
    entry_id: Uuid,
    structured: &crate::assistant::transcripts::StoredToolDetail,
    cx: &App,
) -> AnyElement {
    use super::sql_preview::{DiffLineKind, compact_line_diff, highlighted_sql};
    use crate::assistant::transcripts::StoredToolDetail;

    let muted = cx.theme().muted_foreground;
    let success = cx.theme().success;
    let destructive = cx.theme().semantic_tokens().colors.destructive;
    let accent = cx.theme().link;

    match structured {
        StoredToolDetail::SqlEdit {
            tab_id,
            before_sql,
            after_sql,
            statement_start,
            statement_end,
            reverted,
        } => {
            let diff_lines = compact_line_diff(before_sql, after_sql);
            let range = statement_start.zip(*statement_end).map(|(s, e)| s..e);
            let expected_sql = range
                .as_ref()
                .and_then(|r| after_sql.get(r.clone()))
                .map(str::to_owned);
            let jump_thread = thread.to_owned();
            let revert_thread = thread.to_owned();
            let saved_tab_id = *tab_id;
            let current_tab_id = (!thread.is_empty())
                .then(|| qrow.thread_tab_index(thread).map(|i| qrow.tabs[i].saved.id))
                .flatten();
            let can_jump = match saved_tab_id {
                Some(id) => qrow.tabs.iter().any(|tab| tab.saved.id == id),
                None => current_tab_id.is_some(),
            };
            let can_revert = !*reverted && saved_tab_id.is_some() && saved_tab_id == current_tab_id;
            v_flex()
                .id(format!("assistant-tool-structured-{entry_id}"))
                .test_support()
                .px_2()
                .pt_1p5()
                .gap_1p5()
                .when(!diff_lines.is_empty(), |box_el| {
                    box_el.child(
                        v_flex()
                            .id(format!("assistant-tool-diff-{entry_id}"))
                            .test_support()
                            .max_h_40()
                            .overflow_y_scroll()
                            .overflow_x_scroll()
                            .rounded(cx.theme().radius)
                            .bg(cx.theme().muted.opacity(0.35))
                            .py_1()
                            .font_family(qrow.settings.editor_font_family.clone())
                            .text_xs()
                            .children(diff_lines.into_iter().map(|line| {
                                let (prefix, color, bg) = match line.kind {
                                    DiffLineKind::Added => {
                                        ("+", success, Some(success.opacity(0.12)))
                                    }
                                    DiffLineKind::Removed => {
                                        ("-", destructive, Some(destructive.opacity(0.12)))
                                    }
                                    DiffLineKind::Context => (" ", cx.theme().foreground, None),
                                    DiffLineKind::Omitted => (" ", muted, None),
                                };
                                let text = if line.kind == DiffLineKind::Omitted {
                                    line.text
                                } else {
                                    format!("{prefix} {}", line.text)
                                };
                                div()
                                    .px_2()
                                    .when_some(bg, |row, bg| row.bg(bg))
                                    .text_color(color)
                                    .whitespace_nowrap()
                                    .child(text)
                            })),
                    )
                })
                .child(
                    h_flex()
                        .gap_1p5()
                        .child(
                            Button::new(format!("assistant-tool-jump-{entry_id}"))
                                .ghost()
                                .small()
                                .label("Jump to query")
                                .disabled(!can_jump)
                                .on_click(on_qrow(handle, move |this, _, window, cx| {
                                    this.jump_to_assistant_sql(
                                        &jump_thread,
                                        saved_tab_id,
                                        range.clone(),
                                        expected_sql.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child(
                            Button::new(format!("assistant-tool-revert-{entry_id}"))
                                .ghost()
                                .small()
                                .label(if *reverted { "Reverted" } else { "Revert edit" })
                                .disabled(!can_revert)
                                .on_click(on_qrow(handle, move |this, _, window, cx| {
                                    this.revert_assistant_sql_edit(
                                        &revert_thread,
                                        entry_id,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                )
                .into_any_element()
        }
        StoredToolDetail::SqlRun {
            tab_id,
            sql,
            statement_start,
            statement_end,
        } => {
            let highlighted = highlighted_sql(sql, &cx.theme().highlight_theme);
            let range = statement_start.zip(*statement_end).map(|(s, e)| s..e);
            let expected_sql = Some(sql.clone());
            let jump_thread = thread.to_owned();
            let saved_tab_id = *tab_id;
            let can_jump = match saved_tab_id {
                Some(id) => qrow.tabs.iter().any(|tab| tab.saved.id == id),
                None => !thread.is_empty() && qrow.thread_tab_index(thread).is_some(),
            };
            v_flex()
                .id(format!("assistant-tool-structured-{entry_id}"))
                .test_support()
                .px_2()
                .pt_1p5()
                .gap_1p5()
                .child(
                    div()
                        .id(format!("assistant-tool-sql-{entry_id}"))
                        .test_support()
                        .max_h_32()
                        .overflow_y_scroll()
                        .overflow_x_scroll()
                        .px_2()
                        .py_1p5()
                        .rounded(cx.theme().radius)
                        .bg(cx.theme().muted.opacity(0.35))
                        .font_family(qrow.settings.editor_font_family.clone())
                        .text_xs()
                        .child(highlighted),
                )
                .child(
                    h_flex().gap_1p5().child(
                        Button::new(format!("assistant-tool-jump-{entry_id}"))
                            .ghost()
                            .small()
                            .label("Jump to query")
                            .disabled(!can_jump)
                            .on_click(on_qrow(handle, move |this, _, window, cx| {
                                this.jump_to_assistant_sql(
                                    &jump_thread,
                                    saved_tab_id,
                                    range.clone(),
                                    expected_sql.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    ),
                )
                .into_any_element()
        }
        StoredToolDetail::WebSearch {
            query,
            links,
            error,
        } => v_flex()
            .id(format!("assistant-tool-structured-{entry_id}"))
            .test_support()
            .px_2()
            .pt_1p5()
            .gap_1()
            .text_xs()
            .when(!query.trim().is_empty(), |box_el| {
                box_el.child(
                    div()
                        .text_color(muted)
                        .child(format!("Query: {}", query.trim())),
                )
            })
            .when_some(error.as_ref(), |box_el, error| {
                box_el.child(div().text_color(destructive).child(error.clone()))
            })
            .children(links.iter().enumerate().map(|(index, link)| {
                let raw_title = link.title.trim();
                let url = link.url.trim().to_owned();
                let title = if raw_title.is_empty() {
                    url.clone()
                } else {
                    raw_title.to_owned()
                };
                if let Some(open_url) = canonical_http_url(&url) {
                    Button::new(format!("assistant-tool-link-{entry_id}-{index}"))
                        .ghost()
                        .xsmall()
                        .w_full()
                        .justify_start()
                        .accessibility_label(format!("{title} ({url})"))
                        .tooltip(url)
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(accent)
                                .child(title),
                        )
                        .on_click(move |_, _, cx| {
                            cx.open_url(&open_url);
                        })
                        .into_any_element()
                } else {
                    let plain = if raw_title.is_empty() || raw_title == url {
                        url
                    } else {
                        format!("{title} ({url})")
                    };
                    div()
                        .text_color(muted)
                        .truncate()
                        .child(plain)
                        .into_any_element()
                }
            }))
            .into_any_element(),
    }
}

/// Validates `url` as an `http` or `https` URL with a host and no control or
/// whitespace characters, returning the canonical parsed string to pass to OS open.
fn canonical_http_url(url: &str) -> Option<String> {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    (matches!(parsed.scheme(), "http" | "https") && parsed.has_host())
        .then(|| parsed.as_str().to_owned())
}
