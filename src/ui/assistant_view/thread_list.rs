//! The list of conversations, pinning, connection scope filter, and search.
use super::*;

pub(super) fn conversation_age(last_activity: u64, now: u64) -> String {
    if last_activity == 0 {
        return "Earlier".into();
    }
    let elapsed = now.saturating_sub(last_activity);
    if elapsed < 60 {
        "Now".into()
    } else if elapsed < 3_600 {
        format!("{}m", elapsed / 60)
    } else if elapsed < 86_400 {
        format!("{}h", elapsed / 3_600)
    } else if elapsed < 604_800 {
        format!("{}d", elapsed / 86_400)
    } else {
        format!("{}w", elapsed / 604_800)
    }
}

impl Qrow {
    /// The connection profile associated with a conversation: its open tab's
    /// connection, or `detached_profile` when its tab is closed.
    pub(super) fn conversation_profile(
        &self,
        conversation: &AssistantConversation,
    ) -> Option<Uuid> {
        match conversation
            .tab_id
            .and_then(|tab| self.tabs.iter().find(|candidate| candidate.saved.id == tab))
        {
            Some(tab) => tab.saved.profile,
            None => conversation.detached_profile,
        }
    }

    /// Names the connection of a conversation. A conversation whose tab
    /// closed names the connection of its next tab.
    pub(super) fn conversation_place(
        &self,
        conversation: &AssistantConversation,
    ) -> (String, bool) {
        let (profile, closed) = match conversation
            .tab_id
            .and_then(|tab| self.tabs.iter().find(|candidate| candidate.saved.id == tab))
        {
            Some(tab) => (tab.saved.profile, false),
            None => (conversation.detached_profile, true),
        };
        let name = profile
            .and_then(|id| self.profiles.iter().find(|profile| profile.id == id))
            .map_or("No connection", |profile| profile.name.as_str());
        (name.to_owned(), closed)
    }
}

struct ListedConversation<'a> {
    conversation: &'a AssistantConversation,
    place: (String, bool),
    tier: u8,
    body_snippet: Option<String>,
}

impl AssistantPane {
    /// Whether the normalized `text` contains `search`, which is already
    /// normalized via [`crate::assistant::transcripts::normalize_search_query`].
    fn search_matches(&self, text: &str, search: &str) -> bool {
        let mut lowercase = self.lowercase.borrow_mut();
        if let Some(cached) = lowercase.get(text) {
            return cached.contains(search);
        }
        let cached = crate::assistant::transcripts::normalize_search_query(text);
        let matches = cached.contains(search);
        lowercase.insert(text.to_owned(), cached);
        matches
    }

    /// The conversations of the list, in their order on screen: pinned first,
    /// title/connection matches ahead of transcript-body-only matches, then most
    /// recent first. Filtered by the active connection scope and search query.
    pub(in crate::ui) fn listed_conversations<'a>(
        &self,
        qrow: &'a Qrow,
        cx: &App,
    ) -> Vec<(&'a AssistantConversation, (String, bool))> {
        self.listed_conversations_with_matches(qrow, cx)
            .into_iter()
            .map(|row| (row.conversation, row.place))
            .collect()
    }

    fn listed_conversations_with_matches<'a>(
        &self,
        qrow: &'a Qrow,
        cx: &App,
    ) -> Vec<ListedConversation<'a>> {
        let search = crate::assistant::transcripts::normalize_search_query(
            &self.thread_search.read(cx).value(),
        );
        if search.is_empty() {
            self.lowercase.borrow_mut().clear();
        }
        let active_profile = qrow.active_profile();
        let filter_profile = self
            .thread_list_connection_only
            .then_some(active_profile)
            .flatten();
        let active_body_hits = (!search.is_empty() && self.transcript_search_query == search)
            .then_some(&self.transcript_search_hits);

        let mut rows: Vec<ListedConversation<'a>> = qrow
            .assistant
            .conversations
            .iter()
            .filter(|conversation| {
                filter_profile.is_none_or(|profile_id| {
                    qrow.conversation_profile(conversation) == Some(profile_id)
                })
            })
            .filter_map(|conversation| {
                let place = qrow.conversation_place(conversation);
                if search.is_empty() {
                    return Some(ListedConversation {
                        conversation,
                        place,
                        tier: 0,
                        body_snippet: None,
                    });
                }
                let header_match = self.search_matches(&conversation.title, &search)
                    || self.search_matches(&place.0, &search)
                    || (place.1 && self.search_matches("Tab closed", &search));
                if header_match {
                    return Some(ListedConversation {
                        conversation,
                        place,
                        tier: 0,
                        body_snippet: None,
                    });
                }
                let body_snippet = active_body_hits
                    .and_then(|hits| hits.get(&conversation.thread_id))
                    .cloned();
                body_snippet.map(|snippet| ListedConversation {
                    conversation,
                    place,
                    tier: 1,
                    body_snippet: Some(snippet),
                })
            })
            .collect();

        rows.sort_by_key(|row| {
            (
                !row.conversation.pinned,
                row.tier,
                std::cmp::Reverse(row.conversation.last_activity),
            )
        });
        rows
    }

    /// Returns the live body-match preview snippet for `conversation` when the
    /// active search matches only its transcript body (not its header).
    fn live_body_snippet(
        &self,
        qrow: &Qrow,
        conversation: &AssistantConversation,
        cx: &App,
    ) -> Option<String> {
        let search = crate::assistant::transcripts::normalize_search_query(
            &self.thread_search.read(cx).value(),
        );
        if search.is_empty() || self.transcript_search_query != search {
            return None;
        }
        let place = qrow.conversation_place(conversation);
        let header_match = self.search_matches(&conversation.title, &search)
            || self.search_matches(&place.0, &search)
            || (place.1 && self.search_matches("Tab closed", &search));
        if header_match {
            return None;
        }
        self.transcript_search_hits
            .get(&conversation.thread_id)
            .cloned()
    }

    pub(super) fn thread_list(
        &self,
        qrow: &Qrow,
        narrow: bool,
        width: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let search = crate::assistant::transcripts::normalize_search_query(
            &self.thread_search.read(cx).value(),
        );
        let displayed = qrow.displayed_thread();
        let active_profile = qrow.active_profile();
        let active_profile_name = active_profile
            .and_then(|id| qrow.profiles.iter().find(|profile| profile.id == id))
            .map(|profile| profile.name.as_str());
        let connection_filter_active = self.thread_list_connection_only && active_profile.is_some();
        let visible = self.listed_conversations_with_matches(qrow, cx);
        if let Some(target_id) = self.pending_reveal_thread.borrow_mut().take()
            && let Some(index) = visible
                .iter()
                .position(|row| row.conversation.thread_id == target_id)
        {
            self.thread_list_scroll.scroll_to_item(index);
        }
        let first_unpinned = visible.iter().position(|row| !row.conversation.pinned);
        let has_pinned = visible.first().is_some_and(|row| row.conversation.pinned);
        let now = unix_now_seconds();
        let active_harness = qrow.settings.assistant.harness;
        let filter_tooltip = StatusTooltip::new(
            "Filter by current connection",
            match (connection_filter_active, active_profile_name) {
                (true, Some(name)) => format!("Showing {name}"),
                (false, Some(name)) => format!("Current: {name}"),
                (_, None) => "Active tab has no connection".to_owned(),
            },
        );
        v_flex()
            .w(if narrow { width } else { qrow.ui_px(230.) })
            .max_w_full()
            .h_full()
            .flex_shrink_0()
            .bg(cx.theme().sidebar)
            .when(!narrow, |list| list.border_l_1())
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .h(qrow.ui_px(36.))
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .when(narrow, |row| {
                        row.child(
                            Button::new("assistant-back-to-thread")
                                .ghost()
                                .small()
                                .icon(IconName::ArrowLeft)
                                .accessibility_label("Back to conversation")
                                .tooltip("Back to conversation")
                                .on_click(cx.listener(|pane, _, window, cx| {
                                    pane.thread_list_override = Some(false);
                                    pane.read_visible_reply(window, cx);
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Input::new(&self.thread_search)
                            .smooth_caret(qrow.settings.editor_smooth_caret)
                            .small()
                            .flex_1()
                            .min_w_0()
                            .aria_label("Search conversations"),
                    )
                    .child(
                        Button::new("assistant-thread-connection-filter")
                            .ghost()
                            .small()
                            .flex_shrink_0()
                            .icon(AssetIconName::ListFilter)
                            .selected(connection_filter_active)
                            .toggled(connection_filter_active)
                            .disabled(active_profile.is_none())
                            .accessibility_label("Filter by current connection")
                            .map(|mut button| {
                                button.interactivity().tooltip(move |window, cx| {
                                    filter_tooltip.build(None, window, cx)
                                });
                                button
                            })
                            .on_click(cx.listener(|pane, _, _, cx| {
                                pane.thread_list_connection_only =
                                    !pane.thread_list_connection_only;
                                pane.restart_transcript_search_for_scope(cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .id("assistant-thread-list")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.thread_list_scroll)
                    .px_2()
                    .py_2()
                    .gap_1()
                    .when(visible.is_empty(), |list| {
                        let empty = if !search.is_empty() {
                            if self.transcript_search_pending
                                && self.transcript_search_query == search
                            {
                                "Searching messages…"
                            } else {
                                "No matching conversations"
                            }
                        } else if connection_filter_active {
                            "No conversations for this connection"
                        } else {
                            "No conversations yet"
                        };
                        list.child(
                            div()
                                .id("assistant-thread-list-empty")
                                .test_support()
                                .aria_label(empty)
                                .px_2()
                                .py_4()
                                .text_sm()
                                .text_center()
                                .text_color(cx.theme().muted_foreground)
                                .child(empty),
                        )
                    })
                    .children(visible.into_iter().enumerate().map(
                        |(
                            index,
                            ListedConversation {
                                conversation,
                                place: (place, closed),
                                body_snippet,
                                ..
                            },
                        )| {
                            let id = conversation.thread_id.clone();
                            let pinned = conversation.pinned;
                            let show_pin_divider = has_pinned && first_unpinned == Some(index);
                            let status = qrow.thread_status(&id);
                            let tooltip_thread = id.clone();
                            let tooltip =
                                StatusTooltip::live(self.qrow.clone(), None, move |qrow, cx| {
                                    qrow.assistant
                                        .conversations
                                        .iter()
                                        .find(|conversation| {
                                            conversation.thread_id == tooltip_thread
                                        })
                                        .map(|conversation| {
                                            let status_text = qrow
                                                .thread_status(&tooltip_thread)
                                                .tooltip_status();
                                            let snippet = qrow
                                                .assistant_pane
                                                .read(cx)
                                                .live_body_snippet(qrow, conversation, cx);
                                            StatusTooltip::new(
                                                conversation.title.clone(),
                                                status_text,
                                            )
                                            .when_some(snippet, |tooltip, snippet| {
                                                tooltip.detail(snippet)
                                            })
                                        })
                                });
                            let selected = displayed.as_deref() == Some(id.as_str());
                            let label = conversation.title.clone();
                            let generating = qrow.assistant_title_generating(&id);
                            let accessible = format!(
                                "{label}, {place}{}{}{}{}{}",
                                if pinned { ", Pinned" } else { "" },
                                if closed { ", Tab Closed" } else { "" },
                                status.accessible_suffix(),
                                if generating { ", generating title" } else { "" },
                                match &body_snippet {
                                    Some(snippet) => format!(", matches message: {snippet}"),
                                    None => String::new(),
                                },
                            );
                            let menu_thread = id.clone();
                            let has_snippet = body_snippet.is_some();
                            let button = Button::new(format!("assistant-thread-{id}"))
                                .ghost()
                                .small()
                                .w_full()
                                .when(!has_snippet, |button| button.h(qrow.ui_px(48.)))
                                .when(has_snippet, |button| button.min_h(qrow.ui_px(56.)).py_1())
                                .justify_start()
                                .accessibility_label(accessible)
                                .child(
                                    v_flex()
                                        .w_full()
                                        .min_w_0()
                                        .gap_0p5()
                                        .child(
                                            h_flex()
                                                .min_w_0()
                                                .items_center()
                                                .gap_1()
                                                .when(pinned, |row| {
                                                    row.child(
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "assistant-thread-pin-{id}"
                                                            )))
                                                            .test_support()
                                                            .aria_label("Pinned")
                                                            .flex_shrink_0()
                                                            .child(
                                                                Icon::new(AssetIconName::Pin)
                                                                    .xsmall()
                                                                    .text_color(
                                                                        cx.theme().muted_foreground,
                                                                    ),
                                                            ),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .when(generating, |title| {
                                                            title.child(
                                                                ShimmerText::new(label.clone()).id(
                                                                    format!(
                                                                        "assistant-title-row-{id}"
                                                                    ),
                                                                ),
                                                            )
                                                        })
                                                        .when(!generating, |title| {
                                                            title.child(label)
                                                        }),
                                                )
                                                .when_some(
                                                    qrow.assistant_status_dot(status, cx),
                                                    |row, dot| {
                                                        row.child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "assistant-thread-dot-{id}"
                                                                )))
                                                                .test_support()
                                                                .flex_none()
                                                                .child(dot),
                                                        )
                                                    },
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .min_w_0()
                                                .gap_2()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "assistant-thread-place-{id}"
                                                        )))
                                                        .test_support()
                                                        .aria_label(place.clone())
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .child(place),
                                                )
                                                // A conversation of the other harness names it.
                                                .when(
                                                    conversation.harness != active_harness,
                                                    |row| {
                                                        row.child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "assistant-thread-harness-{id}"
                                                                )))
                                                                .test_support()
                                                                .aria_label(
                                                                    conversation.harness.name(),
                                                                )
                                                                .flex_shrink_0()
                                                                .child(conversation.harness.name()),
                                                        )
                                                    },
                                                )
                                                .when(closed, |row| {
                                                    row.child(
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "assistant-thread-closed-{id}"
                                                            )))
                                                            .test_support()
                                                            .aria_label("Tab closed")
                                                            .flex_shrink_0()
                                                            .child("Tab closed"),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "assistant-thread-age-{id}"
                                                        )))
                                                        .test_support()
                                                        .flex_shrink_0()
                                                        .child(conversation_age(
                                                            conversation.last_activity,
                                                            now,
                                                        )),
                                                ),
                                        )
                                        .when_some(body_snippet, |col, snippet| {
                                            col.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "assistant-thread-match-{id}"
                                                    )))
                                                    .test_support()
                                                    .aria_label(format!(
                                                        "Matches message: {snippet}"
                                                    ))
                                                    .w_full()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(snippet),
                                            )
                                        }),
                                )
                                .selected(selected)
                                .when(selected, |button| {
                                    button
                                        .bg(cx.theme().sidebar_accent)
                                        .text_color(cx.theme().sidebar_accent_foreground)
                                })
                                .on_click(on_qrow(&self.qrow, move |this, _, window, cx| {
                                    this.select_assistant_thread(&id, window, cx);
                                }));
                            let row_id =
                                SharedString::from(format!("assistant-thread-row-{menu_thread}"));
                            v_flex()
                                .w_full()
                                .flex_shrink_0()
                                .when(show_pin_divider, |wrapper| {
                                    wrapper
                                        .child(div().w_full().h_px().my_1().bg(cx.theme().border))
                                })
                                .child(
                                    h_flex()
                                        .id(row_id)
                                        .tooltip(tooltip)
                                        .w_full()
                                        .child(button)
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            on_qrow(
                                                &self.qrow,
                                                move |_, event: &MouseDownEvent, window, cx| {
                                                    let (thread, position) =
                                                        (menu_thread.clone(), event.position);
                                                    cx.defer_in(window, move |this, window, cx| {
                                                        this.open_thread_menu(
                                                            &thread, position, window, cx,
                                                        )
                                                    });
                                                },
                                            ),
                                        ),
                                )
                        },
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn conversation_age_uses_compact_units() {
        assert_eq!(conversation_age(0, 10_000), "Earlier");
        assert_eq!(conversation_age(9_950, 10_000), "Now");
        assert_eq!(conversation_age(9_400, 10_000), "10m");
        assert_eq!(conversation_age(2_800, 10_000), "2h");
        assert_eq!(conversation_age(10_000, 10_000 + 3 * 86_400), "3d");
        assert_eq!(conversation_age(10_000, 10_000 + 2 * 604_800), "2w");
    }
}
