//! Talks to a real QEMU. Skipped when QEMU is not installed, unless
//! `KILN_REQUIRE_QEMU` is set (as in CI).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use kiln_qmp::{Error, Events, Qmp};
use serde_json::json;
use tokio::process::{Child, Command};
use tokio::time::timeout;

const QEMU: &str = "/usr/bin/qemu-system-x86_64";
const WAIT: Duration = Duration::from_secs(20);

fn have_qemu() -> bool {
    if Path::new(QEMU).exists() {
        return true;
    }
    assert!(
        std::env::var_os("KILN_REQUIRE_QEMU").is_none(),
        "KILN_REQUIRE_QEMU is set but {QEMU} is missing"
    );
    eprintln!("skipped: {QEMU} is not installed");
    false
}

/// Starts a paused, diskless VM with two vCPUs and a QMP socket.
fn start(dir: &Path) -> (Child, PathBuf) {
    let sock = dir.join("qmp.sock");
    let child = Command::new(QEMU)
        .args(["-machine", "q35,accel=tcg", "-smp", "2", "-m", "64"])
        .args(["-nodefaults", "-no-user-config", "-display", "none", "-S"])
        .arg("-qmp")
        .arg(format!("unix:{},server=on,wait=off", sock.display()))
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("start QEMU");
    (child, sock)
}

async fn connect(sock: &Path) -> (Qmp, Events) {
    timeout(WAIT, async {
        loop {
            match Qmp::connect(sock).await {
                Ok(c) => return c,
                // The socket appears shortly after QEMU starts.
                Err(Error::Io(_)) => tokio::time::sleep(Duration::from_millis(20)).await,
                Err(e) => panic!("{e}"),
            }
        }
    })
    .await
    .expect("QMP socket did not come up")
}

async fn event(events: &mut Events, name: &str) -> kiln_qmp::Event {
    timeout(WAIT, async {
        loop {
            let e = events.recv().await.expect("connection ended");
            if e.name == name {
                return e;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {name} event"))
}

#[tokio::test]
async fn controls_a_real_qemu() {
    if !have_qemu() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (mut child, sock) = start(dir.path());
    let (qmp, mut events) = connect(&sock).await;
    assert!(qmp.version().major >= 8, "{}", qmp.version());

    // Started with -S: not running yet.
    let state = qmp.query_status().await.unwrap();
    assert_eq!((state.status.as_str(), state.running), ("prelaunch", false));

    // Each vCPU runs on its own host thread, which kilnd will pin.
    let vcpus = qmp.vcpus().await.unwrap();
    assert_eq!(
        vcpus.iter().map(|c| c.cpu_index).collect::<Vec<_>>(),
        [0, 1]
    );
    assert!(vcpus.iter().all(|c| c.thread_id > 0));

    qmp.cont().await.unwrap();
    event(&mut events, "RESUME").await;
    assert!(qmp.query_status().await.unwrap().running);

    qmp.stop().await.unwrap();
    event(&mut events, "STOP").await;
    qmp.cont().await.unwrap();

    qmp.system_reset().await.unwrap();
    let reset = event(&mut events, "RESET").await;
    assert_eq!(reset.data["guest"], json!(false));

    // A refused command names itself and QEMU's reason.
    let err = qmp
        .device_add(json!({ "driver": "no-such-device", "id": "x" }))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::Command { command, .. } if command == "device_add"),
        "{err}"
    );

    qmp.quit().await.unwrap();
    // The event stream ends when QEMU closes the connection.
    timeout(WAIT, async { while events.recv().await.is_some() {} })
        .await
        .expect("events did not end after quit");
    let status = timeout(WAIT, child.wait()).await.unwrap().unwrap();
    assert!(status.success(), "{status}");
}

/// After one client leaves, the next can connect: kilnd relies on this to
/// take over running VMs after a restart. While the first is connected, the
/// second gets no greeting.
#[tokio::test]
async fn a_new_client_can_take_over() {
    if !have_qemu() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (mut child, sock) = start(dir.path());
    let (first, _events) = connect(&sock).await;
    first.cont().await.unwrap();

    let waiting = timeout(Duration::from_millis(500), Qmp::connect(&sock)).await;
    assert!(waiting.is_err(), "a second client got a greeting");

    drop(first);
    let (second, mut second_events) = connect(&sock).await;
    assert!(second.query_status().await.unwrap().running);

    // Closing without dropping (the client is still shared) also lets the
    // next one in, ends the event stream, and leaves the guest running.
    second.close().await;
    assert!(matches!(
        second.query_status().await,
        Err(kiln_qmp::Error::Closed)
    ));
    assert!(timeout(WAIT, second_events.recv()).await.unwrap().is_none());
    let (third, _) = connect(&sock).await;
    assert!(third.query_status().await.unwrap().running);
    third.quit().await.unwrap();
    timeout(WAIT, child.wait()).await.unwrap().unwrap();
}
