//! kilnd's event log: what happened to VMs and the host since kilnd
//! started, for the web UI's event lists. It is kept in memory only (the
//! journal under /var/lib/kiln and kilnd's own log on stderr are the
//! durable records), the newest [`CAPACITY`] entries.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use kiln_api::{Level, LogEntry, VmState};
use tokio::sync::broadcast;

/// Entries kept.
pub const CAPACITY: usize = 1000;

#[derive(Debug)]
pub struct EventLog {
    inner: Mutex<Inner>,
    tx: broadcast::Sender<LogEntry>,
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
        }
    }
}

impl EventLog {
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
