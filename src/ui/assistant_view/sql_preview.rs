//! Read-only SQL syntax highlighting for assistant cards and query approval
//! previews.
use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};
use gpui_kit::component::input::Rope;
use gpui_kit::{HighlightStyle, SharedString, StyledText};
use std::ops::Range;
use std::sync::Arc;

/// Builds syntax-highlighted `StyledText` for a read-only SQL snippet using
/// GPUI Kit's tree-sitter SQL highlighter and the active highlight theme.
pub(super) fn highlighted_sql(sql: &str, theme: &Arc<HighlightTheme>) -> StyledText {
    let text = SharedString::from(sql.to_owned());
    if sql.is_empty() {
        return StyledText::new(text);
    }
    let mut highlighter = SyntaxHighlighter::new("sql");
    highlighter.update(None, &Rope::from_str(sql), None);
    let styles: Vec<(Range<usize>, HighlightStyle)> = highlighter
        .styles(&(0..sql.len()), theme.as_ref())
        .into_iter()
        .filter(|(range, _)| range.start < range.end && range.end <= sql.len())
        .collect();
    if styles.is_empty() {
        StyledText::new(text)
    } else {
        StyledText::new(text).with_highlights(styles)
    }
}
