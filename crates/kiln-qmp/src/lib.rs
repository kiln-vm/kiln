//! Asynchronous client for the QEMU Machine Protocol (QMP).
//!
//! [`Qmp::connect`] opens the Unix socket QEMU listens on (`-qmp
//! unix:…,server=on,wait=off`), reads the greeting and leaves negotiation
//! mode. After that:
//!
//! - [`Qmp::execute`] sends a command and waits for its reply. Every
//!   command carries its own `id`, so commands may be sent from several
//!   tasks at once and replies are matched even when they arrive out of
//!   order.
//! - Asynchronous events (`STOP`, `RESUME`, `SHUTDOWN`, …) arrive on the
//!   [`Events`] receiver returned by `connect`.
//! - When the connection ends (QEMU exited, or closed the socket), every
//!   command still waiting fails at once with [`Error::Closed`] and the
//!   event receiver ends.
//!
//! QEMU serves one QMP client at a time on a socket. A second client is
//! accepted by the kernel but gets no greeting until the first one leaves,
//! so callers should put a timeout around `connect`. After the first client
//! leaves, a new one can connect: this is how kilnd takes over a running
//! VM after a restart.
//!
//! No timeouts are built in: wrap calls in `tokio::time::timeout` where a
//! bound is needed.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot};

/// Longest message accepted from QEMU. `query-qmp-schema`, the largest
/// reply, is well under 1 MiB.
pub const MAX_MESSAGE: u64 = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("QMP 连接出错：{0}")]
    Io(#[from] std::io::Error),
    /// The connection ended before the reply arrived.
    #[error("QMP 连接已断开")]
    Closed,
    /// QEMU sent something that is not QMP.
    #[error("QMP 协议错误：{0}")]
    Protocol(String),
    /// QEMU refused the command.
    #[error("QEMU 拒绝了命令 {command}：{desc}（{class}）")]
    Command {
        command: String,
        class: String,
        desc: String,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

/// QEMU's version, from the greeting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub micro: u32,
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.micro)
    }
}

/// An asynchronous event, e.g. `STOP` or `SHUTDOWN`.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub name: String,
    /// `{}` when the event carries no data.
    pub data: Value,
    /// When QEMU emitted it: seconds and microseconds since the epoch.
    pub timestamp: Option<(i64, i64)>,
}

/// Receives the events of one connection; ends when the connection does.
pub type Events = mpsc::UnboundedReceiver<Event>;

/// The guest's run state, from `query-status`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RunState {
    /// QEMU's run state, e.g. `prelaunch`, `running`, `paused`, `shutdown`.
    pub status: String,
    pub running: bool,
}

/// One property of a QOM object, from `qom-list`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct QomProperty {
    pub name: String,
    /// E.g. `child<usb-host>` for a device, `uint32` for a number.
    #[serde(rename = "type")]
    pub kind: String,
}

/// One IO thread and the host thread behind it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct IoThread {
    pub id: String,
    pub thread_id: i32,
}

/// One virtual CPU and the host thread that runs it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Vcpu {
    pub cpu_index: u32,
    pub thread_id: i32,
    pub qom_path: String,
}

type Pending = HashMap<u64, oneshot::Sender<Result<Value>>>;

/// A connected QMP client. Cheap to share: wrap it in an `Arc`.
#[derive(Debug)]
pub struct Qmp {
    writer: tokio::sync::Mutex<OwnedWriteHalf>,
    /// Commands waiting for their reply; `None` once the connection ended.
    pending: Arc<Mutex<Option<Pending>>>,
    next_id: AtomicU64,
    version: Version,
    reader: tokio::task::JoinHandle<()>,
}

impl Drop for Qmp {
    /// Closes both directions at once, so QEMU accepts the next client.
    fn drop(&mut self) {
        self.reader.abort();
    }
}

impl Qmp {
    /// Connects to the QMP socket at `path` and leaves negotiation mode.
    pub async fn connect(path: impl AsRef<Path>) -> Result<(Qmp, Events)> {
        let stream = UnixStream::connect(path).await?;
        let (read, writer) = stream.into_split();
        let mut reader = BufReader::new(read);

        let greeting = read_message(&mut reader).await?.ok_or(Error::Closed)?;
        let version = greeting
            .pointer("/QMP/version/qemu")
            .cloned()
            .and_then(|v| serde_json::from_value::<Version>(v).ok())
            .ok_or_else(|| Error::Protocol(format!("不是 QMP 问候消息：{greeting}")))?;

        let pending = Arc::new(Mutex::new(Some(Pending::new())));
        let (events_tx, events) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_loop(reader, pending.clone(), events_tx));

        let qmp = Qmp {
            writer: tokio::sync::Mutex::new(writer),
            pending,
            next_id: AtomicU64::new(1),
            version,
            reader,
        };
        qmp.execute("qmp_capabilities", None).await?;
        Ok((qmp, events))
    }

    /// Leaves the connection without touching QEMU, so another client can
    /// take over. Commands sent afterwards fail with [`Error::Closed`], and
    /// the event stream ends.
    pub async fn close(&self) {
        self.reader.abort();
        self.pending.lock().unwrap().take();
        let _ = self.writer.lock().await.shutdown().await;
    }

    pub fn version(&self) -> Version {
        self.version
    }

    /// Sends `command` with `arguments` (an object, or `None`) and returns
    /// the `return` value of the reply.
    pub async fn execute(&self, command: &str, arguments: Option<Value>) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match self.pending.lock().unwrap().as_mut() {
            Some(pending) => pending.insert(id, tx),
            None => return Err(Error::Closed),
        };

        let mut msg = json!({ "execute": command, "id": id });
        if let Some(arguments) = arguments {
            msg["arguments"] = arguments;
        }
        let mut line = serde_json::to_vec(&msg).expect("JSON values serialize");
        line.push(b'\n');
        let sent = self.writer.lock().await.write_all(&line).await;
        if let Err(e) = sent {
            if let Some(pending) = self.pending.lock().unwrap().as_mut() {
                pending.remove(&id);
            }
            return Err(e.into());
        }

        match rx.await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(Error::Command { class, desc, .. })) => Err(Error::Command {
                command: command.to_owned(),
                class,
                desc,
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(Error::Closed),
        }
    }

    /// The guest's run state.
    pub async fn query_status(&self) -> Result<RunState> {
        let v = self.execute("query-status", None).await?;
        parse(v, "query-status")
    }

    /// The virtual CPUs and their host threads, in CPU index order.
    pub async fn vcpus(&self) -> Result<Vec<Vcpu>> {
        let v = self.execute("query-cpus-fast", None).await?;
        let mut cpus: Vec<Vcpu> = parse(v, "query-cpus-fast")?;
        cpus.sort_by_key(|c| c.cpu_index);
        Ok(cpus)
    }

    /// The IO threads (`-object iothread`), by ID.
    /// KVM's counters for each vCPU (`query-stats`), keyed by the vCPU's
    /// QOM path. Only plain counters among `names` are kept.
    pub async fn vcpu_stats(
        &self,
        names: &[&str],
    ) -> Result<HashMap<String, HashMap<String, u64>>> {
        let reply = self
            .execute(
                "query-stats",
                Some(serde_json::json!({
                    "target": "vcpu",
                    "providers": [{ "provider": "kvm", "names": names }],
                })),
            )
            .await?;
        let mut out = HashMap::new();
        for item in reply.as_array().into_iter().flatten() {
            let Some(path) = item.get("qom-path").and_then(Value::as_str) else {
                continue;
            };
            let counters = item
                .get("stats")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|s| {
                    Some((
                        s.get("name")?.as_str()?.to_string(),
                        s.get("value")?.as_u64()?,
                    ))
                })
                .collect();
            out.insert(path.to_string(), counters);
        }
        Ok(out)
    }

    pub async fn iothreads(&self) -> Result<Vec<IoThread>> {
        let v = self.execute("query-iothreads", None).await?;
        let mut threads: Vec<IoThread> = parse(v, "query-iothreads")?;
        threads.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(threads)
    }

    /// Starts or resumes the guest.
    pub async fn cont(&self) -> Result<()> {
        self.execute("cont", None).await.map(drop)
    }

    /// Pauses the guest.
    pub async fn stop(&self) -> Result<()> {
        self.execute("stop", None).await.map(drop)
    }

    /// Presses the ACPI power button; the guest decides what to do.
    pub async fn system_powerdown(&self) -> Result<()> {
        self.execute("system_powerdown", None).await.map(drop)
    }

    /// Resets the guest, like a hardware reset button.
    pub async fn system_reset(&self) -> Result<()> {
        self.execute("system_reset", None).await.map(drop)
    }

    /// Makes QEMU exit at once, without asking the guest. QEMU may close
    /// the connection before or after replying; both count as success.
    pub async fn quit(&self) -> Result<()> {
        match self.execute("quit", None).await {
            Ok(_) | Err(Error::Closed) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Adds a device; `arguments` holds `driver`, `id` and the driver's
    /// properties, as for `-device`.
    pub async fn device_add(&self, arguments: Value) -> Result<()> {
        self.execute("device_add", Some(arguments)).await.map(drop)
    }

    /// The properties of the QOM object at `path`, e.g. the devices with
    /// an ID under `/machine/peripheral`.
    pub async fn qom_list(&self, path: &str) -> Result<Vec<QomProperty>> {
        let v = self
            .execute("qom-list", Some(json!({ "path": path })))
            .await?;
        parse(v, "qom-list")
    }

    /// The value of `property` of the QOM object at `path`.
    pub async fn qom_get(&self, path: &str, property: &str) -> Result<Value> {
        self.execute(
            "qom-get",
            Some(json!({ "path": path, "property": property })),
        )
        .await
    }

    /// Asks the guest to release device `id`. The device is gone once the
    /// `DEVICE_DELETED` event for it arrives.
    pub async fn device_del(&self, id: &str) -> Result<()> {
        self.execute("device_del", Some(json!({ "id": id })))
            .await
            .map(drop)
    }
}

fn parse<T: serde::de::DeserializeOwned>(v: Value, command: &str) -> Result<T> {
    serde_json::from_value(v).map_err(|e| Error::Protocol(format!("{command} 的回复无法解析：{e}")))
}

/// Reads one newline-terminated JSON message; `None` at end of stream.
async fn read_message(reader: &mut BufReader<OwnedReadHalf>) -> Result<Option<Value>> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = reader
            .take(MAX_MESSAGE)
            .read_until(b'\n', &mut line)
            .await?;
        if n == 0 {
            return Ok(None);
        }
        if line.last() != Some(&b'\n') {
            return Err(if n as u64 == MAX_MESSAGE {
                Error::Protocol("消息超过 16 MiB".into())
            } else {
                Error::Closed
            });
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        return serde_json::from_slice(&line)
            .map(Some)
            .map_err(|e| Error::Protocol(format!("不是 JSON：{e}")));
    }
}

/// Routes replies to their commands and events to the event channel until
/// the connection ends, then fails every command still waiting.
async fn read_loop(
    mut reader: BufReader<OwnedReadHalf>,
    pending: Arc<Mutex<Option<Pending>>>,
    events: mpsc::UnboundedSender<Event>,
) {
    while let Ok(Some(msg)) = read_message(&mut reader).await {
        if let Some(name) = msg.get("event").and_then(Value::as_str) {
            let timestamp = msg.get("timestamp").and_then(|t| {
                Some((
                    t.get("seconds")?.as_i64()?,
                    t.get("microseconds")?.as_i64()?,
                ))
            });
            let _ = events.send(Event {
                name: name.to_owned(),
                data: msg.get("data").cloned().unwrap_or_else(|| json!({})),
                timestamp,
            });
            continue;
        }
        // Replies without a known id answer nothing we sent; drop them.
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            continue;
        };
        let Some(tx) = pending.lock().unwrap().as_mut().and_then(|p| p.remove(&id)) else {
            continue;
        };
        let result = if let Some(value) = msg.get("return") {
            Ok(value.clone())
        } else if let Some(err) = msg.get("error") {
            let field = |k| err.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
            Err(Error::Command {
                command: String::new(),
                class: field("class"),
                desc: field("desc"),
            })
        } else {
            Err(Error::Protocol(format!(
                "回复里既没有 return 也没有 error：{msg}"
            )))
        };
        let _ = tx.send(result);
    }
    // Dropping the senders wakes every waiting command with `Closed`.
    pending.lock().unwrap().take();
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    const GREETING: &str = r#"{"QMP": {"version": {"qemu": {"micro": 4, "minor": 1, "major": 11}, "package": ""}, "capabilities": []}}"#;

    /// A fake QEMU: sends the greeting, answers `qmp_capabilities`, then
    /// hands the connection to `script`.
    async fn fake<F, Fut>(script: F) -> (tempfile::TempDir, std::path::PathBuf)
    where
        F: FnOnce(BufReader<OwnedReadHalf>, OwnedWriteHalf) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send,
    {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("qmp.sock");
        let listener = UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (r, mut w) = stream.into_split();
            let mut r = BufReader::new(r);
            w.write_all(format!("{GREETING}\r\n").as_bytes())
                .await
                .unwrap();
            let caps = read_message(&mut r).await.unwrap().unwrap();
            assert_eq!(caps["execute"], "qmp_capabilities");
            w.write_all(format!("{{\"return\": {{}}, \"id\": {}}}\r\n", caps["id"]).as_bytes())
                .await
                .unwrap();
            script(r, w).await;
        });
        (dir, path)
    }

    #[tokio::test]
    async fn matches_replies_out_of_order_and_delivers_events() {
        let (_dir, path) = fake(|mut r, mut w| async move {
            let a = read_message(&mut r).await.unwrap().unwrap();
            let b = read_message(&mut r).await.unwrap().unwrap();
            let event = r#"{"event": "STOP", "timestamp": {"seconds": 5, "microseconds": 7}}"#;
            let replies = format!(
                "{event}\n{{\"return\": \"second\", \"id\": {}}}\n{{\"error\": {{\"class\": \"GenericError\", \"desc\": \"no\"}}, \"id\": {}}}\n",
                b["id"], a["id"]
            );
            w.write_all(replies.as_bytes()).await.unwrap();
            // Keep the connection open until the client is done.
            let _ = read_message(&mut r).await;
        })
        .await;

        let (qmp, mut events) = Qmp::connect(&path).await.unwrap();
        assert_eq!(qmp.version().to_string(), "11.1.4");
        let (a, b) = tokio::join!(qmp.execute("first", None), qmp.execute("second", None));
        assert_eq!(b.unwrap(), json!("second"));
        match a {
            Err(Error::Command {
                command,
                class,
                desc,
            }) => assert_eq!(
                (&*command, &*class, &*desc),
                ("first", "GenericError", "no")
            ),
            other => panic!("{other:?}"),
        }
        let stop = events.recv().await.unwrap();
        assert_eq!(stop.name, "STOP");
        assert_eq!(stop.data, json!({}));
        assert_eq!(stop.timestamp, Some((5, 7)));
    }

    #[tokio::test]
    async fn closing_fails_waiting_commands_and_ends_events() {
        let (_dir, path) = fake(|mut r, w| async move {
            let _ = read_message(&mut r).await;
            drop(w);
        })
        .await;
        let (qmp, mut events) = Qmp::connect(&path).await.unwrap();
        assert!(matches!(
            qmp.execute("cont", None).await,
            Err(Error::Closed)
        ));
        assert!(events.recv().await.is_none());
        assert!(matches!(
            qmp.execute("cont", None).await,
            Err(Error::Closed)
        ));
        // `quit` counts a closed connection as success.
        qmp.quit().await.unwrap();
    }

    #[tokio::test]
    async fn rejects_a_peer_that_is_not_qmp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("qmp.sock");
        let listener = UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            s.write_all(b"{\"hello\": 1}\n").await.unwrap();
        });
        let err = Qmp::connect(&path).await.unwrap_err();
        assert!(matches!(err, Error::Protocol(_)), "{err}");
    }
}
