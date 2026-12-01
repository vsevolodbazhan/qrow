//! Conversation transcripts that Qrow keeps on this computer. A saved
//! conversation shows from its file, so that browsing does not start or wake
//! the harness.
//!
//! Each conversation has one JSON Lines file: a header line, then one line
//! for each entry, oldest first. A writer thread replaces the whole file
//! atomically, so a crash leaves the old or the new file.

use crate::sync::LockExt as _;
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeSet, VecDeque},
    io::{BufRead as _, BufReader, Read as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};
use uuid::Uuid;

pub const TRANSCRIPT_VERSION: u32 = 1;
/// A larger transcript loses its oldest entries when Qrow saves it.
pub const MAX_TRANSCRIPT_BYTES: usize = 8 * 1024 * 1024;
/// A larger entry keeps the start of its text and detail, so that one
/// entry cannot push all others out of the file.
pub const MAX_ENTRY_BYTES: usize = 1024 * 1024;
const TRUNCATION_NOTE: &str = "\n\n[Qrow saved only the start of this text.]";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoredSpeaker {
    User,
    Assistant,
    Activity,
    Error,
}

/// The state of a tool card. A card that was still running when Qrow saved
/// it keeps its step.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoredToolState {
    Running {
        step: String,
    },
    Done {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<String>,
    },
    QueryResult {
        rows: usize,
        more: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        elapsed_ms: Option<u64>,
    },
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoredWebLink {
    pub title: String,
    pub url: String,
}

/// Structured payload for an expanded tool card, persisted alongside the plain
/// text `detail` fallback for backwards compatibility.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoredToolDetail {
    SqlEdit {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<Uuid>,
        before_sql: String,
        after_sql: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        statement_start: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        statement_end: Option<usize>,
        #[serde(default)]
        reverted: bool,
    },
    SqlRun {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<Uuid>,
        sql: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        statement_start: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        statement_end: Option<usize>,
    },
    WebSearch {
        query: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        links: Vec<StoredWebLink>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoredTool {
    /// The canonical Qrow tool name, for example `query-run`.
    pub name: String,
    /// A short inline subject shown beside the tool name, for example `core.orders`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub state: StoredToolState,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoredMentionKind {
    Table { schema: String, relation: String },
    DbtModel { unique_id: String, name: String },
    Tab { tab_id: Uuid, title: String },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoredMention {
    pub token: String,
    pub kind: StoredMentionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StoredEntry {
    pub id: Uuid,
    pub speaker: StoredSpeaker,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<StoredTool>,
    /// The text of an expanded tool card: its query tab, arguments, and result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Optional structured view for SQL edits, SQL runs, and web searches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured: Option<StoredToolDetail>,
    /// Exact user prompt bound to a failed turn's error entry for Retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_prompt: Option<String>,
    /// Exact `@` mention identities bound to a user message or failed turn error.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retry_mentions: Vec<StoredMention>,
}

/// A saved conversation: its entries, oldest first, and the harness cursor
/// of the history before the first entry.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StoredTranscript {
    pub entries: Vec<StoredEntry>,
    pub older_cursor: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Header {
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    older_cursor: Option<String>,
}

/// The transcript file of `thread_id` in `directory`. An identifier that is
/// not safe as a file name has no file.
pub fn transcript_path(directory: &Path, thread_id: &str) -> Option<PathBuf> {
    let safe = !thread_id.is_empty()
        && thread_id.len() <= 128
        && !thread_id.starts_with('.')
        && thread_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    safe.then(|| directory.join(format!("{thread_id}.jsonl")))
}

/// Encodes a transcript. When it is larger than `MAX_TRANSCRIPT_BYTES`,
/// the oldest entries do not go in the file, and the file has no older
/// cursor, because the entries no longer follow it.
pub fn encode(transcript: &StoredTranscript) -> Vec<u8> {
    encode_with_limit(transcript, MAX_TRANSCRIPT_BYTES)
}

/// The entry with at most `MAX_ENTRY_BYTES` of text, detail, and structured data.
fn bounded(entry: &StoredEntry) -> Cow<'_, StoredEntry> {
    let structured_size = entry.structured.as_ref().map_or(0, |detail| match detail {
        StoredToolDetail::SqlEdit {
            before_sql,
            after_sql,
            ..
        } => before_sql.len() + after_sql.len(),
        StoredToolDetail::SqlRun { sql, .. } => sql.len(),
        StoredToolDetail::WebSearch {
            query,
            links,
            error,
        } => {
            query.len()
                + error.as_ref().map_or(0, String::len)
                + links
                    .iter()
                    .map(|link| link.title.len() + link.url.len())
                    .sum::<usize>()
        }
    });
    let size = entry.text.len() + entry.detail.as_ref().map_or(0, String::len) + structured_size;
    if size <= MAX_ENTRY_BYTES {
        return Cow::Borrowed(entry);
    }
    let cut = |text: &str, max: usize| {
        if text.len() <= max {
            return text.to_owned();
        }
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}{TRUNCATION_NOTE}", &text[..end])
    };
    let mut entry = entry.clone();
    entry.text = cut(&entry.text, MAX_ENTRY_BYTES / 3);
    entry.detail = entry
        .detail
        .as_deref()
        .map(|detail| cut(detail, MAX_ENTRY_BYTES / 3));
    if structured_size > MAX_ENTRY_BYTES / 3 {
        entry.structured = None;
    }
    Cow::Owned(entry)
}

fn encode_with_limit(transcript: &StoredTranscript, limit: usize) -> Vec<u8> {
    let header = |older_cursor: Option<String>| {
        let mut header = serde_json::to_vec(&Header {
            version: TRANSCRIPT_VERSION,
            older_cursor,
        })
        .expect("transcript header encodes");
        header.push(b'\n');
        header
    };
    let full_header = header(transcript.older_cursor.clone());
    let mut lines = VecDeque::new();
    let mut size = full_header.len();
    for entry in transcript.entries.iter().rev() {
        let Ok(mut line) = serde_json::to_vec(&bounded(entry)) else {
            continue;
        };
        line.push(b'\n');
        if size + line.len() > limit {
            break;
        }
        size += line.len();
        lines.push_front(line);
    }
    let header = if lines.len() == transcript.entries.len() {
        full_header
    } else {
        header(None)
    };
    let mut bytes = Vec::with_capacity(header.len() + size);
    bytes.extend_from_slice(&header);
    for line in lines {
        bytes.extend_from_slice(&line);
    }
    bytes
}

/// Decodes a transcript file. Returns `None` for a file of another version.
/// A damaged line does not stop the other entries.
pub fn decode(bytes: &[u8]) -> Option<StoredTranscript> {
    let mut lines = bytes.split(|byte| *byte == b'\n');
    let header: Header = serde_json::from_slice(lines.next()?).ok()?;
    (header.version == TRANSCRIPT_VERSION).then(|| StoredTranscript {
        entries: lines
            .filter(|line| !line.is_empty())
            .filter_map(|line| serde_json::from_slice(line).ok())
            .collect(),
        older_cursor: header.older_cursor,
    })
}

/// Reads the transcript of `thread_id`. `Ok(None)` means that Qrow has no
/// transcript of the conversation. Run it on a background thread.
pub fn load(directory: &Path, thread_id: &str) -> std::io::Result<Option<StoredTranscript>> {
    let Some(path) = transcript_path(directory, thread_id) else {
        return Ok(None);
    };
    match std::fs::read(path) {
        Ok(bytes) => Ok(decode(&bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

enum Payload {
    Bytes(Vec<u8>),
    Transcript(StoredTranscript),
    Delete,
}

#[derive(Default)]
struct PendingQueue {
    /// Latest pending write/delete per file path so bursts overwrite in place
    /// before the writer wakes instead of stacking unbounded transcript clones.
    ops: std::collections::HashMap<PathBuf, (String, Payload, u64)>,
    order: std::collections::VecDeque<PathBuf>,
    flushes: Vec<(u64, mpsc::Sender<()>)>,
    seq: u64,
    closed: bool,
}

impl PendingQueue {
    fn enqueue_locked(&mut self, thread_id: String, path: PathBuf, payload: Payload) {
        if self.closed {
            return;
        }
        self.seq += 1;
        let next_seq = self.seq;
        let earliest_seq = match self.ops.get(&path) {
            Some((_, _, earlier)) => *earlier,
            None => {
                self.order.push_back(path.clone());
                next_seq
            }
        };
        self.ops.insert(path, (thread_id, payload, earliest_seq));
    }

    fn ready_flushes(&mut self) -> Vec<mpsc::Sender<()>> {
        let mut ready = Vec::new();
        let mut remaining = Vec::new();
        for (target_seq, sender) in std::mem::take(&mut self.flushes) {
            if self.ops.values().all(|(_, _, seq)| *seq > target_seq) {
                ready.push(sender);
            } else {
                remaining.push((target_seq, sender));
            }
        }
        self.flushes = remaining;
        ready
    }
}

type Queue = Arc<(Mutex<PendingQueue>, std::sync::Condvar)>;

/// The conversations whose last save failed.
type Failed = Arc<Mutex<BTreeSet<String>>>;

/// Maximum characters in a single-line transcript search snippet.
const MAX_SNIPPET_CHARS: usize = 72;
/// Maximum leading characters kept before the match so the matched phrase
/// stays visible in narrow (230px) thread list rows before ellipsis truncation.
const MAX_LEADING_CONTEXT_CHARS: usize = 12;

/// Normalizes one lowercased character for case-insensitive search so Greek
/// final sigma (`ς`) and medial sigma (`σ`) fold to the same code point.
#[inline]
fn fold_search_char(ch: char) -> char {
    if ch == 'ς' { 'σ' } else { ch }
}

/// Normalizes text or a search query with the same whitespace collapse and
/// per-character Unicode case fold so queries and transcript text always agree
/// (for example Greek `ΟΣ` / `ος` and multi-space phrases).
pub fn normalize_search_query(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len().min(4096));
    let mut prev_space = true;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                normalized.push(fold_search_char(lc));
            }
            prev_space = false;
        }
    }
    if normalized.ends_with(' ') {
        normalized.pop();
    }
    normalized
}

/// Searches `text` case-insensitively for `needle` (normalized using
/// [`normalize_search_query`]) and returns a compact single-line snippet with
/// the match positioned near the start.
///
/// Uses a cheap single-string pre-check before building any character-offset
/// map, and slices by character offsets so Unicode case-folding that changes
/// string length (for example `İ` or `ß`) never slices mid-character.
pub fn match_snippet(text: &str, needle: &str) -> Option<String> {
    let needle_norm = normalize_search_query(needle);
    if needle_norm.is_empty() || text.trim().is_empty() {
        return None;
    }
    // Cheap pre-check: avoid allocating `collapsed`, `orig_chars`, and
    // `lower_to_orig_char` for the vast majority of non-matching messages.
    let lower_fast = normalize_search_query(text);
    if !lower_fast.contains(&needle_norm) {
        return None;
    }

    // Collapse runs of whitespace into single spaces so snippets are always one line.
    let mut collapsed = String::with_capacity(text.len().min(4096));
    let mut prev_space = true;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    let collapsed = collapsed.trim_end();
    if collapsed.is_empty() {
        return None;
    }
    let mut lower = String::with_capacity(collapsed.len());
    let mut lower_to_orig_char: Vec<usize> = Vec::with_capacity(collapsed.len());
    let orig_chars: Vec<char> = collapsed.chars().collect();
    for (orig_idx, &ch) in orig_chars.iter().enumerate() {
        for lc in ch.to_lowercase() {
            let start = lower.len();
            lower.push(fold_search_char(lc));
            for _ in start..lower.len() {
                lower_to_orig_char.push(orig_idx);
            }
        }
    }
    let match_byte = lower.find(&needle_norm)?;
    let match_end_byte = (match_byte + needle_norm.len()).min(lower.len());
    let start_char = lower_to_orig_char[match_byte];
    let end_char = if match_end_byte > 0 {
        lower_to_orig_char[match_end_byte - 1] + 1
    } else {
        start_char
    };
    let total_chars = orig_chars.len();
    let match_len = end_char.saturating_sub(start_char);
    let leading = MAX_LEADING_CONTEXT_CHARS.min(MAX_SNIPPET_CHARS.saturating_sub(match_len));
    let win_start = start_char.saturating_sub(leading);
    let win_end = (win_start + MAX_SNIPPET_CHARS).min(total_chars);
    if win_start == 0 && win_end == total_chars {
        return Some(collapsed.to_owned());
    }
    let body: String = orig_chars[win_start..win_end].iter().collect();
    let mut snippet = String::new();
    if win_start > 0 {
        snippet.push('…');
    }
    snippet.push_str(body.trim());
    if win_end < total_chars {
        snippet.push('…');
    }
    Some(snippet)
}

/// Slim JSONL projection for full-text search so saved files skip decoding
/// large `detail`, `structured`, and retry fields.
#[derive(Deserialize)]
struct SearchEntry {
    speaker: StoredSpeaker,
    text: String,
}

/// Searches a saved `.jsonl` transcript file for `needle`, inspecting only
/// `User` and `Assistant` message text (skipping tool calls, tool details, and
/// error entries). Streams records line-by-line (skipping malformed or invalid
/// UTF-8 lines) and stops early when `is_cancelled()` becomes true.
pub fn search_transcript_file_cancellable(
    directory: &Path,
    thread_id: &str,
    needle: &str,
    is_cancelled: impl Fn() -> bool,
) -> Option<String> {
    let needle_norm = normalize_search_query(needle);
    if needle_norm.is_empty() || is_cancelled() {
        return None;
    }
    let path = transcript_path(directory, thread_id)?;
    let file = std::fs::File::open(path).ok()?;
    let mut reader = BufReader::new(file.take(MAX_TRANSCRIPT_BYTES as u64));
    let mut line = Vec::new();
    if reader.read_until(b'\n', &mut line).ok()? == 0 {
        return None;
    }
    let header: Header = serde_json::from_slice(&line).ok()?;
    if header.version != TRANSCRIPT_VERSION {
        return None;
    }
    loop {
        if is_cancelled() {
            return None;
        }
        line.clear();
        let read = reader.read_until(b'\n', &mut line).ok()?;
        if read == 0 {
            break;
        }
        if line.iter().all(|byte| byte.is_ascii_whitespace()) {
            continue;
        }
        // Validate UTF-8 across the whole line so search skips the exact same
        // damaged records that `decode` drops (including invalid bytes in
        // ignored fields like `detail`).
        let Ok(line_str) = std::str::from_utf8(&line) else {
            continue;
        };
        let Ok(entry) = serde_json::from_str::<SearchEntry>(line_str) else {
            continue;
        };
        if matches!(
            entry.speaker,
            StoredSpeaker::User | StoredSpeaker::Assistant
        ) && let Some(snippet) = match_snippet(&entry.text, &needle_norm)
        {
            return Some(snippet);
        }
    }
    None
}

/// Searches a saved `.jsonl` transcript file for `needle`, inspecting only
/// `User` and `Assistant` message text (skipping tool calls, tool details, and
/// error entries).
pub fn search_transcript_file(directory: &Path, thread_id: &str, needle: &str) -> Option<String> {
    search_transcript_file_cancellable(directory, thread_id, needle, || false)
}

/// Saves and deletes transcript files on a writer thread, in order. The
/// window thread does not wait for the disk.
pub struct TranscriptStore {
    directory: PathBuf,
    queue: Queue,
    writer: Option<JoinHandle<()>>,
    failed: Failed,
}

impl TranscriptStore {
    pub fn new(directory: PathBuf) -> std::io::Result<Self> {
        let queue = Arc::new((
            Mutex::new(PendingQueue::default()),
            std::sync::Condvar::new(),
        ));
        let writer_queue = Arc::clone(&queue);
        let writer_directory = directory.clone();
        let failed = Failed::default();
        let writer_failed = Arc::clone(&failed);
        let writer = thread::Builder::new()
            .name("qrow-transcripts".into())
            .spawn(move || write_jobs(&writer_directory, &writer_queue, &writer_failed))?;
        Ok(Self {
            directory,
            queue,
            writer: Some(writer),
            failed,
        })
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn save(&self, thread_id: &str, bytes: Vec<u8>) {
        if let Some(path) = transcript_path(&self.directory, thread_id) {
            self.enqueue(thread_id.to_owned(), path, Payload::Bytes(bytes));
        }
    }

    /// Encodes and writes `transcript` on the background writer thread, keeping
    /// JSONL serialization off the UI thread.
    pub fn save_transcript(&self, thread_id: &str, transcript: StoredTranscript) {
        if let Some(path) = transcript_path(&self.directory, thread_id) {
            self.enqueue(thread_id.to_owned(), path, Payload::Transcript(transcript));
        }
    }

    pub fn delete(&self, thread_id: &str) {
        if let Some(path) = transcript_path(&self.directory, thread_id) {
            self.enqueue(thread_id.to_owned(), path, Payload::Delete);
        }
    }

    /// The conversations whose last save failed since the previous call.
    /// Save them again.
    pub fn take_failed(&self) -> Vec<String> {
        std::mem::take(&mut *self.failed.lock_unpoisoned())
            .into_iter()
            .collect()
    }

    /// Waits at most `timeout` until the writer has done the earlier jobs.
    pub fn flush(&self, timeout: Duration) -> bool {
        let (done, wait) = mpsc::channel();
        {
            let mut queue = self.queue.0.lock_unpoisoned();
            if queue.closed {
                return true;
            }
            let target = queue.seq;
            queue.flushes.push((target, done));
        }
        self.queue.1.notify_one();
        wait.recv_timeout(timeout).is_ok()
    }

    fn enqueue(&self, thread_id: String, path: PathBuf, payload: Payload) {
        {
            let mut queue = self.queue.0.lock_unpoisoned();
            queue.enqueue_locked(thread_id, path, payload);
        }
        self.queue.1.notify_one();
    }
}

impl Drop for TranscriptStore {
    fn drop(&mut self) {
        {
            let mut queue = self.queue.0.lock_unpoisoned();
            queue.closed = true;
        }
        self.queue.1.notify_all();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn write_jobs(directory: &Path, queue: &Queue, failed: &Failed) {
    loop {
        let next = {
            let mut state = queue.0.lock_unpoisoned();
            loop {
                let ready = state.ready_flushes();
                if !ready.is_empty() {
                    drop(state);
                    for done in ready {
                        let _ = done.send(());
                    }
                    state = queue.0.lock_unpoisoned();
                    continue;
                }
                if let Some(path) = state.order.pop_front() {
                    break state
                        .ops
                        .remove(&path)
                        .map(|(thread, payload, _)| (thread, path, payload));
                }
                if state.closed {
                    return;
                }
                state = queue
                    .1
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        let Some((thread, path, payload)) = next else {
            continue;
        };
        let result = match payload {
            Payload::Bytes(bytes) => std::fs::create_dir_all(directory)
                .map_err(anyhow::Error::from)
                .and_then(|()| crate::storage::write_atomically(&path, &bytes)),
            Payload::Transcript(transcript) => {
                let bytes = encode(&transcript);
                std::fs::create_dir_all(directory)
                    .map_err(anyhow::Error::from)
                    .and_then(|()| crate::storage::write_atomically(&path, &bytes))
            }
            Payload::Delete => match std::fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
                _ => Ok(()),
            },
        };
        let mut failed = failed.lock_unpoisoned();
        match result {
            Ok(()) => {
                failed.remove(&thread);
            }
            Err(error) => {
                eprintln!("Could not save an assistant transcript: {error:#}");
                failed.insert(thread);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(speaker: StoredSpeaker, text: &str) -> StoredEntry {
        StoredEntry {
            id: Uuid::new_v4(),
            speaker,
            text: text.into(),
            turn_id: Some("turn-1".into()),
            tool: None,
            detail: None,
            structured: None,
            retry_prompt: None,
            retry_mentions: Vec::new(),
        }
    }

    fn every_kind() -> Vec<StoredEntry> {
        let tool = |name: &str, state| StoredEntry {
            tool: Some(StoredTool {
                name: name.into(),
                subject: Some("core.orders".into()),
                target: Some("Query 1".into()),
                state,
            }),
            detail: Some(format!(
                "Query tab: Query 1\nArguments:\n{{}}\nResult:\n{name}"
            )),
            ..entry(StoredSpeaker::Activity, name)
        };
        let mut edit_tool = tool(
            "tab-append-sql",
            StoredToolState::Done {
                outcome: Some("Appended".into()),
            },
        );
        edit_tool.structured = Some(StoredToolDetail::SqlEdit {
            tab_id: Some(Uuid::new_v4()),
            before_sql: "SELECT 1".into(),
            after_sql: "SELECT 1;\nSELECT 2".into(),
            statement_start: Some(10),
            statement_end: Some(18),
            reverted: false,
        });
        let mut run_tool = tool(
            "query-run",
            StoredToolState::QueryResult {
                rows: 500,
                more: true,
                elapsed_ms: Some(1250),
            },
        );
        run_tool.structured = Some(StoredToolDetail::SqlRun {
            tab_id: Some(Uuid::new_v4()),
            sql: "SELECT 2".into(),
            statement_start: Some(10),
            statement_end: Some(18),
        });
        let mut web_tool = tool(
            "web-search",
            StoredToolState::Done {
                outcome: Some("1 link".into()),
            },
        );
        web_tool.structured = Some(StoredToolDetail::WebSearch {
            query: "trino approx_percentile".into(),
            links: vec![StoredWebLink {
                title: "Trino docs".into(),
                url: "https://trino.io/docs/current/functions/aggregate.html".into(),
            }],
            error: None,
        });
        vec![
            entry(StoredSpeaker::User, "Count paid bookings"),
            edit_tool,
            run_tool,
            web_tool,
            tool("query-read-logs", StoredToolState::Failed),
            tool("query-run", StoredToolState::Cancelled),
            tool(
                "query-run",
                StoredToolState::Running {
                    step: "Executing".into(),
                },
            ),
            entry(
                StoredSpeaker::Assistant,
                "There are **42** bookings.\n\n| a |\n|---|",
            ),
            entry(StoredSpeaker::Error, "The turn failed."),
        ]
    }

    fn transcript(entries: &[StoredEntry]) -> StoredTranscript {
        StoredTranscript {
            entries: entries.to_vec(),
            older_cursor: None,
        }
    }

    #[test]
    fn every_entry_kind_round_trips() {
        let saved = StoredTranscript {
            entries: every_kind(),
            older_cursor: Some("cursor-1".into()),
        };
        assert_eq!(decode(&encode(&saved)), Some(saved));
    }

    #[test]
    fn old_transcript_without_subject_or_structured_loads_cleanly() {
        let id = Uuid::new_v4();
        let line = serde_json::json!({
            "id": id,
            "speaker": "activity",
            "text": "Run query: 1 row",
            "turn_id": "turn-1",
            "tool": {
                "name": "query-run",
                "target": "Query 1",
                "state": { "kind": "query_result", "rows": 1, "more": false }
            },
            "detail": "Query:\nSELECT 1"
        });
        let raw = format!("{{\"version\":1}}\n{line}\n");
        let loaded = decode(raw.as_bytes()).expect("old format should decode");
        assert_eq!(loaded.entries.len(), 1);
        assert_eq!(loaded.entries[0].id, id);
        assert!(loaded.entries[0].structured.is_none());
        assert!(loaded.entries[0].tool.as_ref().unwrap().subject.is_none());
    }

    #[test]
    fn damaged_lines_skip_and_other_versions_do_not_load() {
        let entries = every_kind();
        let mut bytes = encode(&transcript(&entries));
        bytes.extend_from_slice(b"{\"id\":\n");
        bytes.extend_from_slice(b"not json\n");
        assert_eq!(decode(&bytes), Some(transcript(&entries)));
        assert_eq!(decode(b"{\"version\":99}\n"), None);
        assert_eq!(decode(b""), None);
    }

    #[test]
    fn a_large_transcript_keeps_its_newest_entries_without_a_cursor() {
        let entries: Vec<_> = (0..10)
            .map(|index| entry(StoredSpeaker::User, &format!("{index:0>100}")))
            .collect();
        let line = serde_json::to_vec(&entries[0]).unwrap().len() + 1;
        let saved = StoredTranscript {
            entries: entries.clone(),
            older_cursor: Some("cursor-1".into()),
        };
        let bytes = encode_with_limit(&saved, 40 + 3 * line);
        // The cursor does not follow the oldest saved entry any more.
        assert_eq!(decode(&bytes), Some(transcript(&entries[7..])));
    }

    #[test]
    fn a_huge_entry_keeps_its_start_and_the_other_entries() {
        let mut entries = every_kind();
        let huge = "é".repeat(MAX_TRANSCRIPT_BYTES);
        entries.push(StoredEntry {
            detail: Some(huge.clone()),
            ..entry(StoredSpeaker::Assistant, &huge)
        });
        let loaded = decode(&encode(&transcript(&entries))).unwrap().entries;
        assert_eq!(loaded.len(), entries.len());
        assert_eq!(loaded[..entries.len() - 1], entries[..entries.len() - 1]);
        let last = loaded.last().unwrap();
        assert!(last.text.starts_with("éé") && last.text.ends_with(TRUNCATION_NOTE));
        assert!(last.text.len() + last.detail.as_ref().unwrap().len() <= MAX_ENTRY_BYTES + 200);
    }

    #[test]
    fn only_safe_identifiers_have_files() {
        let directory = Path::new("/transcripts");
        assert_eq!(
            transcript_path(directory, "019a2b3c-thread_1.x"),
            Some(directory.join("019a2b3c-thread_1.x.jsonl"))
        );
        for unsafe_id in ["", "../x", "a/b", ".hidden", "a b", &"x".repeat(129)] {
            assert_eq!(transcript_path(directory, unsafe_id), None, "{unsafe_id}");
        }
    }

    #[test]
    fn the_store_saves_the_last_version_and_deletes() {
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("transcripts");
        let store = TranscriptStore::new(folder.clone()).unwrap();
        let entries = every_kind();
        store.save("thread-1", encode(&transcript(&entries[..1])));
        store.save("thread-1", encode(&transcript(&entries)));
        store.save("thread-2", encode(&transcript(&entries[..2])));
        assert!(store.flush(Duration::from_secs(5)));
        assert_eq!(
            load(&folder, "thread-1").unwrap(),
            Some(transcript(&entries))
        );
        assert_eq!(load(&folder, "thread-2").unwrap().unwrap().entries.len(), 2);
        assert!(store.take_failed().is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(folder.join("thread-1.jsonl"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        store.delete("thread-1");
        store.delete("missing");
        drop(store);
        assert_eq!(load(&folder, "thread-1").unwrap(), None);
        assert!(load(&folder, "thread-2").unwrap().is_some());
    }

    #[test]
    fn a_failed_save_is_reported_until_a_save_succeeds() {
        let directory = tempfile::tempdir().unwrap();
        // A file in place of the folder makes each save fail.
        let folder = directory.path().join("transcripts");
        std::fs::write(&folder, "").unwrap();
        let store = TranscriptStore::new(folder.clone()).unwrap();
        store.save("thread-1", encode(&transcript(&every_kind())));
        assert!(store.flush(Duration::from_secs(5)));
        assert_eq!(store.take_failed(), ["thread-1"]);
        assert!(store.take_failed().is_empty());

        std::fs::remove_file(&folder).unwrap();
        store.save("thread-1", encode(&transcript(&every_kind())));
        assert!(store.flush(Duration::from_secs(5)));
        assert!(store.take_failed().is_empty());
        assert!(load(&folder, "thread-1").unwrap().is_some());
    }

    #[test]
    fn save_transcript_coalesces_bursts_and_preserves_flush_ordering() {
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("transcripts");
        let store = TranscriptStore::new(folder.clone()).unwrap();
        let entries = every_kind();
        let (flush_tx, flush_rx) = mpsc::channel();
        // Hold the queue lock while driving production enqueue_locked so we can
        // verify in-place coalescing and flush ordering on same-path overwrites.
        {
            let mut queue = store.queue.0.lock_unpoisoned();
            let path = transcript_path(&folder, "thread-burst").unwrap();
            queue.enqueue_locked(
                "thread-burst".to_owned(),
                path.clone(),
                Payload::Transcript(transcript(&entries[..1])),
            );
            let flush_target = queue.seq;
            queue.flushes.push((flush_target, flush_tx));
            for n in 2..=entries.len() {
                queue.enqueue_locked(
                    "thread-burst".to_owned(),
                    path.clone(),
                    Payload::Transcript(transcript(&entries[..n])),
                );
            }
            assert_eq!(queue.ops.len(), 1);
            assert_eq!(queue.order.len(), 1);
            assert_eq!(queue.ops[&path].2, flush_target);
            // A same-path overwrite after flush registration must NOT let the flush
            // complete before the path has actually been written.
            assert!(queue.ready_flushes().is_empty());
        }
        store.queue.1.notify_one();
        assert!(flush_rx.recv_timeout(Duration::from_secs(5)).is_ok());
        assert_eq!(
            load(&folder, "thread-burst").unwrap(),
            Some(transcript(&entries))
        );
        assert!(store.take_failed().is_empty());
    }

    #[test]
    fn match_snippet_handles_unicode_and_long_text() {
        assert_eq!(match_snippet("Hello world", ""), None);
        assert_eq!(
            match_snippet("Count   monthly\nbookings by gate", "monthly bookings"),
            Some("Count monthly bookings by gate".into())
        );
        // Non-ASCII and case-folding length shifts (`İ` -> `i\u{307}`) never panic.
        let unicode = "İstanbul Заказы по датам и статусам";
        assert!(match_snippet(unicode, "заказы").is_some());
        assert!(match_snippet(unicode, "i\u{307}stanbul").is_some());
        // Greek final sigma and multi-space queries normalize identically to text.
        assert!(match_snippet("Check ΟΣ revenue", "ΟΣ").is_some());
        assert!(match_snippet("Check ος revenue", "ΟΣ").is_some());
        assert!(match_snippet("Check ΟΣ revenue", "ος").is_some());
        assert!(match_snippet("Count monthly bookings", "monthly   bookings").is_some());
        // A match as long as MAX_SNIPPET_CHARS keeps the full match without leading context cutting it off.
        let full_match = "a".repeat(MAX_SNIPPET_CHARS);
        let text_with_full_match = format!("prefix text {full_match} trailing text");
        let full_snippet = match_snippet(&text_with_full_match, &full_match).unwrap();
        assert!(full_snippet.contains(&full_match));
        // Long text trims around the match with capped leading context so the
        // matched phrase stays visible in narrow rows.
        let long = format!(
            "{} blue-terminal-917 {}",
            "prefix ".repeat(30),
            "suffix ".repeat(30)
        );
        let snippet = match_snippet(&long, "blue-terminal-917").unwrap();
        assert!(snippet.contains("blue-terminal-917"));
        assert!(snippet.starts_with('…') && snippet.ends_with('…'));
        assert!(snippet.chars().count() <= MAX_SNIPPET_CHARS + 2);
        let prefix_chars = snippet
            .split("blue-terminal-917")
            .next()
            .unwrap()
            .chars()
            .count();
        assert!(
            prefix_chars <= MAX_LEADING_CONTEXT_CHARS + 1,
            "Match should appear near start of snippet, got {prefix_chars} leading chars in {snippet:?}"
        );
    }

    #[test]
    fn search_transcript_file_matches_user_and_assistant_only() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("transcripts");
        let store = TranscriptStore::new(folder.clone()).unwrap();
        let mut entries = vec![
            entry(StoredSpeaker::User, "Compare quarterly revenue by region"),
            entry(StoredSpeaker::Assistant, "North America grew 18 percent."),
            entry(StoredSpeaker::Error, "secret_error_token_xyz"),
        ];
        let mut tool_entry = entry(StoredSpeaker::Activity, "Run query: secret_tool_token_xyz");
        tool_entry.detail = Some("secret_detail_token_xyz".into());
        entries.push(tool_entry);
        store.save_transcript("thread-search", transcript(&entries));
        assert!(store.flush(Duration::from_secs(5)));

        assert!(
            search_transcript_file(&folder, "thread-search", "quarterly revenue")
                .is_some_and(|s| s.contains("quarterly revenue"))
        );
        assert!(
            search_transcript_file(&folder, "thread-search", "north america")
                .is_some_and(|s| s.contains("North America"))
        );
        assert_eq!(
            search_transcript_file_cancellable(
                &folder,
                "thread-search",
                "quarterly revenue",
                || { true }
            ),
            None
        );
        assert_eq!(
            search_transcript_file(&folder, "thread-search", "secret_error_token_xyz"),
            None
        );
        assert_eq!(
            search_transcript_file(&folder, "thread-search", "secret_tool_token_xyz"),
            None
        );
        assert_eq!(
            search_transcript_file(&folder, "thread-search", "secret_detail_token_xyz"),
            None
        );

        // An invalid UTF-8 line (or invalid UTF-8 inside an ignored field like
        // `detail`) is skipped without hiding later valid messages.
        let corrupt_path = transcript_path(&folder, "thread-corrupt").unwrap();
        let mut raw = Vec::new();
        raw.extend_from_slice(br#"{"version":1,"older_cursor":null}"#);
        raw.push(b'\n');
        raw.extend_from_slice(&[0xff, 0xfe, b'\n']);
        raw.extend_from_slice(br#"{"speaker":"assistant","text":"damaged_detail_hit","detail":""#);
        raw.push(0xff);
        raw.extend_from_slice(br#""}"#);
        raw.push(b'\n');
        raw.extend_from_slice(
            serde_json::to_string(&entry(StoredSpeaker::Assistant, "Survived bad UTF-8 line"))
                .unwrap()
                .as_bytes(),
        );
        raw.push(b'\n');
        std::fs::write(&corrupt_path, raw).unwrap();
        assert_eq!(
            search_transcript_file(&folder, "thread-corrupt", "damaged_detail_hit"),
            None
        );
        assert!(
            search_transcript_file(&folder, "thread-corrupt", "survived bad utf-8")
                .is_some_and(|s| s.contains("Survived bad UTF-8 line"))
        );
    }
}
