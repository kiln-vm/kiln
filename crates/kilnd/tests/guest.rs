//! Boots and shuts down a real Linux guest from a plan built the way kilnd
//! builds it. Needs a Linux cloud image that prints a login prompt on the
//! first serial port and powers off on the ACPI power button, e.g. Debian's
//! `debian-13-nocloud-amd64.qcow2`. On first boot that image asks setup
//! questions on the serial console; the test presses Enter, which skips
//! each of them. Nothing is installed in the guest.
//!
//! ```text
//! KILN_TEST_IMAGE=~/.cache/kiln-test/debian-13-nocloud-amd64.qcow2 cargo test -p kilnd --test guest
//! ```
//!
//! The image is never written: the guest runs on a temporary overlay.
//! Skipped when `KILN_TEST_IMAGE` is not set.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kiln_plan::{Level, PlanContext};
use kilnd::machines::{Machines, State, Stopped};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::{Instant, sleep};

const BOOT: Duration = Duration::from_secs(240);
const SHUTDOWN: Duration = Duration::from_secs(120);

#[tokio::test]
async fn boots_and_shuts_down_a_linux_guest() {
    boot_and_shut_down("").await;
}

/// With `-no-shutdown` QEMU only pauses when the guest powers off; kilnd
/// must still end the VM and count it as a graceful shutdown.
#[tokio::test]
async fn shuts_down_even_with_no_shutdown() {
    boot_and_shut_down(r#", "-no-shutdown""#).await;
}

/// Boots the test image with these extra QEMU arguments (TOML array items,
/// each starting with a comma), then presses the power button.
async fn boot_and_shut_down(extra: &str) {
    let Some(image) = std::env::var_os("KILN_TEST_IMAGE") else {
        eprintln!("skipped: KILN_TEST_IMAGE is not set");
        return;
    };
    let dir = common::test_dir();
    let overlay = dir.path().join("disk.qcow2");
    let status = std::process::Command::new("qemu-img")
        .args(["create", "-q", "-f", "qcow2", "-F", "qcow2", "-b"])
        .arg(&image)
        .arg(&overlay)
        .status()
        .expect("run qemu-img");
    assert!(status.success());

    let serial = dir.path().join("serial.sock");
    let spec = kiln_spec::parse(&format!(
        r#"
schema = 1
name = "guest-test"
id = "6f1c2e0a-4b7d-4c1e-9a3f-2d5b8e7c1a90"

[guest]
os = "linux"

[cpu]
cores = 2

[memory]
size = "1G"

[[disk]]
path = "{}"

[qemu]
extra_args = ["-chardev", "socket,id=test-serial,path={},server=on,wait=off", "-serial", "chardev:test-serial"{}]
"#,
        overlay.display(),
        serial.display(),
        extra
    ))
    .unwrap();
    let ctx = PlanContext::default();
    let mut host = kiln_hostinfo::probe(Path::new("/"));
    host.images = kiln_hostinfo::probe_images(Path::new("/"), [overlay.to_str().unwrap()]);
    let plan = kiln_plan::plan(&spec, &host, &ctx);
    let errors: Vec<_> = plan
        .notes
        .iter()
        .filter(|n| n.level == Level::Error)
        .collect();
    assert!(plan.ok, "{errors:#?}");

    let machines = Arc::new(Machines::default().with_layout(kilnd::machines::Layout {
        state: dir.path().join("state"),
        run: dir.path().join("run"),
    }));
    let vm = machines.start(&plan).await.unwrap();
    let started = Instant::now();

    // The guest is up once it prints a login prompt on the serial port.
    // Until then, press Enter now and then to skip first-boot questions.
    let mut console = loop {
        match UnixStream::connect(&serial).await {
            Ok(s) => break s,
            Err(_) if started.elapsed() < BOOT => sleep(Duration::from_millis(100)).await,
            Err(e) => panic!("serial console: {e}"),
        }
    };
    let mut output = Vec::new();
    let mut buf = [0u8; 4096];
    let mut last_enter = Instant::now();
    loop {
        if String::from_utf8_lossy(&output).contains("login:") {
            break;
        }
        assert_eq!(
            vm.state(),
            State::Running,
            "the guest stopped while booting"
        );
        assert!(
            started.elapsed() < BOOT,
            "no login prompt after {BOOT:?}; serial output:\n{}",
            String::from_utf8_lossy(&output)
        );
        if let Ok(Ok(n)) =
            tokio::time::timeout(Duration::from_millis(500), console.read(&mut buf)).await
        {
            output.extend_from_slice(&buf[..n]);
        }
        if last_enter.elapsed() > Duration::from_secs(3) {
            console.write_all(b"\r").await.unwrap();
            last_enter = Instant::now();
        }
    }
    eprintln!("guest booted in {:?}", started.elapsed());

    // Keep reading the console, to show what the guest did with the power
    // button if it does not shut down.
    let after = Arc::new(std::sync::Mutex::new(Vec::new()));
    let reader = {
        let after = after.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = console.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                after.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        })
    };
    let asked = Instant::now();
    let how = vm.shutdown(SHUTDOWN).await.unwrap();
    reader.abort();
    let text = String::from_utf8_lossy(&after.lock().unwrap()).into_owned();
    assert_eq!(
        how,
        Stopped::Graceful,
        "the guest ignored the power button; serial output after pressing it:\n{}",
        &text[text.len().saturating_sub(3000)..]
    );
    eprintln!("guest shut down in {:?}", asked.elapsed());
    assert_eq!(machines.state(&vm.id), State::Stopped);
    // The guest paused at its shutdown (`-action shutdown=pause`); kilnd
    // ended QEMU and wrote down how the run ended.
    let dir = machines.layout().vm_state(&vm.id);
    let exit = loop {
        match kilnd::machines::last_exit(&dir) {
            Some(e) => break e,
            None if asked.elapsed() < SHUTDOWN + Duration::from_secs(5) => {
                sleep(Duration::from_millis(100)).await
            }
            None => panic!("no last-exit.json in {}", dir.display()),
        }
    };
    assert_eq!(exit.reason, kiln_api::ExitReason::UserShutdown, "{exit:?}");
}
