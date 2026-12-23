//! The audit log: what MCP clients asked of each connection, in a file that
//! survives restarts. Each line is one [`Record`]. The log is for the user of
//! this computer. It is not proof: a program of the same user can change it.
use super::clients::ClientInfo;
use crate::{activity::ActivityEntry, logs::Severity, storage};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};
use uuid::Uuid;

/// The file in the local directory of the workspace.
pub(super) const FILE: &str = "mcp-audit.jsonl";
/// Forget a record after this time.
const EXPIRY: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How often to remove expired records while the app stays open.
const TIDY_MILLIS: u64 = 24 * 60 * 60 * 1000;
/// The largest file. A larger one drops its oldest records.
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// Drop records in large steps, so that rewrites of the file are rare.
const TRIM_TO: usize = MAX_BYTES / 4 * 3;

fn is_false(value: &bool) -> bool {
    !value
}

/// One event of an MCP client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Record {
    /// Milliseconds since the Unix epoch.
    pub time: u64,
    pub connection: Uuid,
    /// The client connection. It tells apart clients with the same name.
    pub session: Uuid,
    /// The name that the client reported. Nothing proves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// The query, to match its submission with its outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<Uuid>,
    pub message: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sql: Option<String>,
    /// Whether the read-only rule rejected the SQL, so it never ran.
    #[serde(default, skip_serializing_if = "is_false")]
    pub blocked: bool,
}

impl Record {
    pub fn new(connection: Uuid, client: &super::Client, severity: Severity, text: &str) -> Self {
        Self {
            time: millis(SystemTime::now()),
            connection,
            session: client.id,
            client: client.info().map(|info| ClientInfo::label(info).to_owned()),
            query: None,
            message: text.to_owned(),
            error: severity == Severity::Error,
            sql: None,
            blocked: false,
        }
    }

    /// The entry of the record in Activity. Its source names the client.
    pub fn entry(&self) -> ActivityEntry {
        let source = match &self.client {
            Some(client) => format!("MCP ({client})"),
            None => "MCP".to_owned(),
        };
        let severity = if self.error {
            Severity::Error
        } else {
            Severity::Info
        };
        let entry =
            ActivityEntry::new(severity, format!("{source}: {}", self.message)).with_source(source);
        match &self.sql {
            Some(sql) if self.blocked => entry.with_blocked_sql(sql),
            Some(sql) => entry.with_sql(sql),
            None => entry,
        }
    }

    pub fn timestamp(&self) -> SystemTime {
        SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_millis(self.time))
            .unwrap_or(SystemTime::UNIX_EPOCH)
    }

    fn line(&self) -> Option<Vec<u8>> {
        let mut line = serde_json::to_vec(self).ok()?;
        line.push(b'\n');
        Some(line)
    }
}

fn millis(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// The file of one workspace. The default log keeps nothing.
#[derive(Default)]
pub(super) struct Log {
    path: Option<PathBuf>,
    bytes: usize,
    /// When the log last looked for expired records, like [`Record::time`].
    tidied: u64,
    /// Whether the last write failed. It can leave a part of a line.
    failed: bool,
}

impl Log {
    /// Opens the log in the directory `local` and returns its records, oldest
    /// first. It skips lines that it cannot read, for example the last line
    /// after a crash. The result tells whether it could read the file and
    /// remove such lines and the expired records from it.
    pub fn open(local: &Path, now: SystemTime) -> (Self, Vec<Record>, anyhow::Result<()>) {
        let mut log = Self {
            path: Some(local.join(FILE)),
            ..Self::default()
        };
        let (records, result) = match log.read(now) {
            Ok((records, false)) => (records, Ok(())),
            Ok((records, true)) => {
                let result = log.write(&records);
                (records, result)
            }
            Err(error) => (Vec::new(), Err(error.into())),
        };
        log.failed = result.is_err();
        (log, records, result)
    }

    /// The records to keep, and whether the file has others or a cut line.
    fn read(&mut self, now: SystemTime) -> io::Result<(Vec<Record>, bool)> {
        let bytes = match self.path.as_ref().map(fs::read) {
            Some(Ok(bytes)) => bytes,
            // An unreadable file is not empty: a rewrite would delete it.
            Some(Err(error)) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => Vec::new(),
        };
        self.bytes = bytes.len();
        self.tidied = millis(now);
        let oldest = millis(now).saturating_sub(EXPIRY.as_millis() as u64);
        let mut stale = !bytes.is_empty() && !bytes.ends_with(b"\n");
        let mut records = Vec::new();
        let mut sizes = Vec::new();
        for line in bytes.split(|byte| *byte == b'\n').filter(|l| !l.is_empty()) {
            match serde_json::from_slice::<Record>(line) {
                Ok(record) if record.time >= oldest => {
                    records.push(record);
                    sizes.push(line.len() + 1);
                }
                _ => stale = true,
            }
        }
        let mut total: usize = sizes.iter().sum();
        if total > MAX_BYTES {
            let mut dropped = 0;
            while total > TRIM_TO {
                total -= sizes[dropped];
                dropped += 1;
            }
            records.drain(..dropped);
            stale = true;
        }
        Ok((records, stale))
    }

    fn write(&mut self, records: &[Record]) -> anyhow::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let bytes: Vec<u8> = records.iter().filter_map(Record::line).flatten().collect();
        storage::write_atomically(path, &bytes)?;
        self.bytes = bytes.len();
        Ok(())
    }

    /// Adds `record`. Returns an error only for the first of several failed
    /// writes, so that the caller reports a full disk one time.
    pub fn append(&mut self, record: &Record) -> anyhow::Result<()> {
        let result = self.try_append(record);
        let reported = std::mem::replace(&mut self.failed, result.is_err());
        if reported { Ok(()) } else { result }
    }

    fn try_append(&mut self, record: &Record) -> anyhow::Result<()> {
        let (Some(path), Some(mut line)) = (&self.path, record.line()) else {
            return Ok(());
        };
        if self.failed {
            // Do not join the record to a part of an earlier line.
            line.insert(0, b'\n');
        }
        open_private(path)?.write_all(&line)?;
        self.bytes += line.len();
        if self.bytes > MAX_BYTES || record.time >= self.tidied + TIDY_MILLIS {
            let (records, stale) = self.read(record.timestamp())?;
            if stale {
                self.write(&records)?;
            }
        }
        Ok(())
    }

    /// Deletes the records of `connection`, and the expired ones.
    pub fn forget(&mut self, connection: Uuid) -> anyhow::Result<()> {
        let (mut records, stale) = self.read(SystemTime::now())?;
        let count = records.len();
        records.retain(|record| record.connection != connection);
        if records.len() == count && !stale {
            return Ok(());
        }
        self.write(&records)?;
        self.failed = false;
        Ok(())
    }
}

/// Opens the file to append. SQL can have private values, so only the owner
/// can read a new file.
fn open_private(path: &Path) -> io::Result<fs::File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut options = fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(connection: Uuid, message: &str, time: SystemTime) -> Record {
        Record {
            time: millis(time),
            connection,
            session: Uuid::from_u128(7),
            client: Some("Agent".into()),
            query: None,
            message: message.into(),
            error: false,
            sql: None,
            blocked: false,
        }
    }

    fn messages(records: &[Record]) -> Vec<&str> {
        records.iter().map(|r| r.message.as_str()).collect()
    }

    #[test]
    fn keeps_recent_records_and_recovers_from_a_cut_line() {
        let dir = tempfile::tempdir().unwrap();
        let (id, now) = (Uuid::from_u128(1), SystemTime::now());
        let (mut log, records, _) = Log::open(dir.path(), now);
        assert!(records.is_empty());
        assert!(!dir.path().join(FILE).exists());
        log.append(&record(id, "old", now - EXPIRY - Duration::from_secs(1)))
            .unwrap();
        log.append(&record(id, "kept", now)).unwrap();
        let path = dir.path().join(FILE);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // A crash cut the last line.
        open_private(&path)
            .unwrap()
            .write_all(b"{\"time\":1")
            .unwrap();

        let (mut log, records, _) = Log::open(dir.path(), now);
        assert_eq!(messages(&records), ["kept"]);
        log.append(&record(id, "next", now)).unwrap();
        let (mut log, records, result) = Log::open(dir.path(), now);
        result.unwrap();
        assert_eq!(messages(&records), ["kept", "next"]);
        // An app that stays open also removes expired records.
        log.append(&record(id, "later", now + EXPIRY + Duration::from_secs(1)))
            .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("later") && !text.contains("kept"));
    }

    #[test]
    fn a_full_log_drops_its_oldest_records() {
        let dir = tempfile::tempdir().unwrap();
        let (id, now) = (Uuid::from_u128(1), SystemTime::now());
        let (mut log, ..) = Log::open(dir.path(), now);
        let mut large = record(id, "", now);
        large.sql = Some("x".repeat(64 * 1024));
        let count = MAX_BYTES / (64 * 1024) + 1;
        for index in 0..count {
            large.message = index.to_string();
            log.append(&large).unwrap();
        }
        let size = fs::metadata(dir.path().join(FILE)).unwrap().len() as usize;
        assert!(size <= MAX_BYTES, "{size}");
        assert_eq!(size, log.bytes);
        let (_, records, result) = Log::open(dir.path(), now);
        result.unwrap();
        assert!(records.len() < count);
        assert_eq!(records.last().unwrap().message, (count - 1).to_string());
    }

    #[test]
    fn forgets_only_one_connection() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second, now) = (Uuid::from_u128(1), Uuid::from_u128(2), SystemTime::now());
        let (mut log, ..) = Log::open(dir.path(), now);
        log.append(&record(first, "first", now)).unwrap();
        log.append(&record(second, "second", now)).unwrap();
        log.forget(first).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(!text.contains("first") && text.contains("second"));
        assert!(Log::default().forget(first).is_ok());
        // Expired records of the connection go too.
        log.append(&record(first, "private", now - 2 * EXPIRY))
            .unwrap();
        log.forget(first).unwrap();
        let text = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(!text.contains("private") && text.contains("second"));
    }

    #[test]
    fn reports_a_problem_one_time_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let (id, now) = (Uuid::from_u128(1), SystemTime::now());
        let (mut log, _, result) = Log::open(dir.path(), now);
        result.unwrap();
        // A folder in the place of the file makes each read and write fail.
        fs::create_dir(dir.path().join(FILE)).unwrap();
        assert!(log.append(&record(id, "a", now)).is_err());
        assert!(log.append(&record(id, "b", now)).is_ok());
        assert!(log.forget(id).is_err());
        // The start reports the problem, so the next record does not.
        let (mut log, records, result) = Log::open(dir.path(), now);
        assert!(records.is_empty() && result.is_err());
        assert!(log.append(&record(id, "c", now)).is_ok());
        fs::remove_dir(dir.path().join(FILE)).unwrap();
        log.append(&record(id, "d", now)).unwrap();
        let (_, records, result) = Log::open(dir.path(), now);
        result.unwrap();
        assert_eq!(messages(&records), ["d"]);
    }
}
