//! kilnd's event log: what happened to VMs and the host. The newest
//! [`CAPACITY`] entries are kept in memory for the event lists and stream;
//! every entry also goes to kilnd's log (target `kiln::event`, so the
//! systemd journal), and a VM's entries to `events.jsonl` in its storage
//! directory, rotated at [`EVENTS_MAX`] bytes.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use kiln_api::{Level, LogEntry, VmState};
use tokio::sync::broadcast;

/// Entries kept.
pub const CAPACITY: usize = 1000;
/// Size at which a VM's `events.jsonl` becomes `events.1.jsonl`.
pub const EVENTS_MAX: u64 = 1 << 20;
/// A VM's event file in its storage directory.
pub const EVENTS_FILE: &str = "events.jsonl";

#[derive(Debug)]
pub struct EventLog {
    inner: Mutex<Inner>,
    tx: broadcast::Sender<LogEntry>,
    /// Each VM's storage directory, where its entries are written too.
    places: Mutex<HashMap<String, PathBuf>>,
}

#[derive(Debug, Default)]
struct Inner {
    next: u64,
    entries: VecDeque<LogEntry>,
}

impl Default for EventLog {
    fn default() -> Self {
        EventLog {
            inner: Mutex::default(),
            tx: broadcast::channel(256).0,
            places: Mutex::default(),
        }
    }
}

impl EventLog {
    /// VM `vm`'s entries go to `dir/events.jsonl` from now on.
    pub fn place(&self, vm: &str, dir: PathBuf) {
        self.places.lock().unwrap().insert(vm.to_string(), dir);
    }

    pub fn record(&self, vm: Option<&str>, level: Level, message: impl Into<String>) {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let entry = {
            let mut inner = self.inner.lock().unwrap();
            inner.next += 1;
            let entry = LogEntry {
                seq: inner.next,
                time,
                vm: vm.map(str::to_owned),
                level,
                message: message.into(),
            };
            if inner.entries.len() == CAPACITY {
                inner.entries.pop_front();
            }
            inner.entries.push_back(entry.clone());
            entry
        };
        let vm = entry.vm.as_deref().unwrap_or("");
        match entry.level {
            Level::Info => tracing::info!(target: "kiln::event", vm, "{}", entry.message),
            Level::Warn => tracing::warn!(target: "kiln::event", vm, "{}", entry.message),
            Level::Error => tracing::error!(target: "kiln::event", vm, "{}", entry.message),
        }
        let dir = entry
            .vm
            .as_deref()
            .and_then(|v| self.places.lock().unwrap().get(v).cloned());
        if let Some(dir) = dir
            && let Err(e) = append(&dir, &entry)
        {
            tracing::debug!(dir = %dir.display(), error = %e, "event not written");
        }
        let _ = self.tx.send(entry);
    }

    pub fn info(&self, vm: Option<&str>, message: impl Into<String>) {
        self.record(vm, Level::Info, message);
    }

    pub fn warn(&self, vm: Option<&str>, message: impl Into<String>) {
        self.record(vm, Level::Warn, message);
    }

    pub fn error(&self, vm: Option<&str>, message: impl Into<String>) {
        self.record(vm, Level::Error, message);
    }

    /// A VM's state changed.
    pub fn state(&self, vm: &str, state: VmState) {
        let what = match state {
            VmState::Stopped => "已停止",
            VmState::Starting => "启动中",
            VmState::Running => "运行中",
            VmState::Paused => "已暂停",
            VmState::ShuttingDown => "正在关机",
            VmState::Stopping => "正在停止",
            VmState::Lost => "失联",
        };
        self.info(Some(vm), format!("状态：{what}"));
    }

    /// The newest `limit` entries, oldest first; only `vm`'s when given.
    pub fn recent(&self, vm: Option<&str>, limit: usize) -> Vec<LogEntry> {
        let inner = self.inner.lock().unwrap();
        let mut out: Vec<LogEntry> = inner
            .entries
            .iter()
            .rev()
            .filter(|e| vm.is_none_or(|v| e.vm.as_deref() == Some(v)))
            .take(limit)
            .cloned()
            .collect();
        out.reverse();
        out
    }

    /// Every entry from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<LogEntry> {
        self.tx.subscribe()
    }
}

/// Appends `entry` to `dir/events.jsonl`, rotating it when full.
fn append(dir: &Path, entry: &LogEntry) -> std::io::Result<()> {
    let path = dir.join(EVENTS_FILE);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() >= EVENTS_MAX) {
        std::fs::rename(&path, dir.join("events.1.jsonl"))?;
    }
    std::fs::create_dir_all(dir)?;
    let mut line = serde_json::to_vec(entry).map_err(std::io::Error::other)?;
    line.push(b'\n');
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?
        .write_all(&line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_newest_and_filters() {
        let log = EventLog::default();
        for i in 0..CAPACITY + 5 {
            log.info(Some(if i % 2 == 0 { "a" } else { "b" }), format!("{i}"));
        }
        log.warn(None, "host");
        let all = log.recent(None, usize::MAX);
        assert_eq!(all.len(), CAPACITY);
        assert_eq!(all.last().unwrap().message, "host");
        assert_eq!(all.last().unwrap().seq, CAPACITY as u64 + 6);
        let a = log.recent(Some("a"), 3);
        assert_eq!(
            a.iter().map(|e| e.message.as_str()).collect::<Vec<_>>(),
            ["1000", "1002", "1004"]
        );
        assert!(a.windows(2).all(|w| w[0].seq < w[1].seq));
    }

    #[test]
    fn a_vms_entries_go_to_its_storage_directory() {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::default();
        log.info(Some("a"), "before");
        log.place("a", dir.path().to_owned());
        log.info(Some("a"), "one");
        log.info(Some("b"), "other");
        log.warn(None, "host");
        let text = std::fs::read_to_string(dir.path().join(EVENTS_FILE)).unwrap();
        let lines: Vec<LogEntry> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].message, "one");
        // Full: rotated.
        let f = std::fs::File::options()
            .append(true)
            .open(dir.path().join(EVENTS_FILE))
            .unwrap();
        f.set_len(EVENTS_MAX).unwrap();
        log.info(Some("a"), "two");
        assert!(dir.path().join("events.1.jsonl").exists());
        let text = std::fs::read_to_string(dir.path().join(EVENTS_FILE)).unwrap();
        assert_eq!(text.lines().count(), 1);
    }

    #[tokio::test]
    async fn new_entries_are_sent() {
        let log = EventLog::default();
        let mut rx = log.subscribe();
        log.state("win11", VmState::Running);
        let e = rx.recv().await.unwrap();
        assert_eq!(e.vm.as_deref(), Some("win11"));
        assert_eq!(e.message, "状态：运行中");
    }
}
