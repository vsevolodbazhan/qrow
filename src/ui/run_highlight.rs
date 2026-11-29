use crate::sql::StatementIndex;
use gpui_kit::component::{Rope, input::EditorState};
use gpui_kit::{AppContext as _, Context, Entity, Subscription, Task};
use std::{cell::RefCell, ops::Range, rc::Rc};

/// SQL up to this size indexes its statements on the UI thread. Larger SQL
/// indexes on a background thread, and the tint follows when it ends.
const BACKGROUND_INDEX_BYTES: usize = 64 * 1024;

/// The statements of one text of the editor.
struct Indexed {
    revision: u64,
    sql: String,
    statements: StatementIndex,
}

impl Indexed {
    fn new(revision: u64, text: Rope) -> Self {
        let sql = text.to_string();
        let statements = StatementIndex::new(&sql);
        Self {
            revision,
            sql,
            statements,
        }
    }

    fn run_highlight(&self, cursor: usize) -> Option<Range<usize>> {
        self.statements.run_highlight(&self.sql, cursor)
    }
}

/// The statements of the editor text, and the background index of newer
/// large SQL.
#[derive(Default)]
struct State {
    index: Option<Indexed>,
    /// The text revision that indexes on a background thread, with its task.
    /// An edit replaces it; a cursor move or a caret blink waits for it.
    indexing: Option<(u64, Task<()>)>,
    /// The last `(text_revision, selected_range)` that updated the tint, so
    /// caret blinks and unrelated notifications exit in O(1).
    last_seen: Option<(u64, Range<usize>)>,
}

/// Tints the statement that Run uses when nothing is selected, and keeps the
/// tint on that statement while the cursor moves and the SQL changes.
pub(super) fn track<T: 'static>(input: &Entity<EditorState>, cx: &mut Context<T>) -> Subscription {
    let state: Rc<RefCell<State>> = Rc::default();
    let subscription = cx.observe(input, move |_, input, cx| {
        let (revision, selection, text_len) = {
            let editor = input.read(cx);
            (
                editor.text_revision(),
                editor.selected_range(),
                editor.text().len(),
            )
        };
        {
            let borrowed = state.borrow();
            if borrowed
                .last_seen
                .as_ref()
                .is_some_and(|(rev, sel)| *rev == revision && *sel == selection)
                && (borrowed.indexing.is_none() || !selection.is_empty())
            {
                return;
            }
        }
        let target = if !selection.is_empty() {
            state.borrow_mut().last_seen = Some((revision, selection));
            None
        } else {
            let current = state
                .borrow()
                .index
                .as_ref()
                .is_some_and(|indexed| indexed.revision == revision);
            if !current && text_len > BACKGROUND_INDEX_BYTES {
                // The tint stays until the index of this text is ready. The
                // editor then notifies, and this observer runs again.
                let mut pending = state.borrow_mut();
                if pending
                    .indexing
                    .as_ref()
                    .is_some_and(|(indexing_rev, _)| *indexing_rev == revision)
                {
                    return;
                }
                let text = input.read(cx).text().clone();
                let finished = state.clone();
                let input = input.downgrade();
                let task = cx.spawn(async move |_, cx| {
                    let indexed = cx
                        .background_spawn(async move { Indexed::new(revision, text) })
                        .await;
                    {
                        let mut state = finished.borrow_mut();
                        if state
                            .indexing
                            .as_ref()
                            .is_some_and(|(indexing_rev, _)| *indexing_rev == indexed.revision)
                        {
                            if let Some((_, task)) = state.indexing.take() {
                                // This task runs now, so it must not cancel itself.
                                task.detach();
                            }
                            state.index = Some(indexed);
                            state.last_seen = None;
                        }
                    }
                    let _ = input.update(cx, |_, cx| cx.notify());
                });
                pending.indexing = Some((revision, task));
                return;
            }
            let mut state = state.borrow_mut();
            if !current {
                state.indexing = None;
                let text = input.read(cx).text().clone();
                state.index = Some(Indexed::new(revision, text));
            }
            state.last_seen = Some((revision, selection.clone()));
            state
                .index
                .as_ref()
                .and_then(|indexed| indexed.run_highlight(selection.start))
        };
        if input.read(cx).emphasized_range() != target {
            input.update(cx, |state, cx| state.set_emphasized_range(target, cx));
        }
    });
    // The observer sets the first tint.
    input.update(cx, |_, cx| cx.notify());
    subscription
}
