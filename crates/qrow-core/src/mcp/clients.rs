//! The names that MCP clients report, and the clients that connected recently.
//! Clients choose their names, so the names only inform the user.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// The file in the local data directory with the clients that connected.
pub(super) const FILE: &str = "mcp-clients.json";
/// Forget a client that has not connected for this long.
const EXPIRY: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// The most clients that the file keeps. The oldest go first.
const MAX_KNOWN: usize = 32;
/// The most characters of a reported name, title, or version.
const MAX_CHARS: usize = 64;

/// What a client reported about itself in `initialize`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ClientInfo {
    /// The identifier that the client reports. Rows are keyed by it.
    pub name: String,
    pub title: Option<String>,
    pub version: Option<String>,
}

impl ClientInfo {
    /// The client information from `initialize` parameters, if it has a name.
    pub fn from_params(params: &Value) -> Option<Self> {
        let info = &params["clientInfo"];
        Some(Self {
            name: clean(&info["name"])?,
            title: clean(&info["title"]),
            version: clean(&info["version"]),
        })
    }

    /// The name to show: the title, else the identifier.
    pub fn label(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.name)
    }
}

/// Text without control characters, trimmed and shortened, if any remains.
fn clean(value: &Value) -> Option<String> {
    let text: String = value
        .as_str()?
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let text: String = text.trim().chars().take(MAX_CHARS).collect();
    let text = text.trim_end();
    (!text.is_empty()).then(|| text.to_owned())
}

/// A client that connected, as the file keeps it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Known {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Seconds since the Unix epoch of the last connection or disconnection.
    pub last_connected: u64,
}

impl Known {
    pub fn label(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    clients: Vec<Known>,
}

/// The clients that connected in the last 30 days, newest first.
#[derive(Default)]
pub(super) struct KnownClients {
    path: Option<PathBuf>,
    pub list: Vec<Known>,
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl KnownClients {
    /// Reads the file in `local`. A missing or unreadable file is empty.
    pub fn load(local: Option<&Path>, now: SystemTime) -> Self {
        let path = local.map(|dir| dir.join(FILE));
        let list = path
            .as_ref()
            .and_then(|path| fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice::<File>(&bytes).ok())
            .map(|file| file.clients)
            .unwrap_or_default();
        let mut known = Self { path, list };
        known.tidy(now);
        known
    }

    /// Records that the client `info` connected or disconnected at `now`.
    pub fn record(&mut self, info: &ClientInfo, now: SystemTime) {
        self.list.retain(|known| known.name != info.name);
        self.list.push(Known {
            name: info.name.clone(),
            title: info.title.clone(),
            version: info.version.clone(),
            last_connected: seconds(now),
        });
        self.tidy(now);
        self.save();
    }

    fn tidy(&mut self, now: SystemTime) {
        let oldest = seconds(now).saturating_sub(EXPIRY.as_secs());
        self.list.retain(|known| known.last_connected >= oldest);
        self.list
            .sort_by_key(|known| std::cmp::Reverse(known.last_connected));
        let mut seen = std::collections::HashSet::new();
        self.list.retain(|known| seen.insert(known.name.clone()));
        self.list.truncate(MAX_KNOWN);
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let file = File {
            clients: self.list.clone(),
        };
        if let Ok(bytes) = serde_json::to_vec_pretty(&file) {
            let _ = crate::storage::write_atomically(path, &bytes);
        }
    }
}

/// When a client last connected, for example "Today" or "3 days ago".
pub(super) fn last_connected(known: &Known, now: SystemTime) -> String {
    let days = seconds(now).saturating_sub(known.last_connected) / (24 * 60 * 60);
    match days {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        days => format!("{days} days ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    fn info(name: &str) -> ClientInfo {
        ClientInfo {
            name: name.into(),
            title: None,
            version: None,
        }
    }

    #[test]
    fn reads_and_cleans_the_reported_client() {
        let info = ClientInfo::from_params(&json!({"clientInfo":{
            "name":" claude-code\u{7}\n","title":"Claude Code","version":"2.1.4"
        }}))
        .unwrap();
        assert_eq!(info.name, "claude-code");
        assert_eq!(info.label(), "Claude Code");
        assert_eq!(info.version.as_deref(), Some("2.1.4"));
        let long =
            ClientInfo::from_params(&json!({"clientInfo":{"name":"é".repeat(100),"title":"  "}}))
                .unwrap();
        assert_eq!(long.name.chars().count(), MAX_CHARS);
        assert_eq!(long.title, None);
        assert_eq!(long.label(), long.name);
        assert_eq!(ClientInfo::from_params(&json!({})), None);
        assert_eq!(
            ClientInfo::from_params(&json!({"clientInfo":{"name":"\u{0}"}})),
            None
        );
    }

    #[test]
    fn keeps_recent_clients_newest_first_and_saves_them() {
        let dir = tempfile::tempdir().unwrap();
        let start = SystemTime::UNIX_EPOCH + 1000 * DAY;
        let mut known = KnownClients::load(Some(dir.path()), start);
        assert!(known.list.is_empty());
        known.record(&info("codex"), start);
        known.record(&info("cursor"), start + DAY);
        known.record(&info("codex"), start + 2 * DAY);
        let names = |k: &KnownClients| k.list.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&known), ["codex", "cursor"]);
        let reloaded = KnownClients::load(Some(dir.path()), start + 2 * DAY);
        assert_eq!(names(&reloaded), ["codex", "cursor"]);
        // Cursor last connected 31 days before this load.
        let later = KnownClients::load(Some(dir.path()), start + 32 * DAY);
        assert_eq!(names(&later), ["codex"]);
        assert_eq!(
            last_connected(&later.list[0], start + 32 * DAY),
            "30 days ago"
        );
        assert_eq!(last_connected(&later.list[0], start + 2 * DAY), "Today");
        assert_eq!(last_connected(&later.list[0], start + 3 * DAY), "Yesterday");
    }

    #[test]
    fn caps_the_list_and_ignores_a_damaged_file() {
        let dir = tempfile::tempdir().unwrap();
        let now = SystemTime::UNIX_EPOCH + 1000 * DAY;
        let mut known = KnownClients::load(Some(dir.path()), now);
        for n in 0..40 {
            known.record(&info(&format!("client-{n}")), now + Duration::from_secs(n));
        }
        assert_eq!(known.list.len(), MAX_KNOWN);
        assert_eq!(known.list[0].name, "client-39");
        fs::write(dir.path().join(FILE), b"{not json").unwrap();
        assert!(KnownClients::load(Some(dir.path()), now).list.is_empty());
        let mut unsaved = KnownClients::load(None, now);
        unsaved.record(&info("codex"), now);
        assert_eq!(unsaved.list.len(), 1);
    }
}
