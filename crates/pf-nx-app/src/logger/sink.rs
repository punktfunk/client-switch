//! The write destination — a rotating log file, or a TCP stream to a dev machine.
use crate::core::VERSION;
use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use super::launch;

/// Where the active log rotates, and the most of it "Send logs to host" carries
/// (`services::logs`). Leaves batch-overrun headroom below the host's 1 MiB log-bundle limit.
pub const MAX_LOG_BYTES: u64 = 960 * 1024;
/// Rotations kept (`base.log.1`..`.3`), bounding disk use at
/// ~`(MAX_LOG_ROTATIONS + 1) * (MAX_LOG_BYTES + HELD_MAX_BYTES)`.
const MAX_LOG_ROTATIONS: usize = 3;

/// Set while a stream runs: the file takes no write. A write to the SD card can stop the
/// system's network path for a quarter of a second, and a wired link loses what arrives
/// meanwhile.
static WRITES_HELD: AtomicBool = AtomicBool::new(false);
/// The most a held file keeps in memory before it is written after all. A stream logs about
/// 400 bytes a second, so 4 MiB is close to three hours.
const HELD_MAX_BYTES: usize = 4 * 1024 * 1024;

/// A write to the file that takes this long is reported in the log with its size. Under it
/// the system loses no datagram: it keeps about 17 ms of a 15 Mb/s stream.
const SLOW_WRITE: Duration = Duration::from_millis(20);

/// Holds the file's writes, or lets them go with the next batch.
pub(super) fn hold_writes(held: bool) {
    WRITES_HELD.store(held, Ordering::Relaxed);
}

/// Log destination (file or TCP). Non-blocking dispatch prevents blocking video pump.
pub(super) enum Sink {
    File {
        file: std::fs::File,
        /// Lines the file has not taken: the appender writes once per line and flushes once
        /// per batch, and a held file keeps them across batches.
        pending: Vec<u8>,
        written: u64,
        /// Active log path, so a full file can be rotated (renamed) and reopened.
        path: PathBuf,
    },
    Tcp {
        stream: Option<TcpStream>,
        fallback: Box<Self>,
    },
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::File { pending, written, .. } => {
                pending.extend_from_slice(buf);
                *written += buf.len() as u64;
                Ok(buf.len())
            }
            Self::Tcp { stream, fallback } => {
                if let Some(socket) = stream {
                    match socket.write(buf) {
                        Ok(n) => return Ok(n),
                        Err(_) => *stream = None,
                    }
                }
                fallback.write(buf)
            }
        }
    }

    /// `tracing_appender`'s worker thread flushes after each drained batch, not per line, so
    /// the file takes one write a batch and the rotation check runs once a batch. A held file
    /// takes neither until [`HELD_MAX_BYTES`] of lines wait.
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::File {
                file,
                pending,
                written,
                path,
            } => {
                if WRITES_HELD.load(Ordering::Relaxed) && pending.len() < HELD_MAX_BYTES {
                    return Ok(());
                }
                // Taken before the write: lines a failed write could not place are dropped,
                // so a card that is full or gone never grows the memory.
                let lines = std::mem::take(pending);
                let started = Instant::now();
                file.write_all(&lines)?;
                let took = started.elapsed();
                if took >= SLOW_WRITE {
                    tracing::info!("log file: wrote {} bytes in {} ms", lines.len(), took.as_millis());
                }
                if *written >= MAX_LOG_BYTES {
                    rotate(path);
                    *file = open_fresh(path)?;
                    *written = 0;
                }
                Ok(())
            }
            Self::Tcp { stream, fallback } => {
                if let Some(socket) = stream {
                    if socket.flush().is_ok() {
                        return Ok(());
                    }
                    *stream = None;
                }
                fallback.flush()
            }
        }
    }
}

/// Open TCP or file sink; fall back to file if unreachable (dev convenience, not critical).
pub(super) fn open(app_dir: &Path) -> Result<Sink> {
    let fallback = open_file(app_dir)?;
    if let Some(addr) = launch::telemetry_addr() {
        if let Some(stream) = connect_telemetry(addr) {
            return Ok(Sink::Tcp {
                stream: Some(stream),
                fallback: Box::new(fallback),
            });
        }
    }
    Ok(fallback)
}

fn connect_telemetry(addr: &'static str) -> Option<TcpStream> {
    const BUDGET: Duration = Duration::from_millis(500);
    let deadline = Instant::now() + BUDGET;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    // DNS has no portable cancellation API; only this worker may wait on it.
    std::thread::Builder::new()
        .name("telemetry-connect".into())
        .spawn(move || {
            let Ok(addresses) = addr.to_socket_addrs() else { return };
            for address in addresses {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    return;
                };
                if remaining.is_zero() {
                    return;
                }
                if let Ok(stream) = TcpStream::connect_timeout(&address, remaining) {
                    if stream.set_write_timeout(Some(BUDGET)).is_ok() {
                        let _ = tx.send(stream);
                    }
                    return;
                }
            }
        })
        .ok()?;
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok()
}

/// A fresh active log each launch; the previous session rotates to `.1` first, so
/// relaunching to reproduce a bug keeps the prior run.
fn open_file(app_dir: &Path) -> Result<Sink> {
    let path = log_file_path(app_dir);
    if path.metadata().is_ok_and(|m| m.len() > 0) {
        rotate(&path);
    }
    prune_other_builds(app_dir, &path);
    let file = open_fresh(&path).with_context(|| format!("open log file {}", path.display()))?;
    Ok(Sink::File {
        file,
        pending: Vec::new(),
        written: 0,
        path,
    })
}

/// Create (truncating) a fresh active log at `path`.
fn open_fresh(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
}

/// `base.log` → `base.log.<n>`.
fn numbered(base: &Path, n: usize) -> PathBuf {
    let mut s = base.as_os_str().to_owned();
    s.push(format!(".{n}"));
    PathBuf::from(s)
}

/// Shift the ring down one: drop `.MAX`, rename `.k`→`.k+1`, then `base`→`.1`.
/// Best-effort — a failed rename loses one rotation, never the active log.
fn rotate(base: &Path) {
    let _ = std::fs::remove_file(numbered(base, MAX_LOG_ROTATIONS));
    for n in (1..MAX_LOG_ROTATIONS).rev() {
        let _ = std::fs::rename(numbered(base, n), numbered(base, n + 1));
    }
    let _ = std::fs::rename(base, numbered(base, 1));
}

/// Absolute path of the active log file (`open_file`'s target).
fn log_file_path(app_dir: &Path) -> PathBuf {
    app_dir.join(format!("punktfunk-switch-{VERSION}.log"))
}

fn is_log_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let Some((version, suffix)) = name
        .strip_prefix("punktfunk-switch-")
        .and_then(|name| name.split_once(".log"))
    else {
        return false;
    };
    !version.is_empty() && is_rotation_suffix(suffix)
}

/// `""` (the active log) or `.<n>` (one of its rotations).
fn is_rotation_suffix(s: &str) -> bool {
    s.is_empty() || s.strip_prefix('.').is_some_and(|n| n.parse::<usize>().is_ok())
}

/// Whether `path` is `active` or one of its rotations.
fn is_this_build(path: &Path, active: &Path) -> bool {
    let (Some(name), Some(active)) = (
        path.file_name().and_then(|n| n.to_str()),
        active.file_name().and_then(|n| n.to_str()),
    ) else {
        return false;
    };
    name.strip_prefix(active).is_some_and(is_rotation_suffix)
}

/// Drops the logs other builds wrote, all but the newest. Every beta build is its own version
/// (`X.Y.Z+git.<sha>`) and [`rotate`] only ever shifts this build's files, so without this each
/// update left up to `(MAX_LOG_ROTATIONS + 1) * MAX_LOG_BYTES` behind on the partition every
/// developer app shares. The newest survives so a crash just before an update can still be sent
/// ([`latest_log_file`] looks across versions).
fn prune_other_builds(app_dir: &Path, active: &Path) {
    let Ok(entries) = std::fs::read_dir(app_dir) else {
        return;
    };
    let mut others: Vec<(PathBuf, std::time::SystemTime)> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| is_log_file(path) && !is_this_build(path, active))
        .map(|path| {
            let modified = path.metadata().and_then(|m| m.modified());
            (path, modified.unwrap_or(std::time::UNIX_EPOCH))
        })
        .collect();
    others.sort_by_key(|(_, modified)| std::cmp::Reverse(*modified));
    for (path, _) in others.into_iter().skip(1) {
        let _ = std::fs::remove_file(path);
    }
}

/// The run before this one (`base.log.1`), if it has any lines. A crash is only ever in here:
/// relaunching to report it rotates the run that crashed out of the active log.
pub fn previous_log_file(app_dir: &Path) -> Option<PathBuf> {
    let path = numbered(&log_file_path(app_dir), 1);
    path.metadata().is_ok_and(|m| m.len() > 0).then_some(path)
}

/// Returns the non-empty active log, otherwise the newest version or rotation.
/// The active log wins because renaming preserves a rotated file's newer mtime.
pub fn latest_log_file(app_dir: &Path) -> Option<PathBuf> {
    let active = log_file_path(app_dir);
    if active.metadata().is_ok_and(|m| m.len() > 0) {
        return Some(active);
    }
    std::fs::read_dir(app_dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| is_log_file(&entry.path()))
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            (meta.len() > 0).then_some(())?;
            Some((entry.path(), meta.modified().ok()?))
        })
        .max_by_key(|(_, mtime)| *mtime)
        .map(|(path, _)| path)
}

#[cfg(test)]
mod previous_run_tests {
    use super::{hold_writes, log_file_path, numbered, open_file, previous_log_file, prune_other_builds};

    /// A held file stays as it is on the card and takes every line once released.
    #[test]
    fn a_held_file_takes_its_lines_once_released() {
        use std::io::Write as _;
        let dir = std::env::temp_dir().join(format!("pf-log-held-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut sink = open_file(&dir).unwrap();
        let path = log_file_path(&dir);
        hold_writes(true);
        sink.write_all(b"stats: one window\n").unwrap();
        sink.flush().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"", "a held file takes no write");
        hold_writes(false);
        sink.flush().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"stats: one window\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A relaunch rotates the crashed run to `.1`, and that is the file a report needs.
    #[test]
    fn the_rotated_run_is_found_and_an_empty_one_is_not() {
        let dir = std::env::temp_dir().join(format!("pf-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = numbered(&log_file_path(&dir), 1);
        assert_eq!(previous_log_file(&dir), None, "nothing rotated yet");
        std::fs::write(&first, "").unwrap();
        assert_eq!(previous_log_file(&dir), None, "an empty rotation is no log");
        std::fs::write(&first, "panicked at stream.rs\n").unwrap();
        assert_eq!(previous_log_file(&dir), Some(first));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Other builds' logs go, all but the newest; this build's rotations and unrelated files stay.
    #[test]
    fn other_builds_leave_only_their_last_log() {
        use std::time::{Duration, SystemTime};
        let dir = std::env::temp_dir().join(format!("pf-log-prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let aged = |name: &str, secs: u64| {
            let path = dir.join(name);
            std::fs::write(&path, "line\n").unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(secs))
                .unwrap();
            path
        };
        let oldest = aged("punktfunk-switch-test-older.log.1", 300);
        let older = aged("punktfunk-switch-test-older.log", 200);
        let newest = aged("punktfunk-switch-test-newer.log", 100);
        let active = log_file_path(&dir);
        let ours = aged(numbered(&active, 1).file_name().unwrap().to_str().unwrap(), 400);
        let unrelated = aged("settings.json", 500);
        prune_other_builds(&dir, &active);
        assert!(newest.exists(), "the newest other build's log is kept");
        assert!(!older.exists() && !oldest.exists(), "the rest of other builds' logs go");
        assert!(ours.exists(), "this build's rotations are rotate's business");
        assert!(unrelated.exists(), "only log files are touched");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
