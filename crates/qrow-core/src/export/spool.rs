//! Anonymous result storage with independent readers and committed records.
use super::{
    Context, DiskWriter, Rows,
    budget::{self, Allocation, Allowance},
    check_cancelled, disk,
    value::{self, Kind},
};
use crate::model::{Column, Row};
use crate::sync::LockExt as _;
use serde::Serialize;
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    sync::{Arc, Condvar, Mutex, atomic::AtomicBool},
    time::Duration,
};

#[cfg(unix)]
use std::os::unix::fs::FileExt;

#[cfg(windows)]
trait PositionedFile {
    fn read_exact_at(&self, bytes: &mut [u8], offset: u64) -> io::Result<()>;
    #[cfg(test)]
    fn write_all_at(&self, bytes: &[u8], offset: u64) -> io::Result<()>;
}

#[cfg(windows)]
impl PositionedFile for File {
    fn read_exact_at(&self, mut bytes: &mut [u8], mut offset: u64) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !bytes.is_empty() {
            match self.seek_read(bytes, offset) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(count) => {
                    offset += count as u64;
                    bytes = &mut bytes[count..];
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
    #[cfg(test)]
    fn write_all_at(&self, mut bytes: &[u8], mut offset: u64) -> io::Result<()> {
        use std::os::windows::fs::FileExt;
        while !bytes.is_empty() {
            match self.seek_write(bytes, offset) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => {
                    offset += count as u64;
                    bytes = &bytes[count..];
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

const MAGIC: &[u8; 8] = b"QROWSP\0\x01";
const MAX_COLUMNS: usize = 4096;
const MAX_BATCH_ROWS: usize = 1000;
/// A batch is written when its encoded rows reach this size, so wide rows do not hold large buffers.
const TARGET_BATCH_BYTES: usize = 256 * 1024;
pub(crate) const PRODUCER_MEMORY: usize = 128 * budget::MIB;
const READER_MEMORY: usize = 160 * budget::MIB;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Downloading,
    Complete { rows: u64 },
    Failed(String),
    Cancelled,
}

struct Commit {
    offset: u64,
    rows: u64,
    status: Status,
}

#[derive(Serialize)]
struct Header<'a> {
    columns: &'a [Column],
    kinds: Vec<Kind>,
    context: &'a Context,
}

pub struct Spool {
    file: File,
    columns: Vec<Column>,
    kinds: Vec<Kind>,
    context: Context,
    first_record: u64,
    commit: Mutex<Commit>,
    changed: Condvar,
    _metadata: Allocation,
    budget: Arc<budget::Budget>,
}

/// Only the cursor owner receives the producer. It cannot be cloned.
pub struct Producer {
    spool: Arc<Spool>,
    out: BufWriter<DiskWriter<File>>,
    rows: u64,
    memory: Arc<Allowance>,
    _buffer: Allocation,
}

pub struct Reader {
    spool: Arc<Spool>,
    offset: u64,
    rows: u64,
    ended: bool,
    memory: Arc<Allowance>,
}

/// Rows keep their accounting guard until the consumer releases the batch.
pub struct Batch {
    rows: Rows,
}

impl Batch {
    pub fn rows(&self) -> &Rows {
        &self.rows
    }
}

impl Spool {
    pub fn new(columns: &[Column], context: &Context) -> io::Result<(Arc<Self>, Producer)> {
        Self::new_prepared(columns, context, budget::GLOBAL.allowance(PRODUCER_MEMORY)?)
    }

    pub(crate) fn new_prepared(
        columns: &[Column],
        context: &Context,
        memory: Arc<Allowance>,
    ) -> io::Result<(Arc<Self>, Producer)> {
        Self::new_with_memory(columns, context, budget::GLOBAL.clone(), memory)
    }

    #[cfg(test)]
    fn new_in(
        columns: &[Column],
        context: &Context,
        budget: Arc<budget::Budget>,
    ) -> io::Result<(Arc<Self>, Producer)> {
        let memory = budget.allowance(PRODUCER_MEMORY)?;
        Self::new_with_memory(columns, context, budget, memory)
    }

    fn new_with_memory(
        columns: &[Column],
        context: &Context,
        budget: Arc<budget::Budget>,
        memory: Arc<Allowance>,
    ) -> io::Result<(Arc<Self>, Producer)> {
        if columns.is_empty() || columns.len() > MAX_COLUMNS {
            return Err(invalid("Invalid spool column count."));
        }
        let metadata_bytes = columns
            .len()
            .checked_mul(std::mem::size_of::<Column>() + std::mem::size_of::<Kind>())
            .and_then(|bytes| {
                bytes.checked_add(
                    columns
                        .iter()
                        .map(|column| column.name.len() + column.data_type.len())
                        .sum::<usize>(),
                )
            })
            .ok_or_else(|| invalid("Spool schema is too large."))?;
        if metadata_bytes > budget::MAX_ROW_BYTES {
            return Err(invalid("Spool schema exceeds 16 MiB."));
        }
        let context_bytes = context.postgres.as_ref().map_or(0, |context| {
            context.date_style.len() + context.interval_style.len() + context.time_zone.len()
        });
        let metadata = budget.acquire(metadata_bytes + context_bytes + 512)?;
        let buffer = memory.acquire(disk::IO_BUFFER_BYTES)?;
        #[cfg(unix)]
        let (file, writer) = {
            let file = tempfile::tempfile()?;
            let writer = file.try_clone()?;
            (file, writer)
        };
        #[cfg(windows)]
        let (file, writer) = {
            // Reopen gives the producer a separate cursor. A Windows
            // positioned read can change its handle's current offset.
            let temporary = tempfile::NamedTempFile::new()?;
            (temporary.reopen()?, temporary.into_file())
        };
        let mut out = BufWriter::with_capacity(
            disk::IO_BUFFER_BYTES,
            DiskWriter::new(writer, &std::env::temp_dir())?,
        );
        out.write_all(MAGIC)?;
        let kinds: Vec<Kind> = columns
            .iter()
            .map(|column| Kind::of(&column.data_type))
            .collect();
        let header = Header {
            columns,
            kinds: kinds.clone(),
            context,
        };
        let length = count(&header)?;
        let _encoded = memory.acquire(length)?;
        let mut bytes = vec![0; length];
        postcard::to_slice(&header, &mut bytes).map_err(codec)?;
        out.write_all(&(length as u32).to_le_bytes())?;
        out.write_all(&bytes)?;
        out.flush()?;
        let first_record = 12 + length as u64;
        let spool = Arc::new(Self {
            file,
            columns: columns.to_vec(),
            kinds,
            context: context.clone(),
            first_record,
            commit: Mutex::new(Commit {
                offset: first_record,
                rows: 0,
                status: Status::Downloading,
            }),
            changed: Condvar::new(),
            _metadata: metadata,
            budget,
        });
        let producer = Producer {
            spool: spool.clone(),
            out,
            rows: 0,
            memory,
            _buffer: buffer,
        };
        Ok((spool, producer))
    }

    pub fn columns(&self) -> &[Column] {
        &self.columns
    }
    pub fn context(&self) -> &Context {
        &self.context
    }
    pub fn status(&self) -> Status {
        self.commit.lock_unpoisoned().status.clone()
    }
    pub fn bytes(&self) -> u64 {
        self.commit.lock_unpoisoned().offset
    }
    pub fn row_count(&self) -> u64 {
        self.commit.lock_unpoisoned().rows
    }

    /// Wait for a download to finish without reading its batches.
    pub fn wait_complete(&self, cancel: &AtomicBool) -> io::Result<()> {
        let mut commit = self.commit.lock_unpoisoned();
        loop {
            check_cancelled(cancel)?;
            match &commit.status {
                Status::Complete { .. } => return Ok(()),
                Status::Failed(message) => return Err(io::Error::other(message.clone())),
                Status::Cancelled => return Err(io::Error::other(super::Cancelled)),
                Status::Downloading => {
                    commit = self
                        .changed
                        .wait_timeout(commit, Duration::from_millis(100))
                        .unwrap()
                        .0;
                }
            }
        }
    }

    pub fn cancel(&self) {
        self.stop(Status::Cancelled);
    }
    pub fn fail(&self, message: impl Into<String>) {
        self.stop(Status::Failed(message.into()));
    }

    fn stop(&self, status: Status) {
        let mut commit = self.commit.lock_unpoisoned();
        // A complete download belongs to writers and replay. A late writer
        // error cannot change its state or cancel a later query.
        if commit.status == Status::Downloading {
            commit.status = status;
            self.changed.notify_all();
        }
    }

    pub fn reader(self: &Arc<Self>) -> io::Result<Reader> {
        let mut magic = [0; 8];
        self.file.read_exact_at(&mut magic, 0)?;
        if &magic != MAGIC {
            return Err(invalid("Unsupported spool version."));
        }
        Ok(Reader {
            spool: self.clone(),
            offset: self.first_record,
            rows: 0,
            ended: false,
            memory: self.budget.allowance(READER_MEMORY)?,
        })
    }
}

impl Producer {
    pub(crate) fn reserve_fetch(&self) -> io::Result<Allocation> {
        self.memory.acquire(64 * budget::MIB)
    }

    pub fn append(&mut self, rows: &[Row], cancel: &AtomicBool) -> io::Result<()> {
        let result = self.append_rows(rows, cancel);
        self.record_failure(&result, cancel);
        result
    }

    fn append_rows(&mut self, rows: &[Row], cancel: &AtomicBool) -> io::Result<()> {
        let col_count = self.spool.columns.len();
        let per_row_overhead =
            std::mem::size_of::<Row>() + col_count * std::mem::size_of::<Option<String>>();
        let context_overhead = self.spool.context.postgres.as_ref().map_or(0, |context| {
            context.date_style.len() + context.interval_style.len() + context.time_zone.len()
        });
        let mut encoded_rows = Vec::new();
        let mut encoded_alloc: Option<Allocation> = None;
        for chunk in rows.chunks(MAX_BATCH_ROWS) {
            check_cancelled(cancel)?;
            encoded_rows.clear();
            let mut batch_rows = 0usize;
            for row in chunk {
                check_cancelled(cancel)?;
                if row.len() != col_count {
                    return Err(invalid("Spool row does not match its columns."));
                }
                budget::row_bytes(row)?;
                let row_start = encoded_rows.len();
                let mut row_encoded_est = varint_len(col_count as u64);
                for (col_idx, raw) in row.iter().enumerate() {
                    let kind = self.spool.kinds[col_idx];
                    // Only binary normalization allocates an owned Vec<u8>.
                    let _binary_alloc =
                        if matches!(kind, Kind::Binary | Kind::HexBinary | Kind::Bytea) {
                            Some(self.memory.acquire(raw.as_ref().map_or(0, String::len))?)
                        } else {
                            None
                        };
                    value::normalize(kind, raw.as_deref()).map_err(|error| {
                        let column = &self.spool.columns[col_idx];
                        io::Error::new(
                            error.kind(),
                            format!(
                                "Column {}, row {}, value {:?}: {error}",
                                column.name,
                                self.rows + batch_rows as u64 + 1,
                                raw.as_ref()
                                    .map(|raw| raw.chars().take(100).collect::<String>())
                            ),
                        )
                    })?;
                    row_encoded_est += match raw {
                        None => 1,
                        Some(text) => 1 + varint_len(text.len() as u64) + text.len(),
                    };
                }
                let next_rows = batch_rows + 1;
                let prefix_len = 1 + varint_len(next_rows as u64);
                let next_record_len = prefix_len + row_start + row_encoded_est;
                let next_decoded = next_rows
                    .saturating_mul(per_row_overhead)
                    .saturating_add(next_record_len + 1024)
                    .saturating_add(context_overhead);
                if batch_rows > 0
                    && (next_record_len > budget::MAX_RECORD_BYTES
                        || next_decoded > budget::MAX_RECORD_BYTES)
                {
                    self.flush_encoded_batch(&encoded_rows[..row_start], batch_rows, cancel)?;
                    encoded_rows.clear();
                    batch_rows = 0;
                    // Re-check single-row limit after flushing earlier rows.
                    let single_len = 2 + row_encoded_est;
                    let single_decoded = per_row_overhead
                        .saturating_add(single_len + 1024)
                        .saturating_add(context_overhead);
                    if single_len > budget::MAX_RECORD_BYTES
                        || single_decoded > budget::MAX_RECORD_BYTES
                    {
                        return Err(invalid("Spool decoded batch exceeds 32 MiB."));
                    }
                } else if batch_rows == 0
                    && (next_record_len > budget::MAX_RECORD_BYTES
                        || next_decoded > budget::MAX_RECORD_BYTES)
                {
                    return Err(invalid("Spool decoded batch exceeds 32 MiB."));
                }
                let needed_cap = encoded_rows.len() + row_encoded_est;
                if needed_cap > encoded_rows.capacity() {
                    // Charge only the capacity delta before growing the buffer so
                    // old and new capacities are never double-charged under a
                    // live 64 MiB fetch reservation.
                    let target_cap = needed_cap
                        .max(encoded_rows.capacity().saturating_mul(2))
                        .min(budget::MAX_RECORD_BYTES);
                    if let Some(alloc) = &mut encoded_alloc {
                        alloc.resize(target_cap)?;
                    } else {
                        encoded_alloc = Some(self.memory.acquire(target_cap)?);
                    }
                    encoded_rows.reserve_exact(target_cap - encoded_rows.len());
                }
                push_varint(&mut encoded_rows, col_count as u64);
                for raw in row {
                    match raw {
                        None => encoded_rows.push(0),
                        Some(text) => {
                            encoded_rows.push(1);
                            push_varint(&mut encoded_rows, text.len() as u64);
                            encoded_rows.extend_from_slice(text.as_bytes());
                        }
                    }
                }
                batch_rows += 1;
                if encoded_rows.len() >= TARGET_BATCH_BYTES {
                    self.flush_encoded_batch(&encoded_rows, batch_rows, cancel)?;
                    encoded_rows.clear();
                    batch_rows = 0;
                }
            }
            if batch_rows > 0 {
                self.flush_encoded_batch(&encoded_rows, batch_rows, cancel)?;
            }
        }
        drop(encoded_alloc);
        Ok(())
    }

    fn flush_encoded_batch(
        &mut self,
        encoded_rows: &[u8],
        batch_rows: usize,
        cancel: &AtomicBool,
    ) -> io::Result<()> {
        let mut header = [0u8; 11];
        let mut header_len = 1usize;
        header[0] = 0; // Record::Batch tag
        header_len += write_varint(&mut header[1..], batch_rows as u64);
        let total_len = header_len + encoded_rows.len();
        if total_len > budget::MAX_RECORD_BYTES {
            return Err(invalid("Spool record exceeds 32 MiB."));
        }
        self.rows = self
            .rows
            .checked_add(batch_rows as u64)
            .ok_or_else(|| invalid("Spool row count overflow."))?;
        self.write_record_parts(&header[..header_len], encoded_rows, None, cancel, || Ok(()))
    }

    pub fn finish(self, cancel: &AtomicBool) -> io::Result<()> {
        self.finish_with(cancel, || Ok(()))
    }

    /// Hand off operation ownership with publication of the terminal record.
    /// Disk writes finish before this callback runs under the commit lock.
    pub(crate) fn finish_with(
        mut self,
        cancel: &AtomicBool,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let mut bytes = [0u8; 11];
        bytes[0] = 1; // Record::End tag
        let len = 1 + write_varint(&mut bytes[1..], self.rows);
        let result =
            self.write_record_parts(&bytes[..len], &[], Some(self.rows), cancel, before_commit);
        self.record_failure(&result, cancel);
        result
    }

    fn record_failure(&self, result: &io::Result<()>, cancel: &AtomicBool) {
        if let Err(error) = result {
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                self.spool.cancel();
            } else {
                self.spool.fail(error.to_string());
            }
        }
    }

    fn write_record_parts(
        &mut self,
        head: &[u8],
        body: &[u8],
        complete: Option<u64>,
        cancel: &AtomicBool,
        before_commit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        check_cancelled(cancel)?;
        ensure_downloading(&self.spool.commit.lock_unpoisoned().status)?;
        let length = head.len() + body.len();
        self.out.write_all(&(length as u32).to_le_bytes())?;
        self.out.write_all(head)?;
        if !body.is_empty() {
            self.out.write_all(body)?;
        }
        self.out.flush()?;
        let mut commit = self.spool.commit.lock_unpoisoned();
        check_cancelled(cancel)?;
        ensure_downloading(&commit.status)?;
        let offset = commit
            .offset
            .checked_add(4 + length as u64)
            .ok_or_else(|| invalid("Spool offset overflow."))?;
        before_commit()?;
        commit.offset = offset;
        commit.rows = self.rows;
        if let Some(rows) = complete {
            commit.status = Status::Complete { rows };
        }
        self.spool.changed.notify_all();
        Ok(())
    }
}

impl Drop for Producer {
    fn drop(&mut self) {
        self.spool
            .fail("The result download stopped before completion.");
    }
}

impl Reader {
    pub fn next(&mut self, cancel: &AtomicBool) -> io::Result<Option<Batch>> {
        if self.ended {
            return Ok(None);
        }
        let end = {
            let mut commit = self.spool.commit.lock_unpoisoned();
            loop {
                check_cancelled(cancel)?;
                match &commit.status {
                    Status::Failed(message) => return Err(io::Error::other(message.clone())),
                    Status::Cancelled => return Err(io::Error::other(super::Cancelled)),
                    _ => {}
                }
                if self.offset < commit.offset {
                    break commit.offset;
                }
                if matches!(commit.status, Status::Complete { .. }) {
                    return Err(invalid("Spool is missing its end record."));
                }
                commit = self
                    .spool
                    .changed
                    .wait_timeout(commit, Duration::from_millis(100))
                    .unwrap()
                    .0;
            }
        };
        let mut prefix = [0; 4];
        self.spool.file.read_exact_at(&mut prefix, self.offset)?;
        let length = u32::from_le_bytes(prefix) as usize;
        if length == 0
            || length > budget::MAX_RECORD_BYTES
            || self
                .offset
                .checked_add(4 + length as u64)
                .is_none_or(|next| next > end)
        {
            return Err(invalid("Invalid spool record length."));
        }
        let _encoded = self.memory.acquire(length)?;
        let mut bytes = vec![0; length];
        self.spool.file.read_exact_at(&mut bytes, self.offset + 4)?;
        let (tag, mut remaining) = postcard::take_from_bytes::<u32>(&bytes).map_err(codec)?;
        match tag {
            0 => {
                let (count, rest) = postcard::take_from_bytes::<u64>(remaining).map_err(codec)?;
                remaining = rest;
                if count == 0 || count > MAX_BATCH_ROWS as u64 {
                    return Err(invalid("Invalid spool batch row count."));
                }
                let count = count as usize;
                let allocation = count
                    .checked_mul(
                        std::mem::size_of::<Row>()
                            + self.spool.columns.len() * std::mem::size_of::<Option<String>>(),
                    )
                    .and_then(|metadata| {
                        metadata.checked_add(
                            length
                                + 1024
                                + self.spool.context.postgres.as_ref().map_or(0, |context| {
                                    context.date_style.len()
                                        + context.interval_style.len()
                                        + context.time_zone.len()
                                }),
                        )
                    })
                    .ok_or_else(|| invalid("Spool batch allocation overflow."))?;
                if allocation > budget::MAX_RECORD_BYTES {
                    return Err(invalid("Spool decoded batch exceeds 32 MiB."));
                }
                let memory = self.memory.acquire(allocation)?;
                let mut rows = Vec::with_capacity(count);
                for _ in 0..count {
                    check_cancelled(cancel)?;
                    let (columns, rest) =
                        postcard::take_from_bytes::<u64>(remaining).map_err(codec)?;
                    remaining = rest;
                    if columns != self.spool.columns.len() as u64 {
                        return Err(invalid("Spool row does not match its columns."));
                    }
                    let mut row = Vec::with_capacity(columns as usize);
                    for _ in 0..columns {
                        let (raw, rest) =
                            postcard::take_from_bytes::<Option<&str>>(remaining).map_err(codec)?;
                        remaining = rest;
                        if raw.is_some_and(|raw| raw.len() > budget::MAX_CELL_BYTES) {
                            return Err(invalid("Spool cell exceeds 8 MiB."));
                        }
                        row.push(raw.map(str::to_owned));
                    }
                    budget::row_bytes(&row)?;
                    rows.push(row);
                }
                if !remaining.is_empty() {
                    return Err(invalid("Unexpected data after spool batch."));
                }
                self.rows = self
                    .rows
                    .checked_add(count as u64)
                    .ok_or_else(|| invalid("Spool row count overflow."))?;
                self.offset += 4 + length as u64;
                Ok(Some(Batch {
                    rows: Rows::accounted(rows, memory, self.spool.context.clone()),
                }))
            }
            1 => {
                let (rows, rest) = postcard::take_from_bytes::<u64>(remaining).map_err(codec)?;
                let commit = self.spool.commit.lock_unpoisoned();
                if !rest.is_empty()
                    || rows != self.rows
                    || commit.status != (Status::Complete { rows })
                    || self.offset + 4 + length as u64 != commit.offset
                {
                    return Err(invalid("Spool end record does not match its rows."));
                }
                self.ended = true;
                Ok(None)
            }
            _ => Err(invalid("Unknown spool record.")),
        }
    }
}

fn varint_len(mut value: u64) -> usize {
    let mut len = 1;
    while value >= 0x80 {
        value >>= 7;
        len += 1;
    }
    len
}

fn write_varint(out: &mut [u8], mut value: u64) -> usize {
    let mut i = 0;
    while value >= 0x80 {
        out[i] = (value as u8 & 0x7f) | 0x80;
        value >>= 7;
        i += 1;
    }
    out[i] = value as u8;
    i + 1
}

fn push_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

struct Counter(usize);
impl Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len())
            .filter(|length| *length <= budget::MAX_RECORD_BYTES)
            .ok_or_else(|| invalid("Spool record exceeds 32 MiB."))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn count(value: &impl Serialize) -> io::Result<usize> {
    postcard::to_io(value, Counter(0))
        .map(|counter| counter.0)
        .map_err(codec)
}
fn codec(error: postcard::Error) -> io::Error {
    invalid(&format!("Invalid spool data: {error}"))
}
fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
fn ensure_downloading(status: &Status) -> io::Result<()> {
    match status {
        Status::Downloading => Ok(()),
        Status::Cancelled => Err(io::Error::other(super::Cancelled)),
        Status::Failed(message) => Err(io::Error::other(message.clone())),
        Status::Complete { .. } => Err(invalid("Spool download is already complete.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread, time::Duration};

    fn new_spool(columns: &[Column], context: &Context) -> io::Result<(Arc<Spool>, Producer)> {
        Spool::new_in(columns, context, budget::Budget::new(1024 * budget::MIB))
    }

    fn schema() -> Vec<Column> {
        vec![Column {
            name: "value".into(),
            data_type: "STRING".into(),
        }]
    }

    #[test]
    fn wait_for_completion_reports_failures_and_cancellation() {
        let (spool, producer) = new_spool(&schema(), &Context::default()).unwrap();
        let waiting = spool;
        let (sender, receiver) = mpsc::channel();
        let thread = thread::spawn(move || {
            sender
                .send(waiting.wait_complete(&AtomicBool::new(false)))
                .unwrap();
        });
        assert!(receiver.recv_timeout(Duration::from_millis(50)).is_err());
        producer.finish(&AtomicBool::new(false)).unwrap();
        receiver
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        thread.join().unwrap();

        let (spool, _producer) = new_spool(&schema(), &Context::default()).unwrap();
        spool.fail("download failed");
        assert_eq!(
            spool
                .wait_complete(&AtomicBool::new(false))
                .unwrap_err()
                .to_string(),
            "download failed"
        );
        let (spool, _producer) = new_spool(&schema(), &Context::default()).unwrap();
        assert!(
            spool
                .wait_complete(&AtomicBool::new(true))
                .unwrap_err()
                .get_ref()
                .unwrap()
                .is::<super::super::Cancelled>()
        );
    }

    #[test]
    fn independent_readers_wait_for_commits_and_validate_the_end() {
        let (spool, mut producer) = new_spool(&schema(), &Context::default()).unwrap();
        let mut first = spool.reader().unwrap();
        let (sender, receiver) = mpsc::channel();
        let waiting = thread::spawn(move || {
            let row = first.next(&AtomicBool::new(false)).unwrap().unwrap();
            sender.send(row.rows()[0][0].clone()).unwrap();
            assert!(first.next(&AtomicBool::new(false)).unwrap().is_none());
        });
        assert!(receiver.recv_timeout(Duration::from_millis(50)).is_err());
        producer
            .append(
                &[vec![Some("héllo\nworld".into())]],
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(
            receiver
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .as_deref(),
            Some("héllo\nworld")
        );
        producer.finish(&AtomicBool::new(false)).unwrap();
        waiting.join().unwrap();
        let mut replay = spool.reader().unwrap();
        assert_eq!(
            replay
                .next(&AtomicBool::new(false))
                .unwrap()
                .unwrap()
                .rows()[0][0]
                .as_deref(),
            Some("héllo\nworld")
        );
        assert!(replay.next(&AtomicBool::new(false)).unwrap().is_none());
        spool.cancel();
        assert_eq!(spool.status(), Status::Complete { rows: 1 });
    }

    #[test]
    fn every_terminal_state_wakes_a_waiting_reader() {
        for cancelled in [false, true] {
            let (spool, producer) = new_spool(&schema(), &Context::default()).unwrap();
            let mut reader = spool.reader().unwrap();
            let waiting = thread::spawn(move || {
                reader
                    .next(&AtomicBool::new(false))
                    .err()
                    .unwrap()
                    .to_string()
            });
            if cancelled {
                spool.cancel();
            } else {
                spool.fail("injected producer failure");
            }
            let error = waiting.join().unwrap();
            assert!(error.contains(if cancelled {
                "cancelled"
            } else {
                "injected producer failure"
            }));
            drop(producer);
        }
    }

    #[test]
    fn incomplete_or_corrupt_records_never_complete() {
        let (spool, mut producer) = new_spool(&schema(), &Context::default()).unwrap();
        producer
            .append(&[vec![None]], &AtomicBool::new(false))
            .unwrap();
        producer.finish(&AtomicBool::new(false)).unwrap();
        let offset = spool.first_record;
        spool
            .file
            .write_all_at(&u32::MAX.to_le_bytes(), offset)
            .unwrap();
        assert!(
            spool
                .reader()
                .unwrap()
                .next(&AtomicBool::new(false))
                .err()
                .unwrap()
                .to_string()
                .contains("length")
        );
        spool.file.write_all_at(b"BADVERS!", 0).unwrap();
        assert!(spool.reader().is_err());
        let (spool, producer) = new_spool(&schema(), &Context::default()).unwrap();
        drop(producer);
        assert!(matches!(spool.status(), Status::Failed(_)));
    }

    #[test]
    fn typed_batches_preserve_every_connectors_server_text() {
        let columns: Vec<_> = [
            "boolean",
            "int8",
            "numeric",
            "varbinary",
            "binary",
            "bytea",
            "date",
            "timestamp(9)",
            "json",
        ]
        .into_iter()
        .map(|kind| Column {
            name: kind.into(),
            data_type: kind.into(),
        })
        .collect();
        let values = [
            "t",
            "9223372036854775807",
            "123456789012345678901234567890.12345678",
            "AFz/",
            "0x005cff",
            "\\x005cff",
            "1969-12-31",
            "2026-10-09 01:02:03.123456789",
            "[1,\n2]",
        ];
        let row: Row = values.into_iter().map(|value| Some(value.into())).collect();
        let (spool, mut producer) = new_spool(&columns, &Context::default()).unwrap();
        producer
            .append(std::slice::from_ref(&row), &AtomicBool::new(false))
            .unwrap();
        producer.finish(&AtomicBool::new(false)).unwrap();
        let mut reader = spool.reader().unwrap();
        assert_eq!(
            reader
                .next(&AtomicBool::new(false))
                .unwrap()
                .unwrap()
                .rows()[0],
            row
        );
        assert!(reader.next(&AtomicBool::new(false)).unwrap().is_none());
    }

    #[test]
    fn wide_rows_split_into_batches_by_size_and_narrow_rows_by_count() {
        let cancel = AtomicBool::new(false);
        let batch_sizes = |value: &str, count: usize| {
            let rows: Vec<Row> = (0..count).map(|_| vec![Some(value.to_owned())]).collect();
            let (spool, mut producer) = new_spool(&schema(), &Context::default()).unwrap();
            producer.append(&rows, &cancel).unwrap();
            producer.finish(&cancel).unwrap();
            let mut reader = spool.reader().unwrap();
            let mut sizes = Vec::new();
            while let Some(batch) = reader.next(&cancel).unwrap() {
                let rows = batch.rows();
                assert!((0..rows.len()).all(|index| rows[index][0].as_deref() == Some(value)));
                sizes.push(rows.len());
            }
            sizes
        };
        // 64 KiB rows: the fourth row reaches the byte target.
        let wide = "x".repeat(64 * 1024);
        assert_eq!(batch_sizes(&wide, 10), [4, 4, 2]);
        assert_eq!(batch_sizes("x", 2_500), [1_000, 1_000, 500]);
    }

    #[test]
    fn empty_results_and_cancelled_finalization_have_distinct_outcomes() {
        let (spool, producer) = new_spool(&schema(), &Context::default()).unwrap();
        producer.finish(&AtomicBool::new(false)).unwrap();
        assert!(
            spool
                .reader()
                .unwrap()
                .next(&AtomicBool::new(false))
                .unwrap()
                .is_none()
        );
        assert_eq!(spool.status(), Status::Complete { rows: 0 });
        let (spool, mut producer) = new_spool(&schema(), &Context::default()).unwrap();
        producer
            .append(&[vec![Some("retained".into())]], &AtomicBool::new(false))
            .unwrap();
        spool.cancel();
        assert!(producer.finish(&AtomicBool::new(false)).is_err());
        assert_eq!(spool.status(), Status::Cancelled);
        assert!(
            spool
                .reader()
                .unwrap()
                .next(&AtomicBool::new(false))
                .is_err()
        );
    }

    #[test]
    fn a_wrong_end_count_and_a_hostile_batch_count_stop_before_publication() {
        let (spool, mut producer) = new_spool(&schema(), &Context::default()).unwrap();
        producer
            .append(&[vec![Some("one".into())]], &AtomicBool::new(false))
            .unwrap();
        producer.finish(&AtomicBool::new(false)).unwrap();
        let end = spool.bytes();
        spool.file.write_all_at(&[1, 2], end - 2).unwrap();
        let mut reader = spool.reader().unwrap();
        assert!(reader.next(&AtomicBool::new(false)).unwrap().is_some());
        assert!(reader.next(&AtomicBool::new(false)).is_err());
        // Tag 0, then a valid varint claiming far too many rows. It must be
        // rejected before a Vec reserves the declared capacity.
        let payload = postcard::to_stdvec(&(0u32, u64::MAX)).unwrap();
        spool
            .file
            .write_all_at(&(payload.len() as u32).to_le_bytes(), spool.first_record)
            .unwrap();
        spool
            .file
            .write_all_at(&payload, spool.first_record + 4)
            .unwrap();
        assert!(
            spool
                .reader()
                .unwrap()
                .next(&AtomicBool::new(false))
                .err()
                .unwrap()
                .to_string()
                .contains("row count")
        );
    }

    #[test]
    fn cloned_rows_keep_their_charge_after_the_reader_and_batch_drop() {
        let budget = budget::Budget::new(512 * budget::MIB);
        let (spool, mut producer) =
            Spool::new_in(&schema(), &Context::default(), budget.clone()).unwrap();
        producer
            .append(&[vec![Some("owned".into())]], &AtomicBool::new(false))
            .unwrap();
        producer.finish(&AtomicBool::new(false)).unwrap();
        let mut reader = spool.reader().unwrap();
        let batch = reader.next(&AtomicBool::new(false)).unwrap().unwrap();
        let rows = batch.rows().clone();
        drop(batch);
        drop(reader);
        assert!(budget.acquire(353 * budget::MIB).is_err());
        assert_eq!(rows[0][0].as_deref(), Some("owned"));
        drop(rows);
        assert!(budget.acquire(353 * budget::MIB).is_ok());
    }

    #[test]
    fn normalization_failure_is_contextual_and_published_without_dropping_the_producer() {
        let columns = vec![Column {
            name: "enabled".into(),
            data_type: "boolean".into(),
        }];
        let (spool, mut producer) = new_spool(&columns, &Context::default()).unwrap();
        producer
            .append(&[vec![Some("true".into())]], &AtomicBool::new(false))
            .unwrap();
        let mut reader = spool.reader().unwrap();
        let waiting = thread::spawn(move || {
            loop {
                match reader.next(&AtomicBool::new(false)) {
                    Ok(Some(_)) => {}
                    Ok(None) => panic!("A failed download completed"),
                    Err(error) => return error.to_string(),
                }
            }
        });
        // The helper below observes the sticky terminal directly instead of
        // relying on dropping the live producer to wake the reader.
        let error = producer
            .append(&[vec![Some("not-bool".into())]], &AtomicBool::new(false))
            .unwrap_err()
            .to_string();
        for expected in ["enabled", "row 2", "not-bool", "Invalid value"] {
            assert!(error.contains(expected), "{error}");
        }
        assert_eq!(spool.status(), Status::Failed(error.clone()));
        assert_eq!(waiting.join().unwrap(), error);
        assert!(producer.finish(&AtomicBool::new(false)).is_err());
        assert_eq!(spool.status(), Status::Failed(error));
    }
}
