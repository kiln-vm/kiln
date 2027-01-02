//! Running a real VM through the daemon's API over its Unix socket: start,
//! events, power operations, USB errors, shutdown. Needs QEMU and a usable
//! `/dev/kvm`; skipped otherwise (KVM is not available on every CI runner).

mod common;

use std::path::Path;
use std::time::Duration;

use kiln_api::{StateChange, Stopped, UsbAttachRequest, VmState};
use kiln_client::{Client, Error, EventStream};
use kilnd::listener::{self, PeerListener};
use kilnd::policy::AccessPolicy;
use tokio::sync::oneshot;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(20);

fn usable_kvm() -> bool {
    let ok = Path::new("/usr/bin/qemu-system-x86_64").exists()
        && std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .is_ok();
    if !ok {
        assert!(
            std::env::var_os("KILN_REQUIRE_KVM").is_none(),
            "KILN_REQUIRE_KVM is set but QEMU or /dev/kvm is not usable"
        );
        eprintln!("skipped: QEMU or /dev/kvm is not usable here");
    }
    ok
}

/// A diskless BIOS guest: QEMU runs, the firmware finds nothing to boot.
/// It ignores the power button, so a shutdown ends forced.
const VM: &str = r#"
schema = 2
name = "api"

[guest]
os = "linux"

[cpu]
cores = 1
pin = "none"

[memory]
size = "128M"

[firmware]
type = "bios"

[display]
type = "none"
"#;

/// Starts a daemon whose files all live under `dir`.
fn start(dir: &Path) -> (Client, oneshot::Sender<()>) {
    let path = dir.join("kilnd.sock");
    let std_listener = listener::bind_socket(&path, 0o600, None).unwrap();
    let listener = PeerListener::new(
        std_listener,
        AccessPolicy {
            daemon_uid: nix::unistd::geteuid().as_raw(),
            group: None,
            allowed_uids: vec![],
        },
    )
    .unwrap();
    let mut daemon =
        kilnd::Daemon::with_config_dir(dir.join("etc")).with_layout(kilnd::machines::Layout {
            state: dir.join("state"),
            run: dir.join("run"),
        });
    daemon.plugins_dir = dir.join("plugins");
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(kilnd::serve_with(listener, daemon, async {
        let _ = rx.await;
    }));
    (Client::new(path), tx)
}

/// The next state of VM `api`, skipping other VMs.
async fn next(events: &mut EventStream) -> VmState {
    loop {
        let change: StateChange = timeout(WAIT, events.next())
            .await
            .expect("an event in time")
            .expect("the stream goes on")
            .unwrap();
        if change.vm == "api" {
            return change.state;
        }
    }
}

fn api_code(e: Error) -> (u16, String) {
    match e {
        Error::Api { status, body } => (status.as_u16(), body.code.to_string()),
        other => panic!("expected an API error, got {other}"),
    }
}

#[tokio::test]
async fn runs_a_vm_through_the_api() {
    if !usable_kvm() {
        return;
    }
    let dir = common::test_dir();
    let (client, stop_daemon) = start(dir.path());
    client.put_vm("api", VM).await.unwrap();
    assert_eq!(
        client.vm_status("api").await.unwrap().state,
        VmState::Stopped
    );
    assert_eq!(
        api_code(client.vm_status("nope").await.unwrap_err()),
        (404, "vm_not_found".into())
    );
    assert_eq!(
        api_code(client.pause_vm("api").await.unwrap_err()),
        (409, "vm_not_running".into())
    );

    let mut events = client.events().await.unwrap();
    let st = client.start_vm("api").await.unwrap();
    assert_eq!(st.state, VmState::Running);
    assert!(st.pid.is_some());
    assert_eq!(next(&mut events).await, VmState::Starting);
    assert_eq!(next(&mut events).await, VmState::Running);
    assert_eq!(
        api_code(client.start_vm("api").await.unwrap_err()),
        (409, "already_running".into())
    );
    let listed = client.list_vms().await.unwrap();
    assert_eq!(listed[0].state, VmState::Running);

    // A hand-made copy sorting before the original must never resolve
    // to its process or change its desired state.
    let copy = client
        .get_vm("api")
        .await
        .unwrap()
        .text
        .replace("name = \"api\"", "name = \"alias\"");
    let alias = dir.path().join("etc/vms/alias.toml");
    std::fs::write(&alias, copy).unwrap();
    assert_eq!(
        api_code(client.stop_vm("alias").await.unwrap_err()),
        (422, "invalid_config".into())
    );
    assert_eq!(client.vm_status("api").await.unwrap().pid, st.pid);
    std::fs::remove_file(alias).unwrap();

    // A new subscriber first hears about every VM that runs.
    let mut late = client.events().await.unwrap();
    assert_eq!(next(&mut late).await, VmState::Running);

    // A new identity is for the next start; this run keeps the one it has.
    let made = client.create_identity("api", None).await.unwrap();
    assert!(made.identity.current && !made.identity.running);
    let all = client.identities("api").await.unwrap().identities;
    let all: Vec<_> = all
        .iter()
        .map(|i| (i.number, i.current, i.running))
        .collect();
    assert_eq!(all, [(1, false, true), (2, true, false)]);
    let back = client.use_identity("api", 1).await.unwrap().identity;
    assert!(back.current && back.running);

    assert_eq!(client.pause_vm("api").await.unwrap().state, VmState::Paused);
    assert_eq!(next(&mut events).await, VmState::Paused);
    assert_eq!(
        client.resume_vm("api").await.unwrap().state,
        VmState::Running
    );
    assert_eq!(next(&mut events).await, VmState::Running);
    client.reset_vm("api").await.unwrap();

    // Pinning an unpinned VM changes the CPU the guest sees (its cache
    // description): that takes a restart.
    let cpu = nix::sched::sched_getaffinity(nix::unistd::Pid::from_raw(0))
        .map(|set| (0..1024).find(|&c| set.is_set(c).unwrap_or(false)).unwrap())
        .unwrap();
    let pin = kiln_api::AdjustRequest {
        changes: serde_json::from_value(serde_json::json!({"pin": cpu.to_string()})).unwrap(),
        save: true,
    };
    assert_eq!(
        api_code(client.adjust_vm("api", &pin).await.unwrap_err()),
        (409, "restart_needed".into())
    );
    let text = client.get_vm("api").await.unwrap().text;
    assert!(text.contains("pin = \"none\""), "{text}");
    // A lower priority while it runs, and saved.
    let nice = kiln_api::AdjustRequest {
        changes: serde_json::from_value(serde_json::json!({"vcpu_nice": 3})).unwrap(),
        save: true,
    };
    let r = client.adjust_vm("api", &nice).await.unwrap();
    assert_eq!(r.placement.nice, Some(3));
    assert!(r.saved);
    let text = client.get_vm("api").await.unwrap().text;
    assert!(text.contains("pin = \"none\""), "{text}");
    assert!(text.contains("vcpu_nice = 3"), "{text}");
    let bad = kiln_api::AdjustRequest {
        changes: serde_json::from_value(serde_json::json!({"vcpu_nice": 99})).unwrap(),
        save: false,
    };
    assert_eq!(
        api_code(client.adjust_vm("api", &bad).await.unwrap_err()),
        (422, "invalid_config".into())
    );

    // USB: the controller is there; asking for devices the host does not
    // have, or asking unclearly, is refused.
    assert!(client.usb_list("api").await.unwrap().is_empty());
    let missing = UsbAttachRequest {
        bus: Some(250),
        addr: Some(250),
        ..Default::default()
    };
    assert_eq!(
        api_code(client.usb_attach("api", &missing).await.unwrap_err()),
        (404, "usb_not_found".into())
    );
    let unclear = UsbAttachRequest {
        bus: Some(1),
        vendor: Some("1d6b".into()),
        ..Default::default()
    };
    assert_eq!(
        api_code(client.usb_attach("api", &unclear).await.unwrap_err()),
        (400, "bad_usb_request".into())
    );
    assert_eq!(
        api_code(client.usb_detach("api", "usb9").await.unwrap_err()),
        (404, "usb_not_found".into())
    );

    // No guest OS answers the power button: stopped after the timeout.
    let r = client.shutdown_vm("api", Some(1)).await.unwrap();
    assert_eq!(r.how, Stopped::Forced);
    assert_eq!(next(&mut events).await, VmState::ShuttingDown);
    assert_eq!(next(&mut events).await, VmState::Stopping);
    assert_eq!(next(&mut events).await, VmState::Stopped);
    assert_eq!(
        client.vm_status("api").await.unwrap().state,
        VmState::Stopped
    );

    // The event log has what happened, in order; the VM had no host
    // changes, so none are in effect.
    let log = client.log(Some("api"), 100).await.unwrap();
    let said: Vec<&str> = log.iter().map(|e| e.message.as_str()).collect();
    for want in [
        "状态：启动中",
        "状态：运行中",
        "状态：已暂停",
        "重启（复位）",
        "关机：按下电源键",
        "客户机在限定时间内没有关机，已强制停止。常见原因：还没开机完成或卡住了；或者客户机里电源按钮设成了「睡眠」或「不执行任何操作」（Windows 在 电源选项 → 选择电源按钮的功能 里改成「关机」）",
        "状态：已停止",
    ] {
        assert!(said.contains(&want), "{want} missing from {said:?}");
    }
    assert!(log.windows(2).all(|w| w[0].seq < w[1].seq));
    assert!(client.log(Some("other"), 100).await.unwrap().is_empty());
    assert_eq!(client.log(None, 2).await.unwrap().len(), 2);
    assert!(client.host_changes().await.unwrap().is_empty());
    let status = client.host_status().await.unwrap();
    assert!(status.memory_total_mib.is_some_and(|m| m > 0));
    assert!(
        status.qemu.as_deref().is_some_and(|q| q.contains("QEMU")),
        "{status:?}"
    );

    // Starting again works; then the daemon stops, and the event stream
    // ends instead of keeping it from exiting.
    client.start_vm("api").await.unwrap();
    client.stop_vm("api").await.unwrap();
    drop(stop_daemon);
    timeout(WAIT, async { while late.next().await.is_some() {} })
        .await
        .expect("the event stream ends when the daemon stops");
}

/// The acceptance check for takeover: the real `kilnd` binary is killed
/// (SIGKILL, no chance to clean up) while a VM runs; the VM keeps running,
/// and a new kilnd takes it over and can shut it down.
#[tokio::test]
async fn a_killed_kilnd_is_replaced_and_takes_over() {
    if !usable_kvm() {
        return;
    }
    let dir = common::test_dir();
    let socket = dir.path().join("kilnd.sock");
    let spawn = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_kilnd"))
            .arg("--socket")
            .arg(&socket)
            .args(["--socket-mode", "600"])
            .arg("--config-dir")
            .arg(dir.path().join("etc"))
            .arg("--plugins-dir")
            .arg(dir.path().join("plugins"))
            .arg("--state-dir")
            .arg(dir.path().join("state"))
            .arg("--run-dir")
            .arg(dir.path().join("run"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    };
    let client = Client::new(&socket);
    let up = async || {
        timeout(WAIT, async {
            while client.health().await.is_err() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("kilnd answers");
    };

    let mut first = spawn();
    up().await;
    client.put_vm("api", VM).await.unwrap();
    let pid = client.start_vm("api").await.unwrap().pid.unwrap();
    first.kill().unwrap();
    first.wait().unwrap();
    assert!(
        Path::new(&format!("/proc/{pid}")).exists(),
        "the VM outlives kilnd"
    );

    let mut second = spawn();
    up().await;
    let st = client.vm_status("api").await.unwrap();
    assert_eq!((st.state, st.pid), (VmState::Running, Some(pid)));
    let r = client.shutdown_vm("api", Some(1)).await.unwrap();
    assert_eq!(r.how, Stopped::Forced, "no guest OS answers the button");
    assert_eq!(
        client.vm_status("api").await.unwrap().state,
        VmState::Stopped
    );
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    assert!(!dir.path().join("run/vms/api/runtime.json").exists());

    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(second.id() as i32),
        nix::sys::signal::Signal::SIGTERM,
    )
    .unwrap();
    second.wait().unwrap();
}

#[tokio::test]
async fn the_remote_screen_is_piped_and_input_needs_the_config() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if !usable_kvm() {
        return;
    }
    let dir = common::test_dir();
    let (client, stop_daemon) = start(dir.path());
    let screen = VM
        .replace("name = \"api\"", "name = \"scr\"")
        .replace("type = \"none\"", "type = \"vnc\"");
    client.put_vm("scr", &screen).await.unwrap();
    client.put_vm("api", VM).await.unwrap();
    let up = |vm: &str, control: bool| {
        let path = format!(
            "/v1/vms/{vm}/vnc{}",
            if control { "?control=true" } else { "" }
        );
        let client = client.clone();
        async move { client.upgrade(&path, "kiln-vnc").await }
    };
    assert_eq!(
        api_code(up("scr", false).await.unwrap_err()),
        (409, "vm_not_running".into())
    );

    client.start_vm("scr").await.unwrap();
    client.start_vm("api").await.unwrap();
    assert_eq!(
        api_code(up("api", false).await.unwrap_err()),
        (409, "no_display".into())
    );
    assert_eq!(
        api_code(up("scr", true).await.unwrap_err()),
        (403, "input_disabled".into())
    );
    // Not an upgrade at all.
    let plain = client
        .get_json::<serde_json::Value>("/v1/vms/scr/vnc")
        .await
        .unwrap_err();
    assert_eq!(api_code(plain), (400, "upgrade_required".into()));

    // Watching: QEMU's greeting comes through, and the handshake works.
    let mut s = up("scr", false).await.unwrap();
    let mut version = [0u8; 12];
    timeout(WAIT, s.read_exact(&mut version))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&version, b"RFB 003.008\n");
    s.write_all(b"RFB 003.008\n").await.unwrap();
    let n = s.read_u8().await.unwrap();
    let mut types = vec![0u8; n as usize];
    s.read_exact(&mut types).await.unwrap();
    assert_eq!(types, [1]);

    // Allowed in the configuration: control is accepted, and logged.
    client
        .put_vm("scr", &format!("{screen}input = true\n"))
        .await
        .unwrap();
    let control = up("scr", true).await.unwrap();
    drop(control);
    let mut seen = false;
    for _ in 0..50 {
        let log: Vec<kiln_api::LogEntry> = client.get_json("/v1/log").await.unwrap();
        if log.iter().any(|e| e.message.contains("接管了键鼠")) {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(seen, "taking control is logged");

    for vm in ["scr", "api"] {
        client.stop_vm(vm).await.unwrap();
    }
    let _ = stop_daemon.send(());
}

#[tokio::test]
async fn a_non_root_daemon_refuses_host_changes_before_touching_anything() {
    if !usable_kvm() || nix::unistd::geteuid().is_root() {
        return;
    }
    let dir = common::test_dir();
    let (client, stop_daemon) = start(dir.path());
    let vm = VM
        .replace("name = \"api\"", "name = \"tuned\"")
        .replace("pin = \"none\"", "pin = \"exclusive\"\nperformance = true");
    client.put_vm("tuned", &vm).await.unwrap();
    let (status, code) = api_code(client.start_vm("tuned").await.unwrap_err());
    assert_eq!((status, code.as_str()), (422, "not_startable"));
    assert_eq!(
        client.vm_status("tuned").await.unwrap().state,
        VmState::Stopped
    );
    assert!(client.host_changes().await.unwrap().is_empty());
    let _ = stop_daemon.send(());
}
