use std::{
    any::Any,
    collections::HashMap,
    fmt,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use gpui::{AnyElement, App, IntoElement, SharedString, Window};
use markdown::{ParseOptions, mdast};

use super::{InlineElement, InlineRenderContext};
use crate::text::node::Span;

static MARKDOWN_EXTENSIONS_REVISION: AtomicU64 = AtomicU64::new(1);

/// Re-export of the Markdown AST types used by custom parsers.
pub use markdown::mdast as markdown_ast;

/// Type for a custom Markdown block parser.
///
/// Parsers run during Markdown AST conversion, often on a background task. They
/// must not depend on [`Window`] or [`App`]; return parsed, reusable data in a
/// [`MarkdownNode`] and render it later with a block renderer.
pub type MarkdownBlockParserFn =
    dyn for<'a> Fn(&mdast::Node, &MarkdownParseContext<'a>) -> Option<MarkdownNode> + Send + Sync;

/// Type for a custom Markdown block renderer.
pub type MarkdownBlockRenderFn =
    dyn Fn(&MarkdownNode, &mut Window, &mut App) -> AnyElement + Send + Sync;

/// Parser for a single inline AST node; follows the block parser contract.
type MarkdownInlineParserFn = MarkdownBlockParserFn;

/// Splits an inline plain-text run into custom inline nodes.
type MarkdownInlineTextParserFn = dyn for<'a> Fn(&str, &MarkdownParseContext<'a>) -> Vec<(Range<usize>, MarkdownNode)>
    + Send
    + Sync;

/// Produces a native GPUI inline element, or `None` for atomic text fallback.
/// Read prepared resources here; start asynchronous work outside rendering.
type MarkdownInlineRenderFn = dyn Fn(&MarkdownNode, &InlineRenderContext, &mut Window, &mut App) -> Option<InlineElement>
    + Send
    + Sync;

/// A reusable Markdown extension that parses and renders one custom node.
pub trait MarkdownPlugin: Send + Sync + 'static {
    /// Whether this plugin produces block-level nodes.
    ///
    /// Plugins are inline by default. Block plugins should return `true`.
    fn is_block(&self) -> bool {
        false
    }

    /// Stable name for nodes produced by this plugin.
    fn name(&self) -> &str;

    /// Convert an mdast node into a custom Markdown node.
    fn parse(&self, node: &mdast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode>;

    /// Split an inline plain-text run into custom inline nodes.
    ///
    /// Returned ranges are UTF-8 byte offsets into `text`, sorted and
    /// non-overlapping. Text outside the ranges stays ordinary text.
    fn parse_inline_text(
        &self,
        _text: &str,
        _cx: &MarkdownParseContext<'_>,
    ) -> Vec<(Range<usize>, MarkdownNode)> {
        Vec::new()
    }

    /// Render a custom Markdown node produced by this plugin.
    fn render(&self, node: &MarkdownNode, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        node.as_text().to_string()
    }

    /// Render an inline node using the existing `render` implementation.
    /// Override this only when inherited layout context or an explicit baseline is needed.
    fn render_inline(
        &self,
        node: &MarkdownNode,
        _context: &InlineRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        Some(InlineElement::new(self.render(node, window, cx)))
    }
}

/// Context passed to custom Markdown parsers.
pub struct MarkdownParseContext<'a> {
    source: &'a str,
    offset: usize,
    pub(crate) text_range: Option<Range<usize>>,
    pub(crate) keeps_line_breaks: bool,
}

impl<'a> MarkdownParseContext<'a> {
    pub(crate) fn new(source: &'a str, offset: usize) -> Self {
        Self {
            source,
            offset,
            text_range: None,
            keeps_line_breaks: false,
        }
    }

    /// Source text for the Markdown fragment currently being parsed.
    pub fn source(&self) -> &'a str {
        self.source
    }

    /// Byte offset of `source` in the full document when parsing an appended
    /// fragment.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// Full-document UTF-8 source byte range of the current `Node::Text` run
    /// during [`MarkdownPlugin::parse_inline_text`].
    pub fn text_range(&self) -> Option<Range<usize>> {
        self.text_range.clone()
    }

    /// Raw Markdown source slice of the current `Node::Text` run during
    /// [`MarkdownPlugin::parse_inline_text`].
    pub fn text_source(&self) -> Option<&'a str> {
        let range = self.text_range.as_ref()?;
        let start = range.start.checked_sub(self.offset)?;
        let end = range.end.checked_sub(self.offset)?;
        self.source.get(start..end)
    }

    /// Map full-document UTF-8 source byte ranges inside [`Self::text_range`]
    /// to their corresponding UTF-8 byte ranges inside the decoded `text`
    /// passed to [`MarkdownPlugin::parse_inline_text`].
    ///
    /// Runs in a single linear pass over the current `Node::Text` slice using
    /// exact CommonMark escape and HTML5 character-reference decoding. Any
    /// target outside [`Self::text_range`] or whose endpoints cannot be mapped
    /// cleanly produces `None`.
    pub fn map_text_source_ranges(
        &self,
        decoded: &str,
        targets: &[Range<usize>],
    ) -> Vec<Option<Range<usize>>> {
        if targets.is_empty() {
            return Vec::new();
        }
        let (Some(range), Some(node_source)) = (self.text_range.as_ref(), self.text_source())
        else {
            return vec![None; targets.len()];
        };
        let Some(start_in_source) = range.start.checked_sub(self.offset) else {
            return vec![None; targets.len()];
        };
        let escaped_start = starts_with_escaped_punct(self.source, start_in_source, node_source);
        let mut rel_targets = Vec::with_capacity(targets.len());
        let mut rel_indices = Vec::with_capacity(targets.len());
        for (idx, target) in targets.iter().enumerate() {
            if target.start >= range.start && target.end <= range.end && target.start <= target.end
            {
                rel_targets.push((target.start - range.start)..(target.end - range.start));
                rel_indices.push(idx);
            }
        }
        if rel_targets.is_empty() {
            return vec![None; targets.len()];
        }
        let mapped = Self::map_markdown_source_ranges(
            node_source,
            decoded,
            self.keeps_line_breaks,
            escaped_start,
            &rel_targets,
        );
        let mut out = vec![None; targets.len()];
        for (idx, range) in rel_indices.into_iter().zip(mapped) {
            out[idx] = range;
        }
        out
    }

    /// Map UTF-8 byte ranges relative to a raw Markdown `Node::Text` source
    /// slice `node_source` into the corresponding UTF-8 byte ranges inside its
    /// decoded and line-break-normalized text `decoded`.
    pub fn map_markdown_source_ranges(
        node_source: &str,
        decoded: &str,
        keeps_line_breaks: bool,
        starts_with_escaped_punct: bool,
        targets: &[Range<usize>],
    ) -> Vec<Option<Range<usize>>> {
        map_markdown_source_ranges_impl(
            node_source,
            decoded,
            keeps_line_breaks,
            starts_with_escaped_punct,
            targets,
        )
    }

    /// Source slice for a specific mdast node.
    pub fn node_source(&self, node: &mdast::Node) -> Option<&'a str> {
        let position = node.position()?;
        self.source.get(position.start.offset..position.end.offset)
    }
}

/// Whether byte 0 of `node_source` at `start_in_source` was produced by a
/// CommonMark `CharacterEscapeValue` whose leading `\` sits immediately before
/// `node_source` in `full_source`.
fn starts_with_escaped_punct(full_source: &str, start_in_source: usize, node_source: &str) -> bool {
    let Some(&first) = node_source.as_bytes().first() else {
        return false;
    };
    if !first.is_ascii_punctuation() || start_in_source == 0 {
        return false;
    }
    let backslashes = full_source.as_bytes()[..start_in_source]
        .iter()
        .rev()
        .take_while(|&&b| b == b'\\')
        .count();
    backslashes % 2 == 1
}

/// Decode a CommonMark HTML character reference at the start of `src` using the
/// exact rules of `markdown-rs` (`&#...;`, `&#x...;`, or HTML5 `&name;`).
/// Returns `(consumed_source_bytes, decoded_string)`.
fn decode_markdown_entity(src: &str) -> Option<(usize, String)> {
    let bytes = src.as_bytes();
    if *bytes.first()? != b'&' {
        return None;
    }
    if bytes.get(1) == Some(&b'#') {
        if matches!(bytes.get(2), Some(b'x' | b'X')) {
            let mut len = 0;
            while len < 6 && bytes.get(3 + len).is_some_and(u8::is_ascii_hexdigit) {
                len += 1;
            }
            if len > 0 && bytes.get(3 + len) == Some(&b';') {
                return Some((4 + len, markdown::decode_numeric(&src[3..3 + len], 16)));
            }
            return None;
        }
        let mut len = 0;
        while len < 7 && bytes.get(2 + len).is_some_and(u8::is_ascii_digit) {
            len += 1;
        }
        if len > 0 && bytes.get(2 + len) == Some(&b';') {
            return Some((3 + len, markdown::decode_numeric(&src[2..2 + len], 10)));
        }
        return None;
    }

    let mut len = 0;
    while len < 31 && bytes.get(1 + len).is_some_and(u8::is_ascii_alphanumeric) {
        len += 1;
    }
    if len > 0 && bytes.get(1 + len) == Some(&b';') {
        let name = &src[1..1 + len];
        if let Some(decoded) = markdown::decode_named(name, true) {
            return Some((2 + len, decoded));
        }
    }
    None
}

/// Consume CommonMark blockquote markers (`[0..=3 cols] '>' [' ' | '\t']?`) and
/// leading paragraph continuation indentation (`' ' | '\t'`) at the start of a
/// continuation line.
fn consume_continuation_prefix(src: &str) -> usize {
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut col = 0usize;
    let mut indent = 0usize;
    loop {
        while let Some(&b) = bytes.get(i) {
            match b {
                b' ' => {
                    i += 1;
                    col += 1;
                    indent += 1;
                }
                b'\t' => {
                    let step = 4 - (col % 4);
                    i += 1;
                    col += step;
                    indent += step;
                }
                _ => break,
            }
        }
        if indent <= 3 && bytes.get(i) == Some(&b'>') {
            i += 1;
            col += 1;
            indent = 0;
            if bytes.get(i) == Some(&b' ') {
                i += 1;
                col += 1;
            } else if bytes.get(i) == Some(&b'\t') {
                let step = 4 - (col % 4);
                i += 1;
                col += step;
                indent = step - 1;
            }
            continue;
        }
        return i;
    }
}

/// Count leading `(' ' | '\t' | '>')` bytes emitted into `decoded` by
/// `src_tail` (immediately after a continuation line's leading
/// `(' ' | '\t' | '>')*` prefix), using the same escape, entity, and EOL rules
/// as [`try_decode_line`]. Returns `(emitted_ws_bytes, reached_end)`.
fn measure_tail_ws_len(
    src_tail: &str,
    merge_leading_lf_entity: bool,
    line_ends_with_lf: bool,
    expected_eol: u8,
) -> (usize, bool) {
    let mut rel = 0usize;
    let mut ws = 0usize;
    while rel < src_tail.len() {
        let s = &src_tail[rel..];
        if s.as_bytes()[0] == b'\\'
            && let Some(&next_b) = s.as_bytes().get(1)
            && next_b.is_ascii_punctuation()
        {
            if next_b == b'>' {
                ws += 1;
                rel += 2;
                continue;
            }
            return (ws, false);
        }
        if s.as_bytes()[0] == b'&'
            && let Some((ent_len, ent_dec)) = decode_markdown_entity(s)
        {
            if rel == 0 && merge_leading_lf_entity && ent_dec == "\n" {
                rel += ent_len;
                continue;
            }
            if ent_dec == "\r" {
                let next_rel = rel + ent_len;
                if let Some((lf_len, lf_dec)) = decode_markdown_entity(&s[ent_len..])
                    && lf_dec == "\n"
                {
                    if expected_eol == b' ' {
                        ws += 1;
                        rel = next_rel + lf_len;
                        continue;
                    }
                    return (ws, false);
                }
                if next_rel == src_tail.len() && line_ends_with_lf {
                    rel = next_rel;
                    continue;
                }
                if expected_eol == b' ' {
                    ws += 1;
                    rel = next_rel;
                    continue;
                }
                return (ws, false);
            }
            if ent_dec == "\n" {
                if expected_eol == b' ' {
                    ws += 1;
                    rel += ent_len;
                    continue;
                }
                return (ws, false);
            }
            let prefix_ws = ent_dec
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t' | b'>'))
                .count();
            ws += prefix_ws;
            if prefix_ws < ent_dec.len() {
                return (ws, false);
            }
            rel += ent_len;
            continue;
        }
        if matches!(s.as_bytes()[0], b' ' | b'\t' | b'>') {
            ws += 1;
            rel += 1;
            continue;
        }
        return (ws, false);
    }
    (ws, true)
}

struct LineMatch {
    next_dec: usize,
    next_start_cursor: usize,
    next_end_cursor: usize,
    starts: Vec<(usize, usize)>,
    ends: Vec<(usize, usize)>,
}

fn record_boundaries(
    src_pos: usize,
    dec_pos: usize,
    starts: &[(usize, usize)],
    ends: &[(usize, usize)],
    start_cursor: &mut usize,
    end_cursor: &mut usize,
    out_starts: &mut Vec<(usize, usize)>,
    out_ends: &mut Vec<(usize, usize)>,
) {
    while *start_cursor < starts.len() && starts[*start_cursor].0 < src_pos {
        *start_cursor += 1;
    }
    while *start_cursor < starts.len() && starts[*start_cursor].0 == src_pos {
        out_starts.push((starts[*start_cursor].1, dec_pos));
        *start_cursor += 1;
    }
    while *end_cursor < ends.len() && ends[*end_cursor].0 < src_pos {
        *end_cursor += 1;
    }
    while *end_cursor < ends.len() && ends[*end_cursor].0 == src_pos {
        out_ends.push((ends[*end_cursor].1, dec_pos));
        *end_cursor += 1;
    }
}

#[allow(clippy::too_many_arguments)]
fn try_decode_line(
    line_src: &str,
    line_base: usize,
    content_end: usize,
    cut: usize,
    first_char_literal: bool,
    merge_leading_lf_entity: bool,
    has_line_ending: bool,
    line_ends_with_lf: bool,
    expected_eol: u8,
    decoded: &str,
    dec_start: usize,
    starts: &[(usize, usize)],
    ends: &[(usize, usize)],
    mut start_cursor: usize,
    mut end_cursor: usize,
) -> Option<LineMatch> {
    let mut rel = cut;
    let mut dec = dec_start;
    let mut out_starts = Vec::new();
    let mut out_ends = Vec::new();

    while rel < content_end {
        record_boundaries(
            line_base + rel,
            dec,
            starts,
            ends,
            &mut start_cursor,
            &mut end_cursor,
            &mut out_starts,
            &mut out_ends,
        );

        let s = &line_src[rel..content_end];
        let d = decoded.get(dec..)?;

        if !(rel == 0 && first_char_literal) {
            // 1. CommonMark ASCII punctuation escape (`\<punct>` -> `<punct>`).
            if s.as_bytes()[0] == b'\\'
                && let Some(&next_b) = s.as_bytes().get(1)
                && next_b.is_ascii_punctuation()
            {
                if d.as_bytes().first() != Some(&next_b) {
                    return None;
                }
                rel += 2;
                dec += 1;
                continue;
            }

            // 2. CommonMark HTML character reference (`&amp;`, `&#123;`, etc.).
            if s.as_bytes()[0] == b'&'
                && let Some((ent_len, ent_dec)) = decode_markdown_entity(s)
            {
                // A bare `\r` at the end of the previous source line combined
                // with a leading `\n` entity (`&#10;` / `&NewLine;`) into one
                // normalized CRLF line ending already consumed at line end.
                if rel == cut && merge_leading_lf_entity && ent_dec == "\n" {
                    rel += ent_len;
                    continue;
                }
                if ent_dec == "\r" {
                    let next_rel = rel + ent_len;
                    if let Some((lf_len, lf_dec)) = decode_markdown_entity(&s[ent_len..])
                        && lf_dec == "\n"
                    {
                        if d.as_bytes().first() != Some(&expected_eol) {
                            return None;
                        }
                        rel = next_rel + lf_len;
                        dec += 1;
                        continue;
                    }
                    if next_rel == content_end && line_ends_with_lf {
                        rel = next_rel;
                        continue;
                    }
                    if d.as_bytes().first() != Some(&expected_eol) {
                        return None;
                    }
                    rel = next_rel;
                    dec += 1;
                    continue;
                }
                if ent_dec == "\n" {
                    if d.as_bytes().first() != Some(&expected_eol) {
                        return None;
                    }
                    rel += ent_len;
                    dec += 1;
                    continue;
                }
                if !d.starts_with(&ent_dec) {
                    return None;
                }
                rel += ent_len;
                dec += ent_dec.len();
                continue;
            }
        }

        // 3. Literal UTF-8 character.
        let src_ch = s.chars().next()?;
        let dec_ch = d.chars().next()?;
        if src_ch != dec_ch {
            return None;
        }
        let ch_len = src_ch.len_utf8();
        rel += ch_len;
        dec += ch_len;
    }

    record_boundaries(
        line_base + content_end,
        dec,
        starts,
        ends,
        &mut start_cursor,
        &mut end_cursor,
        &mut out_starts,
        &mut out_ends,
    );

    if has_line_ending {
        if decoded.as_bytes().get(dec) != Some(&expected_eol) {
            return None;
        }
        Some(LineMatch {
            next_dec: dec + 1,
            next_start_cursor: start_cursor,
            next_end_cursor: end_cursor,
            starts: out_starts,
            ends: out_ends,
        })
    } else if dec == decoded.len() {
        Some(LineMatch {
            next_dec: dec,
            next_start_cursor: start_cursor,
            next_end_cursor: end_cursor,
            starts: out_starts,
            ends: out_ends,
        })
    } else {
        None
    }
}

fn map_markdown_source_ranges_impl(
    node_source: &str,
    decoded: &str,
    keeps_line_breaks: bool,
    starts_with_escaped_punct: bool,
    targets: &[Range<usize>],
) -> Vec<Option<Range<usize>>> {
    if targets.is_empty() {
        return Vec::new();
    }

    let mut out = vec![None; targets.len()];
    if node_source == decoded {
        for (idx, target) in targets.iter().enumerate() {
            if target.start <= target.end
                && target.end <= node_source.len()
                && node_source.is_char_boundary(target.start)
                && node_source.is_char_boundary(target.end)
            {
                out[idx] = Some(target.clone());
            }
        }
        return out;
    }

    let mut starts: Vec<(usize, usize)> = Vec::with_capacity(targets.len());
    let mut ends: Vec<(usize, usize)> = Vec::with_capacity(targets.len());
    for (idx, target) in targets.iter().enumerate() {
        if target.start <= target.end
            && target.end <= node_source.len()
            && node_source.is_char_boundary(target.start)
            && node_source.is_char_boundary(target.end)
        {
            starts.push((target.start, idx));
            ends.push((target.end, idx));
        }
    }
    if starts.is_empty() {
        return out;
    }
    starts.sort_unstable_by_key(|&(pos, _)| pos);
    ends.sort_unstable_by_key(|&(pos, _)| pos);

    let mut mapped_starts: Vec<Option<usize>> = vec![None; targets.len()];
    let mut mapped_ends: Vec<Option<usize>> = vec![None; targets.len()];
    let mut start_cursor = 0usize;
    let mut end_cursor = 0usize;
    let mut src_idx = 0usize;
    let mut dec_idx = 0usize;
    let mut line_start = false;
    let mut prev_ended_with_bare_cr = false;
    let expected_eol = if keeps_line_breaks { b'\n' } else { b' ' };
    let bytes = node_source.as_bytes();

    loop {
        let mut line_end = src_idx;
        while line_end < bytes.len() && !matches!(bytes[line_end], b'\r' | b'\n') {
            line_end += 1;
        }
        let has_line_ending = line_end < bytes.len();
        let line_ends_with_lf = bytes.get(line_end) == Some(&b'\n');
        let line_src = &node_source[src_idx..line_end];
        let content_end = if has_line_ending {
            line_src.trim_end_matches([' ', '\t']).len()
        } else {
            line_src.len()
        };
        let first_char_literal = src_idx == 0 && starts_with_escaped_punct;

        let matched = if !line_start {
            try_decode_line(
                line_src,
                src_idx,
                content_end,
                0,
                first_char_literal,
                false,
                has_line_ending,
                line_ends_with_lf,
                expected_eol,
                decoded,
                dec_idx,
                &starts,
                &ends,
                start_cursor,
                end_cursor,
            )
        } else {
            let prefix_slice = &line_src[..content_end];
            let prefix_end = prefix_slice
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t' | b'>'))
                .count();
            let cut1 = consume_continuation_prefix(prefix_slice);
            let leading_ws = prefix_slice
                .bytes()
                .take_while(|b| matches!(b, b' ' | b'\t'))
                .count();
            let cut3 = leading_ws + consume_continuation_prefix(&prefix_slice[leading_ws..]);

            // Up to four O(line_len) deterministic continuation-prefix cuts:
            // 1. Standard CommonMark blockquote + indent (`cut1`)
            // 2. Full stripped prefix (`prefix_end`) for deeply nested list+blockquote
            // 3. List-indented blockquote + indent (`cut3`)
            // 4. Exact prefix-length difference against `decoded` (`cut4`)
            let mut candidates: [Option<usize>; 4] = [Some(cut1), None, None, None];
            let mut n_candidates = 1usize;
            for cand in [prefix_end, cut3] {
                if !candidates[..n_candidates].contains(&Some(cand)) {
                    candidates[n_candidates] = Some(cand);
                    n_candidates += 1;
                }
            }

            let mut found = None;
            for cand in candidates[..n_candidates].iter().flatten().copied() {
                found = try_decode_line(
                    line_src,
                    src_idx,
                    content_end,
                    cand,
                    false,
                    prev_ended_with_bare_cr,
                    has_line_ending,
                    line_ends_with_lf,
                    expected_eol,
                    decoded,
                    dec_idx,
                    &starts,
                    &ends,
                    start_cursor,
                    end_cursor,
                );
                if found.is_some() {
                    break;
                }
            }

            if found.is_none() && prefix_end > 0 && decoded.as_bytes().get(dec_idx) == Some(&b'>') {
                let (tail_ws_len, reached_end) = measure_tail_ws_len(
                    &line_src[prefix_end..content_end],
                    prev_ended_with_bare_cr,
                    line_ends_with_lf,
                    expected_eol,
                );
                if !reached_end || !has_line_ending || expected_eol != b' ' {
                    let dec_ws_len = decoded[dec_idx..]
                        .bytes()
                        .take_while(|b| matches!(b, b' ' | b'\t' | b'>'))
                        .count();
                    if let Some(literal_len) = dec_ws_len.checked_sub(tail_ws_len)
                        && let Some(cut4) = prefix_end.checked_sub(literal_len)
                        && !candidates[..n_candidates].contains(&Some(cut4))
                    {
                        found = try_decode_line(
                            line_src,
                            src_idx,
                            content_end,
                            cut4,
                            false,
                            prev_ended_with_bare_cr,
                            has_line_ending,
                            line_ends_with_lf,
                            expected_eol,
                            decoded,
                            dec_idx,
                            &starts,
                            &ends,
                            start_cursor,
                            end_cursor,
                        );
                    }
                }
            }
            found
        };

        let Some(line_match) = matched else {
            return vec![None; targets.len()];
        };
        for (idx, pos) in line_match.starts {
            mapped_starts[idx] = Some(pos);
        }
        for (idx, pos) in line_match.ends {
            mapped_ends[idx] = Some(pos);
        }
        start_cursor = line_match.next_start_cursor;
        end_cursor = line_match.next_end_cursor;
        dec_idx = line_match.next_dec;

        if !has_line_ending {
            break;
        }
        let is_crlf =
            bytes.get(line_end) == Some(&b'\r') && bytes.get(line_end + 1) == Some(&b'\n');
        prev_ended_with_bare_cr = bytes.get(line_end) == Some(&b'\r') && !is_crlf;
        src_idx = if is_crlf { line_end + 2 } else { line_end + 1 };
        line_start = true;
    }

    for idx in 0..targets.len() {
        if let (Some(start), Some(end)) = (mapped_starts[idx], mapped_ends[idx])
            && start <= end
            && end <= decoded.len()
            && decoded.is_char_boundary(start)
            && decoded.is_char_boundary(end)
        {
            out[idx] = Some(start..end);
        }
    }
    out
}

/// A custom Markdown node produced by [`MarkdownExtensions`].
#[derive(Clone)]
pub struct MarkdownNode {
    name: SharedString,
    text: SharedString,
    markdown: SharedString,
    accessibility_label: Option<SharedString>,
    data: Arc<dyn Any + Send + Sync>,
    pub(crate) span: Option<Span>,
}

impl MarkdownNode {
    /// Create a custom Markdown node with a stable name and typed data.
    pub fn new<T>(name: impl Into<SharedString>, data: T) -> Self
    where
        T: Any + Send + Sync + 'static,
    {
        Self {
            name: name.into(),
            text: SharedString::default(),
            markdown: SharedString::default(),
            accessibility_label: None,
            data: Arc::new(data),
            span: None,
        }
    }

    /// Stable name for this custom node.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Text representation of this custom node.
    pub fn as_text(&self) -> &str {
        &self.text
    }

    /// Markdown representation of this custom node.
    pub fn as_markdown(&self) -> &str {
        &self.markdown
    }

    /// Full-document UTF-8 source byte range, including syntax delimiters.
    pub fn source_range(&self) -> Option<Range<usize>> {
        self.span.map(|span| span.start..span.end)
    }

    /// Name exposed to accessibility clients, defaulting to the plain text.
    pub fn accessibility_name(&self) -> &str {
        self.accessibility_label.as_deref().unwrap_or(&self.text)
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        self.accessibility_label = (!label.is_empty()).then_some(label);
        self
    }

    /// Plain text, sharing this node's buffer.
    ///
    /// The inline flow rebuilds its items every frame and holds text by value,
    /// so going through [`Self::as_text`] would allocate a `String` per object
    /// per frame.
    pub(crate) fn shared_text(&self) -> SharedString {
        self.text.clone()
    }

    /// Accessible name, sharing this node's buffer. Defaults to the plain text.
    pub(crate) fn shared_accessibility_name(&self) -> SharedString {
        self.accessibility_label
            .clone()
            .unwrap_or_else(|| self.text.clone())
    }

    pub(crate) fn with_inline_source(mut self, source: &str) -> Self {
        if self.text.is_empty() {
            self.text = source.to_string().into();
        }
        if self.markdown.is_empty() {
            self.markdown = source.to_string().into();
        }
        self
    }

    /// Set the text representation of this custom node.
    pub fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.text = text.into();
        self
    }

    /// Set the Markdown representation of this custom node.
    pub fn markdown(mut self, markdown: impl Into<SharedString>) -> Self {
        self.markdown = markdown.into();
        self
    }

    /// Read typed data.
    pub fn data<T>(&self) -> Option<&T>
    where
        T: Any + Send + Sync + 'static,
    {
        self.data.downcast_ref()
    }

    pub(crate) fn set_span(&mut self, span: Option<Span>) {
        self.span = span;
    }

    pub(crate) fn to_markdown(&self) -> String {
        if self.markdown.is_empty() {
            self.text.to_string()
        } else {
            self.markdown.to_string()
        }
    }
}

impl fmt::Debug for MarkdownNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MarkdownNode")
            .field("name", &self.name)
            .field("text", &self.text)
            .field("markdown", &self.markdown)
            .field("span", &self.span)
            .finish_non_exhaustive()
    }
}

impl PartialEq for MarkdownNode {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.text == other.text
            && self.markdown == other.markdown
            && self.accessibility_label == other.accessibility_label
            && self.span == other.span
    }
}

/// Registry for custom Markdown parsing and rendering.
#[derive(Clone, Default)]
pub struct MarkdownExtensions {
    enable_mdx: bool,
    enable_frontmatter: bool,
    keep_line_breaks: bool,
    block_parsers: Vec<Arc<MarkdownBlockParserFn>>,
    block_renderers: HashMap<SharedString, Arc<MarkdownBlockRenderFn>>,
    inline_parsers: Vec<Arc<MarkdownInlineParserFn>>,
    inline_text_parsers: Vec<Arc<MarkdownInlineTextParserFn>>,
    inline_renderers: HashMap<SharedString, Arc<MarkdownInlineRenderFn>>,
    revision: u64,
    parser_revision: u64,
}

impl MarkdownExtensions {
    /// Change this revision when parser captures or plugin configuration change.
    /// Reusing it allows equivalent registrations rebuilt during rendering to
    /// retain the parsed document. Renderer-only changes do not need a new value.
    pub fn parser_revision(mut self, revision: u64) -> Self {
        self.parser_revision = revision;
        self.bump_revision();
        self
    }

    /// Enable YAML frontmatter parsing.
    ///
    /// Frontmatter is disabled by default because it is not part of CommonMark
    /// or GFM. Register a block parser or [`MarkdownPlugin`] to render the
    /// resulting [`mdast::Node::Yaml`] node.
    pub fn frontmatter(mut self) -> Self {
        self.enable_frontmatter = true;
        self.bump_revision();
        self
    }

    /// Show each line ending in a paragraph as a line break.
    ///
    /// CommonMark joins the lines of a paragraph with spaces. Use this for
    /// text that a person typed, where a line ending is meant as a break.
    pub fn line_breaks(mut self) -> Self {
        self.keep_line_breaks = true;
        self.bump_revision();
        self
    }

    pub(crate) fn keeps_line_breaks(&self) -> bool {
        self.keep_line_breaks
    }

    /// Enable MDX JSX/expression constructs.
    ///
    /// This disables raw HTML constructs because `markdown-rs` gives HTML
    /// priority over MDX when both are enabled.
    pub fn mdx(mut self) -> Self {
        self.enable_mdx = true;
        self.bump_revision();
        self
    }

    /// Register a parser for block-level Markdown AST nodes.
    pub fn block_parser<F>(mut self, parser: F) -> Self
    where
        F: for<'a> Fn(&mdast::Node, &MarkdownParseContext<'a>) -> Option<MarkdownNode>
            + Send
            + Sync
            + 'static,
    {
        self.push_block_parser(parser);
        self
    }

    /// Register a renderer for a custom block node name.
    pub fn block_renderer<F, E>(mut self, name: impl Into<SharedString>, renderer: F) -> Self
    where
        F: Fn(&MarkdownNode, &mut Window, &mut App) -> E + Send + Sync + 'static,
        E: IntoElement,
    {
        self.push_block_renderer(name, renderer);
        self
    }

    /// Apply a reusable Markdown plugin.
    pub fn plugin<P>(self, plugin: P) -> Self
    where
        P: MarkdownPlugin,
    {
        let plugin = Arc::new(plugin);
        let name = SharedString::from(plugin.name().to_string());
        let parser = plugin.clone();
        let renderer = plugin;

        if parser.is_block() {
            let mut extensions = self.block_parser(move |node, cx| parser.parse(node, cx));
            extensions.push_block_renderer(name, move |node, window, cx| {
                renderer.render(node, window, cx).into_any_element()
            });
            extensions
        } else {
            let mut extensions = self;
            let text_parser = parser.clone();
            extensions
                .inline_parsers
                .push(Arc::new(move |node, cx| parser.parse(node, cx)));
            extensions
                .inline_text_parsers
                .push(Arc::new(move |text, cx| {
                    text_parser.parse_inline_text(text, cx)
                }));
            extensions.inline_renderers.insert(
                name,
                Arc::new(move |node, context, window, cx| {
                    renderer.render_inline(node, context, window, cx)
                }),
            );
            extensions.bump_revision();
            extensions
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether replacing these extension handles can change the parsed tree.
    ///
    /// Render methods commonly rebuild equivalent plugin closures every frame.
    /// Their globally unique revisions differ, but the parser shape remains
    /// stable; render handles may be refreshed without reparsing the document.
    pub(crate) fn has_same_parser_configuration(&self, other: &Self) -> bool {
        self.parser_revision == other.parser_revision
            && self.enable_mdx == other.enable_mdx
            && self.enable_frontmatter == other.enable_frontmatter
            && self.keep_line_breaks == other.keep_line_breaks
            && self.block_parsers.len() == other.block_parsers.len()
            && self.block_renderers.len() == other.block_renderers.len()
            && self.inline_parsers.len() == other.inline_parsers.len()
            && self.inline_text_parsers.len() == other.inline_text_parsers.len()
            && self.inline_renderers.len() == other.inline_renderers.len()
            && self
                .inline_renderers
                .keys()
                .all(|name| other.inline_renderers.contains_key(name))
            && self
                .block_renderers
                .keys()
                .all(|name| other.block_renderers.contains_key(name))
    }

    pub(crate) fn push_block_parser<F>(&mut self, parser: F)
    where
        F: for<'a> Fn(&mdast::Node, &MarkdownParseContext<'a>) -> Option<MarkdownNode>
            + Send
            + Sync
            + 'static,
    {
        self.block_parsers.push(Arc::new(parser));
        self.bump_revision();
    }

    pub(crate) fn push_block_renderer<F, E>(&mut self, name: impl Into<SharedString>, renderer: F)
    where
        F: Fn(&MarkdownNode, &mut Window, &mut App) -> E + Send + Sync + 'static,
        E: IntoElement,
    {
        self.block_renderers.insert(
            name.into(),
            Arc::new(move |node, window, cx| renderer(node, window, cx).into_any_element()),
        );
        self.bump_revision();
    }

    pub(crate) fn parse_options(&self) -> ParseOptions {
        let mut options = ParseOptions::gfm();
        options.constructs.frontmatter = self.enable_frontmatter;
        options.constructs.math_text = true;
        // Both fences or neither: with only `math_text` on, the inline
        // construct swallows a `$$` block, so a block plugin matching
        // `Node::Math` never fires and the formula renders inline.
        options.constructs.math_flow = true;
        if self.enable_mdx {
            options.constructs.html_flow = false;
            options.constructs.html_text = false;
            options.constructs.mdx_expression_flow = true;
            options.constructs.mdx_expression_text = true;
            options.constructs.mdx_jsx_flow = true;
            options.constructs.mdx_jsx_text = true;
        }
        options
    }

    pub(crate) fn parse_block(
        &self,
        node: &mdast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        for parser in &self.block_parsers {
            if let Some(node) = parser(node, cx) {
                return Some(node);
            }
        }
        None
    }

    pub(crate) fn parse_inline(
        &self,
        node: &mdast::Node,
        cx: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        self.inline_parsers
            .iter()
            .find_map(|parser| parser(node, cx))
    }

    pub(crate) fn parse_inline_text(
        &self,
        text: &str,
        cx: &MarkdownParseContext<'_>,
    ) -> Vec<(Range<usize>, MarkdownNode)> {
        if self.inline_text_parsers.is_empty() || text.is_empty() {
            return Vec::new();
        }
        let mut matches = Vec::new();
        for parser in &self.inline_text_parsers {
            matches.extend(parser(text, cx).into_iter().filter(|(range, _)| {
                range.start < range.end
                    && range.end <= text.len()
                    && text.is_char_boundary(range.start)
                    && text.is_char_boundary(range.end)
            }));
        }
        if matches.len() > 1 {
            matches.sort_by_key(|(range, _)| range.start);
        }
        let mut accepted = Vec::with_capacity(matches.len());
        let mut cursor = 0;
        for (range, node) in matches {
            if range.start >= cursor {
                cursor = range.end;
                accepted.push((range, node));
            }
        }
        accepted
    }

    pub(crate) fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        self.inline_renderers
            .get(node.name())
            .and_then(|render| render(node, context, window, cx))
    }

    pub(crate) fn render_block(
        &self,
        node: &MarkdownNode,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.block_renderers
            .get(node.name())
            .map(|render| render(node, window, cx))
    }

    fn bump_revision(&mut self) {
        self.revision = MARKDOWN_EXTENSIONS_REVISION.fetch_add(1, Ordering::Relaxed);
    }
}

/// Test fixture that exercises the same plugin registration path as applications.
#[cfg(test)]
pub(super) struct TestInlinePlugin {
    name: &'static str,
    parser: Option<Arc<MarkdownInlineParserFn>>,
    renderer: Option<Arc<MarkdownInlineRenderFn>>,
}

#[cfg(test)]
impl TestInlinePlugin {
    pub(super) fn new(name: &'static str) -> Self {
        Self {
            name,
            parser: None,
            renderer: None,
        }
    }

    pub(super) fn parse_with<F>(mut self, parser: F) -> Self
    where
        F: for<'a> Fn(&mdast::Node, &MarkdownParseContext<'a>) -> Option<MarkdownNode>
            + Send
            + Sync
            + 'static,
    {
        self.parser = Some(Arc::new(parser));
        self
    }

    pub(super) fn render_with<F>(mut self, renderer: F) -> Self
    where
        F: Fn(&MarkdownNode, &InlineRenderContext, &mut Window, &mut App) -> Option<InlineElement>
            + Send
            + Sync
            + 'static,
    {
        self.renderer = Some(Arc::new(renderer));
        self
    }
}

#[cfg(test)]
impl MarkdownPlugin for TestInlinePlugin {
    fn name(&self) -> &str {
        self.name
    }

    fn parse(&self, node: &mdast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        self.parser.as_ref().and_then(|parse| parse(node, cx))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        self.renderer
            .as_ref()
            .and_then(|render| render(node, context, window, cx))
    }
}
