//! Read-only SQL syntax highlighting and compact line diffs for assistant cards
//! and query approval previews.
use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};
use gpui_kit::component::input::Rope;
use gpui_kit::{HighlightStyle, SharedString, StyledText};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::hash::{Hash as _, Hasher as _};
use std::ops::Range;
use std::sync::Arc;

/// Maximum SQL length highlighted synchronously with tree-sitter. Longer SQL
/// falls back to plain text so rendering stays responsive.
const MAX_HIGHLIGHT_SQL_BYTES: usize = 16 * 1024;
const HIGHLIGHT_CACHE_CAPACITY: usize = 16;

type HighlightCacheKey = (u64, usize);
type CachedHighlight = (
    HighlightCacheKey,
    Arc<HighlightTheme>,
    Vec<(Range<usize>, HighlightStyle)>,
);

thread_local! {
    static HIGHLIGHT_CACHE: RefCell<VecDeque<CachedHighlight>> =
        const { RefCell::new(VecDeque::new()) };
}

fn cache_key(sql: &str) -> HighlightCacheKey {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    sql.hash(&mut hasher);
    (hasher.finish(), sql.len())
}

/// Builds syntax-highlighted `StyledText` for a read-only SQL snippet using
/// GPUI Kit's tree-sitter SQL highlighter and the active highlight theme,
/// cached by content and retained theme `Arc` and capped at `MAX_HIGHLIGHT_SQL_BYTES`.
pub(super) fn highlighted_sql(sql: &str, theme: &Arc<HighlightTheme>) -> StyledText {
    let text = SharedString::from(sql.to_owned());
    if sql.is_empty() || sql.len() > MAX_HIGHLIGHT_SQL_BYTES {
        return StyledText::new(text);
    }
    let key = cache_key(sql);
    if let Some(styles) = HIGHLIGHT_CACHE.with(|cache| {
        cache
            .borrow()
            .iter()
            .find(|(k, cached_theme, _)| *k == key && Arc::ptr_eq(cached_theme, theme))
            .map(|(_, _, styles)| styles.clone())
    }) {
        return if styles.is_empty() {
            StyledText::new(text)
        } else {
            StyledText::new(text).with_highlights(styles)
        };
    }
    let mut highlighter = SyntaxHighlighter::new("sql");
    highlighter.update(None, &Rope::from_str(sql), None);
    let styles: Vec<(Range<usize>, HighlightStyle)> = highlighter
        .styles(&(0..sql.len()), theme.as_ref())
        .into_iter()
        .filter(|(range, _)| range.start < range.end && range.end <= sql.len())
        .collect();
    HIGHLIGHT_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= HIGHLIGHT_CACHE_CAPACITY {
            cache.pop_front();
        }
        cache.push_back((key, Arc::clone(theme), styles.clone()));
    });
    if styles.is_empty() {
        StyledText::new(text)
    } else {
        StyledText::new(text).with_highlights(styles)
    }
}

/// One line of a compact unified diff shown in an expanded SQL edit card.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum DiffLineKind {
    Context,
    Removed,
    Added,
    Omitted,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
}

const MAX_LCS_LINES: usize = 200;
const DIFF_CONTEXT: usize = 2;
const MAX_DIFF_LINES: usize = 120;

/// Computes a compact unified line diff between `before` and `after`.
pub(super) fn compact_line_diff(before: &str, after: &str) -> Vec<DiffLine> {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    if old == new {
        return Vec::new();
    }

    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let max_suffix = old.len().min(new.len()).saturating_sub(prefix);
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();

    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];

    let mut raw: Vec<DiffLine> = Vec::new();
    let keep_prefix_start = prefix.saturating_sub(DIFF_CONTEXT);
    if keep_prefix_start > 0 {
        raw.push(DiffLine {
            kind: DiffLineKind::Omitted,
            text: format!("… {keep_prefix_start} unchanged lines …"),
        });
    }
    for &line in &old[keep_prefix_start..prefix] {
        raw.push(DiffLine {
            kind: DiffLineKind::Context,
            text: line.to_owned(),
        });
    }

    if old_mid.len() <= MAX_LCS_LINES && new_mid.len() <= MAX_LCS_LINES {
        let m = old_mid.len();
        let n = new_mid.len();
        let mut dp = vec![vec![0u16; n + 1]; m + 1];
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                dp[i][j] = if old_mid[i] == new_mid[j] {
                    dp[i + 1][j + 1].saturating_add(1)
                } else {
                    dp[i + 1][j].max(dp[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < m && j < n {
            if old_mid[i] == new_mid[j] {
                raw.push(DiffLine {
                    kind: DiffLineKind::Context,
                    text: old_mid[i].to_owned(),
                });
                i += 1;
                j += 1;
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                raw.push(DiffLine {
                    kind: DiffLineKind::Removed,
                    text: old_mid[i].to_owned(),
                });
                i += 1;
            } else {
                raw.push(DiffLine {
                    kind: DiffLineKind::Added,
                    text: new_mid[j].to_owned(),
                });
                j += 1;
            }
        }
        while i < m {
            raw.push(DiffLine {
                kind: DiffLineKind::Removed,
                text: old_mid[i].to_owned(),
            });
            i += 1;
        }
        while j < n {
            raw.push(DiffLine {
                kind: DiffLineKind::Added,
                text: new_mid[j].to_owned(),
            });
            j += 1;
        }
    } else {
        let half = (MAX_DIFF_LINES / 2).saturating_sub(4).max(1);
        for &line in old_mid.iter().take(half) {
            raw.push(DiffLine {
                kind: DiffLineKind::Removed,
                text: line.to_owned(),
            });
        }
        if old_mid.len() > half {
            raw.push(DiffLine {
                kind: DiffLineKind::Omitted,
                text: format!("… {} more removed lines …", old_mid.len() - half),
            });
        }
        for &line in new_mid.iter().take(half) {
            raw.push(DiffLine {
                kind: DiffLineKind::Added,
                text: line.to_owned(),
            });
        }
        if new_mid.len() > half {
            raw.push(DiffLine {
                kind: DiffLineKind::Omitted,
                text: format!("… {} more added lines …", new_mid.len() - half),
            });
        }
    }

    let suffix_start = old.len() - suffix;
    let keep_suffix_end = (suffix_start + DIFF_CONTEXT).min(old.len());
    for &line in &old[suffix_start..keep_suffix_end] {
        raw.push(DiffLine {
            kind: DiffLineKind::Context,
            text: line.to_owned(),
        });
    }
    let tail_omitted = old.len().saturating_sub(keep_suffix_end);
    if tail_omitted > 0 {
        raw.push(DiffLine {
            kind: DiffLineKind::Omitted,
            text: format!("… {tail_omitted} unchanged lines …"),
        });
    }

    if raw.len() > MAX_DIFF_LINES {
        let extra = raw.len() - MAX_DIFF_LINES;
        raw.truncate(MAX_DIFF_LINES);
        raw.push(DiffLine {
            kind: DiffLineKind::Omitted,
            text: format!("… {extra} more diff lines …"),
        });
    }
    raw
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn line_diff_marks_removed_and_added_lines_with_context() {
        let before = "SELECT\n  id,\n  amount\nFROM orders\nWHERE status = 'open';";
        let after = "SELECT\n  id,\n  total_amount\nFROM orders\nWHERE status = 'paid';";
        let diff = compact_line_diff(before, after);
        assert!(
            diff.iter()
                .any(|l| l.kind == DiffLineKind::Removed && l.text.contains("amount"))
        );
        assert!(
            diff.iter()
                .any(|l| l.kind == DiffLineKind::Added && l.text.contains("total_amount"))
        );
        assert!(
            diff.iter()
                .any(|l| l.kind == DiffLineKind::Context && l.text == "FROM orders")
        );
    }

    #[::core::prelude::v1::test]
    fn identical_sql_produces_empty_diff() {
        assert!(compact_line_diff("SELECT 1;", "SELECT 1;").is_empty());
    }

    #[::core::prelude::v1::test]
    fn large_replacement_diff_shows_both_removed_and_added_lines() {
        let before = (0..205)
            .map(|i| format!("old_col_{i},"))
            .collect::<Vec<_>>()
            .join("\n");
        let after = (0..205)
            .map(|i| format!("new_col_{i},"))
            .collect::<Vec<_>>()
            .join("\n");
        let diff = compact_line_diff(&before, &after);
        assert!(diff.iter().any(|l| l.kind == DiffLineKind::Removed));
        assert!(diff.iter().any(|l| l.kind == DiffLineKind::Added));
        assert!(diff.len() <= MAX_DIFF_LINES + 1);
    }
}
