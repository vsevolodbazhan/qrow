//! Spools and final outputs share reservations on each filesystem.
use crate::sync::LockExt as _;
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex},
};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

fn volume_id(directory: &Path) -> io::Result<u64> {
    #[cfg(unix)]
    {
        Ok(directory.metadata()?.dev())
    }
    #[cfg(windows)]
    {
        // Conservatively reserve across all Windows volumes. Free-space checks
        // still use the actual output directory.
        directory.metadata()?;
        Ok(0)
    }
}

const FLOOR: u64 = 1024 * 1024 * 1024;
const CHUNK: usize = 8 * 1024 * 1024;
const LEASE_BYTES: u64 = 1024 * 1024;
pub(crate) const IO_BUFFER_BYTES: usize = 256 * 1024;
static VOLUMES: LazyLock<Arc<Reservations>> = LazyLock::new(|| Arc::new(Reservations::default()));

#[derive(Default)]
struct Reservations(Mutex<HashMap<u64, u64>>);

struct Reservation {
    owner: Arc<Reservations>,
    volume: u64,
    bytes: u64,
}

impl Reservations {
    #[cfg(test)]
    fn reserve(
        self: &Arc<Self>,
        volume: u64,
        bytes: u64,
        available: impl FnOnce() -> io::Result<u64>,
        floor: u64,
    ) -> io::Result<Reservation> {
        self.reserve_up_to(volume, bytes, bytes, available, floor)
    }

    /// Reserves at least `min_bytes` and up to `preferred_bytes` while keeping
    /// `floor` bytes free on `volume`. Leasing larger chunks amortizes global
    /// locking and `available_space` syscalls without rejecting writes near the floor.
    fn reserve_up_to(
        self: &Arc<Self>,
        volume: u64,
        min_bytes: u64,
        preferred_bytes: u64,
        available: impl FnOnce() -> io::Result<u64>,
        floor: u64,
    ) -> io::Result<Reservation> {
        let mut counts = self.0.lock_unpoisoned();
        let reserved = counts.get(&volume).copied().unwrap_or(0);
        // Read free space under the same lock as reservations. A concurrent
        // writer cannot base its decision on this writer's unreserved chunk.
        let free = available()?;
        let headroom = free.saturating_sub(floor).saturating_sub(reserved);
        if headroom < min_bytes {
            return Err(io::Error::other(
                "Export stopped to keep 1 GiB of disk space free.",
            ));
        }
        let grant = preferred_bytes.max(min_bytes).min(headroom);
        let total = reserved
            .checked_add(grant)
            .ok_or_else(|| io::Error::other("Export disk reservation overflow."))?;
        counts.insert(volume, total);
        Ok(Reservation {
            owner: self.clone(),
            volume,
            bytes: grant,
        })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut counts = self.owner.0.lock_unpoisoned();
        let count = counts.get_mut(&self.volume).unwrap();
        *count -= self.bytes;
        if *count == 0 {
            counts.remove(&self.volume);
        }
    }
}

/// The wrapper checks growth before the underlying file receives each chunk.
pub struct DiskWriter<W> {
    inner: W,
    directory: PathBuf,
    volume: u64,
    reservations: Arc<Reservations>,
    lease: Option<Reservation>,
    leased_remaining: u64,
}

impl<W> DiskWriter<W> {
    pub fn new(inner: W, directory: &Path) -> io::Result<Self> {
        Ok(Self {
            inner,
            directory: directory.to_path_buf(),
            volume: volume_id(directory)?,
            reservations: VOLUMES.clone(),
            lease: None,
            leased_remaining: 0,
        })
    }

    pub fn into_inner(self) -> W {
        self.inner
    }

    fn release_lease(&mut self) {
        self.lease = None;
        self.leased_remaining = 0;
    }

    fn error(&self, error: io::Error) -> io::Error {
        io::Error::new(
            error.kind(),
            format!(
                "Export disk error on the volume containing {}: {error}",
                self.directory.display()
            ),
        )
    }
}

impl<W: Write> Write for DiskWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let bytes = &bytes[..bytes.len().min(CHUNK)];
        let needed = bytes.len() as u64;
        if self.leased_remaining < needed {
            self.release_lease();
            let lease = self
                .reservations
                .reserve_up_to(
                    self.volume,
                    needed,
                    needed.max(LEASE_BYTES),
                    || fs2::available_space(&self.directory),
                    FLOOR,
                )
                .map_err(|error| self.error(error))?;
            self.leased_remaining = lease.bytes;
            self.lease = Some(lease);
        }
        match self.inner.write(bytes) {
            Ok(written) => {
                self.leased_remaining = self.leased_remaining.saturating_sub(written as u64);
                Ok(written)
            }
            Err(error) => {
                self.release_lease();
                Err(self.error(error))
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        let result = self.inner.flush().map_err(|error| self.error(error));
        // Release any remaining lease once bytes are flushed so written space
        // is not double-counted against concurrent writers on the same volume.
        self.release_lease();
        result
    }
}

impl DiskWriter<File> {
    pub(crate) fn sync_all(&self) -> io::Result<()> {
        self.inner.sync_all().map_err(|error| self.error(error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_output_and_spool_reservations_share_a_volume() {
        let reservations = Arc::new(Reservations::default());
        let first = reservations.reserve(1, 40, || Ok(100), 50).unwrap();
        assert!(reservations.reserve(1, 20, || Ok(100), 50).is_err());
        let other = reservations.reserve(2, 40, || Ok(100), 50).unwrap();
        drop(first);
        let next = reservations.reserve(1, 50, || Ok(100), 50).unwrap();
        drop(next);
        drop(other);
        assert!(reservations.0.lock().unwrap().is_empty());
    }

    #[test]
    fn write_failure_names_the_volume_and_releases_the_reservation() {
        struct Full;
        impl Write for Full {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("No space left on device"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let directory = tempfile::tempdir().unwrap();
        let mut writer = DiskWriter::new(Full, directory.path()).unwrap();
        writer.reservations = Arc::new(Reservations::default());
        let volume = writer.volume;
        let error = writer.write_all(b"data").unwrap_err().to_string();
        assert!(error.contains(&directory.path().display().to_string()));
        assert!(error.contains("No space left"));
        assert!(!writer.reservations.0.lock().unwrap().contains_key(&volume));
    }

    #[test]
    fn chunked_lease_shrinks_near_floor_and_releases_on_drop() {
        let reservations = Arc::new(Reservations::default());
        // Free space is 15 bytes above floor: min=10, preferred=100 -> grants 15.
        let lease = reservations
            .reserve_up_to(7, 10, 100, || Ok(65), 50)
            .unwrap();
        assert_eq!(lease.bytes, 15);
        // Concurrent writer sees the 15-byte lease immediately.
        assert!(reservations.reserve_up_to(7, 1, 10, || Ok(65), 50).is_err());
        drop(lease);
        assert!(reservations.0.lock().unwrap().is_empty());
    }
}
