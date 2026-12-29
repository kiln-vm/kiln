//! Starting and stopping real QEMU processes, without a guest OS. Skipped
//! when QEMU is not installed, unless `KILN_REQUIRE_QEMU` is set (as in CI).

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kiln_plan::{
    Arg, Helper, HostChange, HostChangeEntry, Level, Note, Opts, PLAN_VERSION, PinMode, Placement,
    Plan, QemuCommand, QemuEnv, ResolvedIdentity, Resource,
};
use kiln_spec::CpuList;
use kilnd::machines::{
    AdjustError, ExitReason, HostChanges, Layout, Machines, StartError, State, StateChange,
    Stopped, UsbError, UsbTarget,
};
use tokio::sync::broadcast;
use tokio::time::timeout;

const QEMU: &str = "/usr/bin/qemu-system-x86_64";
const SWTPM: &str = "/usr/bin/swtpm";
const WAIT: Duration = Duration::from_secs(20);

/// The ID tests give VM `name`.
fn id_for(name: &str) -> kiln_spec::VmId {
    let mut b = [0u8; 16];
    for (i, c) in name.bytes().enumerate() {
        b[i % 16] ^= c.wrapping_add(i as u8);
    }
    kiln_spec::VmId::from_random(b)
}

/// The VM of each ID, for [`Machines::recover`].
fn names(vms: &[&str]) -> std::collections::BTreeMap<kiln_spec::VmId, String> {
    vms.iter().map(|n| (id_for(n), n.to_string())).collect()
}

/// VM `vm`'s instance directory.
fn instance(dir: &Path, vm: &str) -> std::path::PathBuf {
    layout(dir).instances().join(id_for(vm).as_str())
}

fn rid(id: &str) -> kiln_plan::ResourceId {
    kiln_plan::ResourceId::new(id).unwrap()
}

fn have(tool: &str) -> bool {
    if Path::new(tool).exists() {
        return true;
    }
    assert!(
        std::env::var_os("KILN_REQUIRE_QEMU").is_none(),
        "KILN_REQUIRE_QEMU is set but {tool} is missing"
    );
    eprintln!("skipped: {tool} is not installed");
    false
}

/// CPUs this test may use.
fn allowed_cpus() -> Vec<u32> {
    let set = nix::sched::sched_getaffinity(nix::unistd::Pid::from_raw(0)).unwrap();
    (0..nix::sched::CpuSet::count() as u32)
        .filter(|&c| set.is_set(c as usize).unwrap())
        .collect()
}

/// Where VMs started in `dir` keep their files.
fn layout(dir: &Path) -> Layout {
    Layout {
        state: dir.join("state"),
        run: dir.join("run"),
    }
}

/// One kilnd's VMs, with their files in `dir`.
fn machines(dir: &Path) -> Arc<Machines> {
    Arc::new(
        Machines::with_host_changes(HostChanges::new(
            kiln_exec::Host::system(),
            dir.join("state/journal"),
        ))
        .with_layout(layout(dir)),
    )
}

/// A diskless two-vCPU VM: QEMU runs, but there is no guest OS.
fn plan() -> Plan {
    // Different CPUs for each vCPU and the emulator, where there are enough.
    let cpus = allowed_cpus();
    let pick = |i: usize| cpus[i.min(cpus.len() - 1)];
    let args = vec![
        Arg::new(
            "machine",
            "-machine",
            Some(Opts::head("q35").kv("accel", "tcg")),
        ),
        Arg::new("smp", "-smp", Some(Opts::head("2"))),
        Arg::new(
            "object:kiln-io-disk0",
            "-object",
            Some(Opts::head("iothread").kv("id", "kiln-io-disk0")),
        ),
        Arg::new("m", "-m", Some(Opts::head("64"))),
        Arg::new(
            "kiln-xhci",
            "-device",
            Some(Opts::head("qemu-xhci").kv("id", "kiln-xhci")),
        ),
        Arg::new("nodefaults", "-nodefaults", None),
        Arg::new("display", "-display", Some(Opts::head("none"))),
        Arg::new("S", "-S", None),
        Arg::new(
            "qmp",
            "-qmp",
            Some(
                Opts::head_ref(rid("socket:qmp"))
                    .kv("server", "on")
                    .kv("wait", "off"),
            ),
        ),
    ];
    Plan {
        plan_version: PLAN_VERSION,
        vm: "test".into(),
        vm_id: Some(id_for("test")),
        ok: true,
        resources: vec![Resource::Socket {
            id: rid("socket:qmp"),
            uri: true,
        }],
        qemu: QemuCommand {
            binary: QEMU.into(),
            args,
            env: QemuEnv::default(),
            qmp: rid("socket:qmp"),
            vnc: None,
        },
        helpers: Vec::new(),
        host_changes: Vec::new(),
        placement: Placement {
            mode: PinMode::Manual,
            vcpus: vec![pick(0), pick(1)],
            emulator: Some(CpuList::new([pick(2)])),
            held: Some(CpuList::new([pick(0), pick(1)])),
            iothreads: Some(CpuList::new([pick(3)])),
            ..Placement::default()
        },
        identity: ResolvedIdentity::default(),
        plugins: Vec::new(),
        notes: Vec::new(),
    }
}

/// `Cpus_allowed_list` of a thread.
fn affinity(pid: i32, tid: i32) -> String {
    let status = std::fs::read_to_string(format!("/proc/{pid}/task/{tid}/status")).unwrap();
    status
        .lines()
        .find_map(|l| l.strip_prefix("Cpus_allowed_list:"))
        .unwrap()
        .trim()
        .to_owned()
}

async fn next(rx: &mut broadcast::Receiver<StateChange>) -> State {
    timeout(WAIT, rx.recv())
        .await
        .expect("no state change")
        .unwrap()
        .state
}

#[tokio::test]
async fn starts_pins_pauses_and_stops() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let mut plan = plan();
    plan.qemu.env.tz = Some("Asia/Shanghai".into());
    let machines = machines(dir.path());
    let mut changes = machines.subscribe();

    let vm = machines.start(&plan).await.unwrap();
    assert_eq!(next(&mut changes).await, State::Starting);
    assert_eq!(next(&mut changes).await, State::Running);
    assert_eq!(machines.state(&id_for("test")), State::Running);

    // QEMU runs in the plan's time zone, which a localtime RTC follows.
    let environ = std::fs::read(format!("/proc/{}/environ", vm.pid)).unwrap();
    assert!(
        environ.split(|b| *b == 0).any(|v| v == b"TZ=Asia/Shanghai"),
        "TZ not set"
    );

    // Each vCPU thread runs on its own CPU; QEMU's other threads on the
    // emulator CPUs.
    for (vcpu, host) in vm.vcpus().await.unwrap().iter().zip(&plan.placement.vcpus) {
        assert_eq!(affinity(vm.pid, vcpu.thread_id), host.to_string());
    }
    let emulator = plan.placement.emulator.as_ref().unwrap().to_string();
    assert_eq!(affinity(vm.pid, vm.pid), emulator);
    // The IO thread on its own CPUs.
    let io = vm.iothreads().await.unwrap();
    assert_eq!(io.len(), 1);
    assert_eq!(
        affinity(vm.pid, io[0].thread_id),
        plan.placement.iothreads.as_ref().unwrap().to_string()
    );

    vm.pause().await.unwrap();
    assert_eq!(next(&mut changes).await, State::Paused);
    vm.resume().await.unwrap();
    assert_eq!(next(&mut changes).await, State::Running);
    vm.reset().await.unwrap();

    // Starting it again while it runs is refused.
    let err = machines.start(&plan).await.unwrap_err().to_string();
    assert!(err.contains("已经在运行"), "{err}");

    assert_eq!(vm.force_stop().await.unwrap(), Stopped::Forced);
    assert_eq!(next(&mut changes).await, State::Stopping);
    assert_eq!(next(&mut changes).await, State::Stopped);
    assert_eq!(machines.state(&id_for("test")), State::Stopped);
    assert!(machines.get(&id_for("test")).is_none());
    assert!(!Path::new(&format!("/proc/{}", vm.pid)).exists());

    // A stopped VM can start again.
    let again = machines.start(&plan).await.unwrap();
    again.force_stop().await.unwrap();
}

#[tokio::test]
async fn shutdown_without_a_guest_is_forced_after_the_grace_period() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let machines = machines(dir.path());
    let vm = machines.start(&plan()).await.unwrap();
    let mut changes = machines.subscribe();
    // No OS answers the power button.
    let how = vm.shutdown(Duration::from_secs(1)).await.unwrap();
    assert_eq!(how, Stopped::Forced);
    assert_eq!(next(&mut changes).await, State::ShuttingDown);
    assert_eq!(next(&mut changes).await, State::Stopping);
    assert_eq!(next(&mut changes).await, State::Stopped);
}

#[tokio::test]
async fn refuses_plans_it_cannot_start_and_leaves_nothing_behind() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let machines = machines(dir.path());

    let mut bad = plan();
    bad.ok = false;
    bad.notes.push(Note {
        level: Level::Error,
        code: "x".into(),
        message: "磁盘不存在".into(),
        source: "kiln".into(),
    });
    let err = machines.start(&bad).await.unwrap_err().to_string();
    assert!(err.contains("磁盘不存在"), "{err}");

    // QEMU rejects an option: its own message is in the error.
    let mut broken = plan();
    broken
        .qemu
        .args
        .push(Arg::new("x", "-device", Some(Opts::head("no-such-device"))));
    let err = machines.start(&broken).await.unwrap_err().to_string();
    assert!(
        err.contains("QEMU 退出了") && err.contains("no-such-device"),
        "{err}"
    );

    assert!(machines.list().is_empty());
    assert_eq!(machines.state(&id_for("test")), State::Stopped);
}

#[tokio::test]
async fn starts_swtpm_first_and_it_ends_with_qemu() {
    if !have(QEMU) || !have(SWTPM) {
        return;
    }
    let dir = common::test_dir();
    let mut plan = plan();
    let sock = with_swtpm(dir.path(), &mut plan);

    let machines = machines(dir.path());
    let vm = machines.start(&plan).await.unwrap();
    let swtpm_running = || swtpm_running(&sock);
    assert!(swtpm_running());
    vm.force_stop().await.unwrap();
    assert!(!swtpm_running(), "swtpm is still running after QEMU exited");
}

/// Two VMs may not hold the same CPUs, even when both plans were made
/// before either started; a shared VM moves off the CPUs an exclusive VM
/// takes, and back when it stops.
#[tokio::test]
async fn held_cpus_do_not_clash_and_shared_vms_make_room() {
    if !have(QEMU) {
        return;
    }
    let cpus = allowed_cpus();
    if cpus.len() < 4 {
        eprintln!("skipped: needs 4 CPUs");
        return;
    }
    let dir = common::test_dir();
    let machines = machines(dir.path());

    let mut first = plan();
    first.vm = "a".into();
    first.vm_id = Some(id_for("a"));
    let a = machines.start(&first).await.unwrap();
    assert_eq!(
        machines.held()[&id_for("a")].1,
        CpuList::new([cpus[0], cpus[1]])
    );

    let mut second = plan();
    second.vm = "b".into();
    second.vm_id = Some(id_for("b"));
    let err = machines.start(&second).await.unwrap_err().to_string();
    assert!(err.contains("冲突") && err.contains('a'), "{err}");

    // A shared VM floats on every online CPU except the reserved and held
    // ones.
    let mut shared = plan();
    shared.vm = "s".into();
    shared.vm_id = Some(id_for("s"));
    shared.placement = Placement {
        mode: PinMode::Shared,
        pool: Some(CpuList::new(cpus[2..].iter().copied())),
        ..Placement::default()
    };
    let s = machines.start(&shared).await.unwrap();
    // sysfs includes CPUs outside the test process's cgroup.
    let available = CpuList::new(cpus.iter().copied());
    let pool_of = |pid: i32| affinity(pid, pid);
    let without = |held: &[u32]| {
        CpuList::new(
            available
                .cpus()
                .iter()
                .copied()
                .filter(|c| !held.contains(c)),
        )
        .to_string()
    };
    assert_eq!(pool_of(s.pid), without(&[cpus[0], cpus[1]]));

    // When `a` stops, the shared VM gets its CPUs back.
    a.force_stop().await.unwrap();
    assert_eq!(pool_of(s.pid), available.to_string());
    s.force_stop().await.unwrap();
}

/// Adds swtpm to `plan`, as the planner does for a TPM; returns its
/// socket when the VM runs with its files in `dir`.
fn with_swtpm(dir: &Path, plan: &mut Plan) -> String {
    plan.resources.extend([
        Resource::StateDir {
            id: rid("state:tpm"),
            name: "tpm".into(),
        },
        Resource::Socket {
            id: rid("socket:swtpm"),
            uri: false,
        },
    ]);
    plan.helpers.push(Helper {
        name: "swtpm".into(),
        binary: SWTPM.into(),
        args: vec![
            Opts::head("socket"),
            Opts::head("--tpm2"),
            Opts::head("--tpmstate"),
            Opts::empty()
                .kv_ref("dir", rid("state:tpm"))
                .kv("mode", "0600"),
            Opts::head("--ctrl"),
            Opts::empty()
                .kv("type", "unixio")
                .kv_ref("path", rid("socket:swtpm"))
                .kv("mode", "0600"),
            Opts::head("--terminate"),
        ],
        ready: Some(rid("socket:swtpm")),
    });
    let sock = instance(dir, &plan.vm)
        .join("qemu/socket:swtpm.sock")
        .display()
        .to_string();
    plan.qemu.args.extend([
        Arg::new(
            "chardev:kiln-tpm",
            "-chardev",
            Some(
                Opts::head("socket")
                    .kv("id", "kiln-tpm")
                    .kv_ref("path", rid("socket:swtpm")),
            ),
        ),
        Arg::new(
            "tpmdev:kiln-tpm0",
            "-tpmdev",
            Some(
                Opts::head("emulator")
                    .kv("id", "kiln-tpm0")
                    .kv("chardev", "kiln-tpm"),
            ),
        ),
        Arg::new(
            "kiln-tpm-crb",
            "-device",
            Some(Opts::head("tpm-crb").kv("tpmdev", "kiln-tpm0")),
        ),
    ]);
    sock
}

/// Whether the swtpm serving `sock` runs.
fn swtpm_running(sock: &str) -> bool {
    std::fs::read_dir("/proc").unwrap().any(|e| {
        let p = e.unwrap().path().join("cmdline");
        std::fs::read(p)
            .is_ok_and(|c| String::from_utf8_lossy(&c).contains(&format!("path={sock}")))
    })
}

/// kilnd lets go of a running VM, as when it exits or is restarted, and a
/// new one takes it over: the same QEMU, swtpm still watched, events and
/// power operations working, and stopping it ends both processes.
#[tokio::test]
async fn a_new_kilnd_takes_over_running_vms() {
    if !have(QEMU) || !have(SWTPM) {
        return;
    }
    let dir = common::test_dir();
    let mut plan = plan();
    let sock = with_swtpm(dir.path(), &mut plan);
    let record = instance(dir.path(), "test").join("runtime.json");

    let first = machines(dir.path());
    let vm = first.start(&plan).await.unwrap();
    let pid = vm.pid;
    assert!(record.exists());
    first.release().await;
    drop(vm);
    assert!(first.get(&id_for("test")).is_none());
    assert!(
        Path::new(&format!("/proc/{pid}")).exists(),
        "QEMU keeps running"
    );
    assert!(swtpm_running(&sock));

    let second = machines(dir.path());
    let mut changes = second.subscribe();
    let found = second
        .recover(&names(&["test", "a", "b", "garbled", "silent"]))
        .await;
    assert_eq!(found, vec![("test".to_string(), Ok(State::Running))]);
    assert_eq!(next(&mut changes).await, State::Running);
    let vm = second.get(&id_for("test")).unwrap();
    assert_eq!(vm.pid, pid);
    assert_eq!(vm.vcpus().await.unwrap().len(), 2);
    assert_eq!(
        second.held()[&id_for("test")].1,
        plan.placement.held.clone().unwrap()
    );

    vm.pause().await.unwrap();
    assert_eq!(next(&mut changes).await, State::Paused);
    vm.resume().await.unwrap();
    assert_eq!(next(&mut changes).await, State::Running);

    // Exit is noticed through the pidfd, though QEMU is not our child any
    // more as far as the new Machines knows.
    assert_eq!(vm.force_stop().await.unwrap(), Stopped::Forced);
    assert_eq!(second.state(&id_for("test")), State::Stopped);
    assert!(!record.exists(), "the record goes with the VM");
    assert!(!swtpm_running(&sock));
}

/// Break only the control connection, leaving a real QEMU and its
/// original listening socket intact. The same run must survive and recover.
#[tokio::test]
async fn qmp_loss_keeps_the_run_until_reconnected_or_explicitly_stopped() {
    use tokio::net::{UnixListener, UnixStream};
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let host = FakeHost::new(dir.path());
    let mut a = plan();
    a.host_changes = vec![kvm("50000")];
    let first = host.machines();
    let pid = first.start(&a).await.unwrap().pid;
    first.release().await;
    let path = instance(dir.path(), "test").join("runtime.json");
    let record: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let sock = Path::new(record["sockets"]["qmp"].as_str().unwrap());
    let real = sock.with_extension("original");
    std::fs::rename(sock, &real).unwrap();
    let listener = UnixListener::bind(sock).unwrap();
    let relay = |listener: UnixListener, real: std::path::PathBuf| async move {
        let (mut front, _) = listener.accept().await.unwrap();
        let mut back = UnixStream::connect(&real).await.unwrap();
        let _ = tokio::io::copy_bidirectional(&mut front, &mut back).await;
    };
    let proxy = tokio::spawn(relay(listener, real.clone()));
    let second = host.machines();
    second.recover(&names(&["test"])).await;
    let vm = second.get(&id_for("test")).unwrap();
    assert_eq!(vm.pid, pid);
    proxy.abort();
    let _ = proxy.await;
    assert!(vm.wait_state(State::Lost, WAIT).await);
    assert!(matches!(
        second.start(&a).await,
        Err(StartError::Lost { .. })
    ));
    assert_eq!(host.halt_poll_ns(), "50000");
    assert!(path.exists());
    assert!(second.hold_stopped(&vm.id).is_none());
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    std::fs::remove_file(sock).unwrap();
    let proxy = tokio::spawn(relay(UnixListener::bind(sock).unwrap(), real));
    let lost_at = std::time::Instant::now();
    assert!(vm.wait_state(State::Running, WAIT).await);
    assert!(lost_at.elapsed() >= Duration::from_secs(9));
    assert_eq!(vm.vcpus().await.unwrap().len(), 2);
    assert_eq!(second.get(&vm.id).unwrap().pid, pid);
    vm.pause().await.unwrap();
    vm.resume().await.unwrap();
    proxy.abort();
    let _ = proxy.await;
    assert!(vm.wait_state(State::Lost, WAIT).await);
    second.force_stop_lost(&vm.id).await.unwrap();
    assert_eq!(vm.state(), State::Stopped);
    assert!(!path.exists());
    assert_eq!(host.halt_poll_ns(), "200000");
}

/// A record whose QEMU has gone is removed, and a helper it left is ended.
#[tokio::test]
async fn records_of_exited_vms_are_cleaned_up() {
    if !have(QEMU) || !have(SWTPM) {
        return;
    }
    let dir = common::test_dir();
    let mut plan = plan();
    with_swtpm(dir.path(), &mut plan);
    let record = instance(dir.path(), "test").join("runtime.json");

    let first = machines(dir.path());
    let vm = first.start(&plan).await.unwrap();
    let pid = vm.pid;
    first.release().await;
    drop(vm);
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    // Gone, or a zombie that only waits to be reaped.
    let deadline = std::time::Instant::now() + WAIT;
    while std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .is_ok_and(|s| !s.rsplit(')').next().unwrap().trim_start().starts_with('Z'))
    {
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let second = machines(dir.path());
    let found = second
        .recover(&names(&["test", "a", "b", "garbled", "silent"]))
        .await;
    assert_eq!(found.len(), 1);
    let err = found[0].1.as_ref().unwrap_err();
    assert!(err.contains("已经退出"), "{err}");
    assert!(!record.exists());
    assert!(second.get(&id_for("test")).is_none());

    // Nothing to take over: an empty or missing run directory is fine.
    assert!(
        machines(&dir.path().join("nothing"))
            .recover(&names(&[]))
            .await
            .is_empty()
    );
}

/// A record kilnd cannot act on is kept, and its VM counts as lost: it
/// does not start, its run directory is not wiped, and the CPUs its plan
/// holds stay held. Needs no QEMU: the "QEMU" is this test process.
#[tokio::test]
async fn records_kilnd_cannot_act_on_make_the_vm_lost() {
    let dir = common::test_dir();
    // Unparseable.
    let garbled = instance(dir.path(), "garbled");
    std::fs::create_dir_all(garbled.join("files")).unwrap();
    std::fs::write(garbled.join("runtime.json"), "{not json").unwrap();
    std::fs::write(garbled.join("files/kept"), "x").unwrap();

    // Readable, its process alive, but QMP does not answer.
    let mut silent = vm_named("silent");
    silent.placement.held = Some("2-3".parse::<CpuList>().unwrap());
    let run = instance(dir.path(), "silent");
    std::fs::create_dir_all(&run).unwrap();
    let record = serde_json::json!({
        "version": 2,
        "vm": "silent",
        "vm_id": id_for("silent"),
        "qemu": proc_json("qemu", std::process::id() as i32),
        "helpers": [],
        "argv": ["/q"],
        "sockets": {"qmp": run.join("qemu/nobody.sock")},
        "plan": silent,
        "from_a_newer_kilnd": true,
    });
    std::fs::write(run.join("runtime.json"), record.to_string()).unwrap();

    let m = machines(dir.path());
    let found = m
        .recover(&names(&["test", "a", "b", "garbled", "silent"]))
        .await;
    assert_eq!(
        found,
        vec![
            ("garbled".to_string(), Ok(State::Lost)),
            ("silent".to_string(), Ok(State::Lost)),
        ]
    );
    assert_eq!(m.state(&id_for("garbled")), State::Lost);
    assert!(garbled.join("runtime.json").exists(), "the record is kept");
    assert!(run.join("runtime.json").exists());
    assert_eq!(
        m.held()[&id_for("silent")].1,
        "2-3".parse::<CpuList>().unwrap()
    );
    assert!(!m.held().contains_key(&id_for("garbled")));

    let err = m.start(&vm_named("garbled")).await.unwrap_err();
    assert!(
        matches!(&err, StartError::Lost { vm, .. } if vm == "garbled"),
        "{err}"
    );
    assert!(garbled.join("files/kept").exists(), "nothing is wiped");
    let err = m.start(&silent).await.unwrap_err();
    assert!(matches!(err, StartError::Lost { .. }), "{err}");

    // A record no slot knows of still keeps a start out of its directory.
    let fresh = machines(dir.path());
    let err = fresh.start(&vm_named("garbled")).await.unwrap_err();
    assert!(
        matches!(
            &err,
            StartError::Delivery(kilnd::machines::DeliveryError::InstanceInUse { .. })
        ),
        "{err}"
    );
    assert!(garbled.join("files/kept").exists());
}

/// `{name, pid, start_time}` of a process, as a record has it.
fn proc_json(name: &str, pid: i32) -> serde_json::Value {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let start_time: u64 = stat[stat.rfind(')').unwrap() + 1..]
        .split_whitespace()
        .nth(19)
        .unwrap()
        .parse()
        .unwrap();
    serde_json::json!({"name": name, "pid": pid, "start_time": start_time})
}

/// A process standing in for QEMU: in a process group of its own, as
/// QEMU is.
fn stand_in() -> std::process::Child {
    use std::os::unix::process::CommandExt;
    std::process::Command::new("sleep")
        .arg("600")
        .process_group(0)
        .spawn()
        .unwrap()
}

/// What kilnd 0.7 left running is taken over by its record; when QMP does
/// not answer it is lost, and a forced stop ends exactly its processes,
/// then gives back what it held.
#[tokio::test]
async fn a_lost_vm_is_stopped_by_its_process_identity() {
    let dir = common::test_dir();
    let mut qemu = stand_in();
    let mut swtpm = stand_in();
    // kilnd 0.7's record, by name, with its plan format.
    let run = layout(dir.path()).legacy_runs().join("old");
    std::fs::create_dir_all(&run).unwrap();
    let record = serde_json::json!({
        "version": 1,
        "qemu": proc_json("qemu", qemu.id() as i32),
        "helpers": [proc_json("swtpm", swtpm.id() as i32)],
        "plan": {
            "plan_version": 1,
            "vm": "old",
            "placement": {"mode": "exclusive", "vcpus": [4, 5], "emulator": null, "held": "4-5", "reserved": "", "nice": null, "l3_domains": 1},
            "qemu": {"binary": "/q", "argv": [], "args": [
                {"id": "qmp", "flag": "-qmp", "value": format!("unix:{},server=on,wait=off", run.join("qemu/qmp.sock").display())},
            ]},
        },
    });
    std::fs::write(run.join("runtime.json"), record.to_string()).unwrap();

    let m = machines(dir.path());
    let found = m.recover(&names(&["old"])).await;
    assert_eq!(found, vec![("old".to_string(), Ok(State::Lost))]);
    assert_eq!(
        m.held()[&id_for("old")].1,
        "4-5".parse::<CpuList>().unwrap()
    );
    let err = m.start(&vm_named("old")).await.unwrap_err();
    assert!(matches!(err, StartError::Lost { .. }), "{err}");

    assert_eq!(
        m.force_stop_lost(&id_for("old")).await.unwrap(),
        Stopped::Forced
    );
    for p in [&mut qemu, &mut swtpm] {
        let status = p.wait().unwrap();
        assert!(!status.success(), "ended by a signal");
    }
    assert_eq!(m.state(&id_for("old")), State::Stopped);
    assert!(!m.held().contains_key(&id_for("old")));
    assert!(
        !run.join("runtime.json").exists(),
        "the record goes with it"
    );
    // Not lost any more.
    assert!(m.force_stop_lost(&id_for("old")).await.is_err());
}

/// VMs are told apart by ID, not name: a lost VM whose configuration was
/// deleted keeps what it holds, and a new VM made under its name starts
/// on its own.
#[tokio::test]
async fn a_new_vm_under_a_lost_ones_name_is_its_own() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let mut qemu = stand_in();
    let run = layout(dir.path()).legacy_runs().join("old");
    std::fs::create_dir_all(&run).unwrap();
    let record = serde_json::json!({
        "version": 1,
        "qemu": proc_json("qemu", qemu.id() as i32),
        "helpers": [],
        "plan": {
            "plan_version": 1,
            "vm": "old",
            "placement": {"mode": "exclusive", "vcpus": [4, 5], "emulator": null, "held": "4-5", "reserved": "", "nice": null, "l3_domains": 1},
            "qemu": {"binary": "/q", "argv": [], "args": [
                {"id": "qmp", "flag": "-qmp", "value": format!("unix:{},server=on,wait=off", run.join("qemu/qmp.sock").display())},
            ]},
        },
    });
    std::fs::write(run.join("runtime.json"), record.to_string()).unwrap();

    let m = machines(dir.path());
    // Its configuration is gone: no ID to know it by.
    let found = m.recover(&names(&[])).await;
    assert_eq!(found, vec![("old".to_string(), Ok(State::Lost))]);

    let vm = m.start(&vm_named("old")).await.unwrap();
    assert_eq!(m.state(&id_for("old")), State::Running);
    let held = m.held();
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(
        held.values().next().unwrap().1,
        "4-5".parse::<CpuList>().unwrap()
    );
    vm.force_stop().await.unwrap();
    // The lost one is still there, still holding its CPUs.
    assert_eq!(m.list().len(), 1);
    assert_eq!(m.list()[0].state, State::Lost);
    let _ = qemu.kill();
    let _ = qemu.wait();
}

/// A VM whose record has a plan this kilnd cannot read is taken over in
/// degraded mode: it can be stopped, not adjusted, and stopping it undoes
/// its host changes all the same.
#[tokio::test]
async fn a_plan_kilnd_cannot_read_is_managed_degraded() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let host = FakeHost::new(dir.path());
    let mut a = vm_named("a");
    a.host_changes = vec![kvm("50000")];
    let first = host.machines();
    let vm = first.start(&a).await.unwrap();
    assert_eq!(host.halt_poll_ns(), "50000");
    first.release().await;
    drop(vm);

    // As a newer kilnd might write it.
    let path = instance(dir.path(), "a").join("runtime.json");
    let mut record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record["plan"]["plan_version"] = 99.into();
    record["plan"]["qemu"] = serde_json::json!({"something": "new"});
    std::fs::write(&path, record.to_string()).unwrap();

    let second = host.machines();
    let found = second.recover(&names(&["a"])).await;
    assert_eq!(found, vec![("a".to_string(), Ok(State::Running))]);
    assert_eq!(host.halt_poll_ns(), "50000", "kept: its plan is not known");
    let vm = second.get(&id_for("a")).unwrap();
    assert!(vm.plan().is_err());
    assert_eq!(vm.placement(), a.placement);
    let err = second.adjust(&a, None).await.unwrap_err();
    assert!(matches!(err, AdjustError::Degraded(_)), "{err}");

    vm.force_stop().await.unwrap();
    assert_eq!(second.state(&id_for("a")), State::Stopped);
    assert!(!path.exists());
    assert_eq!(host.halt_poll_ns(), "200000", "undone when it stopped");
}

/// How each run ended is told and kept: a stop on request, and QEMU
/// killed from outside, with its log's last lines and the run's log kept
/// in the VM's storage directory.
#[tokio::test]
async fn how_a_run_ended_is_told_and_kept() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let m = machines(dir.path());
    let mut exits = m.exits();
    let storage = layout(dir.path()).vm_state(&id_for("test"));

    let vm = m.start(&plan()).await.unwrap();
    vm.force_stop().await.unwrap();
    let e = timeout(WAIT, exits.recv()).await.unwrap().unwrap();
    assert_eq!((e.vm.as_str(), e.info.reason), ("test", ExitReason::Forced));
    assert_eq!(kilnd::machines::last_exit(&storage).unwrap(), e.info);

    let vm = m.start(&plan()).await.unwrap();
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(vm.pid),
        nix::sys::signal::Signal::SIGKILL,
    )
    .unwrap();
    let e = timeout(WAIT, exits.recv()).await.unwrap().unwrap();
    assert_eq!(e.info.reason, ExitReason::QemuFailed);
    assert!(e.info.reason.is_crash());
    assert!(
        e.info.status.as_deref().is_some_and(|s| s.contains('9')),
        "{:?}",
        e.info
    );
    assert_eq!(
        kilnd::machines::last_exit(&storage).unwrap().reason,
        ExitReason::QemuFailed
    );
    // Each run logged on its own.
    assert_eq!(kilnd::machines::log_runs(&storage.join("logs")).len(), 2);
}

/// A host USB device in a fake `/sys` below `root`.
fn fake_usb(root: &Path, port: &str, bus: u32, dev: u32, vendor: &str, product: &str) {
    let d = root.join("sys/bus/usb/devices").join(port);
    std::fs::create_dir_all(&d).unwrap();
    for (name, value) in [
        ("busnum", bus.to_string()),
        ("devnum", dev.to_string()),
        ("idVendor", vendor.to_string()),
        ("idProduct", product.to_string()),
    ] {
        std::fs::write(d.join(name), value).unwrap();
    }
}

/// USB devices plug in and out of a running VM. The host's devices are
/// fake: QEMU, running as kilnd's user, cannot open them, and connects a
/// device by its IDs only once it can, which lets this run anywhere.
#[tokio::test]
async fn usb_devices_plug_in_and_out() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let host = dir.path().join("host");
    fake_usb(&host, "1-1", 1, 2, "1d6b", "fffe");
    fake_usb(&host, "1-2", 1, 3, "1d6b", "fffd");
    fake_usb(&host, "1-3", 1, 4, "1d6b", "fffd");
    let machines = Arc::new(
        Machines::with_host_changes(HostChanges::new(
            kiln_exec::Host::system(),
            dir.path().join("state/journal"),
        ))
        .with_layout(layout(dir.path()))
        .with_host_root(&host),
    );
    let vm = machines.start(&plan()).await.unwrap();
    assert!(vm.usb_list().await.unwrap().is_empty());

    let target = UsbTarget::Ids {
        vendor: kiln_spec::UsbId(0x1d6b),
        product: kiln_spec::UsbId(0xfffe),
    };
    let id = vm.usb_attach(target).await.unwrap();
    assert_eq!(id, "kiln-usb-1d6b-fffe");
    let listed = vm.usb_list().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].vendor.as_deref(), Some("0x1d6b"));
    assert_eq!(listed[0].bus, None);
    let again = vm.usb_attach(target).await.unwrap_err();
    assert!(matches!(again, UsbError::AlreadyAttached(_)), "{again}");

    // Only a device the host has, and only one of them.
    let absent = UsbTarget::Address { bus: 9, addr: 9 };
    let err = vm.usb_attach(absent).await.unwrap_err();
    assert!(matches!(err, UsbError::NotFound(_)), "{err}");
    let twins = UsbTarget::Ids {
        vendor: kiln_spec::UsbId(0x1d6b),
        product: kiln_spec::UsbId(0xfffd),
    };
    let err = vm.usb_attach(twins).await.unwrap_err();
    assert!(matches!(err, UsbError::Ambiguous { count: 2, .. }), "{err}");
    assert!(
        err.to_string().contains("总线 1 地址 3、总线 1 地址 4"),
        "{err}"
    );

    vm.usb_detach(&id).await.unwrap();
    assert!(vm.usb_list().await.unwrap().is_empty());
    let missing = vm.usb_detach(&id).await.unwrap_err();
    assert!(matches!(missing, UsbError::NotAttached(_)), "{missing}");
    // Only USB devices can be unplugged this way.
    assert!(vm.usb_detach("kiln-xhci").await.is_err());

    vm.force_stop().await.unwrap();

    // Without a controller the error says why.
    let mut bare = plan();
    bare.qemu.args.retain(|a| a.id != "kiln-xhci");
    let vm = machines.start(&bare).await.unwrap();
    let err = vm.usb_attach(target).await.unwrap_err();
    assert!(matches!(err, UsbError::NoController), "{err}");
    vm.force_stop().await.unwrap();
}

/// systemd units in memory.
#[derive(Clone, Default)]
struct FakeUnits(Arc<std::sync::Mutex<std::collections::BTreeMap<String, String>>>);

/// The services of a [`FakeUnits`]: which are on, and what `halt_poll_ns`
/// was each time one was started or stopped.
#[derive(Clone, Default)]
struct FakeServices {
    on: Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>,
    said: Arc<std::sync::Mutex<Vec<String>>>,
    root: std::path::PathBuf,
    /// How long one takes to stop.
    stopping: Duration,
}

impl FakeServices {
    fn say(&self, what: &str, unit: &str) {
        let ns = self.root.join("sys/module/kvm/parameters/halt_poll_ns");
        let ns = std::fs::read_to_string(ns).unwrap();
        let line = format!("{what} {unit} ({})", ns.trim());
        self.said.lock().unwrap().push(line);
    }

    fn said(&self) -> Vec<String> {
        std::mem::take(&mut self.said.lock().unwrap())
    }

    fn on(&self) -> Vec<String> {
        self.on.lock().unwrap().iter().cloned().collect()
    }
}

impl kiln_exec::Units for FakeUnits {
    fn allowed_cpus(&self, unit: &str) -> Result<String, String> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .get(unit)
            .cloned()
            .unwrap_or_default())
    }
    fn set_allowed_cpus(&self, unit: &str, cpus: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(unit.into(), cpus.into());
        Ok(())
    }
    fn start_scope(&self, name: &str, _: &str, pids: &[u32]) -> Result<(), String> {
        self.0
            .lock()
            .unwrap()
            .insert(name.into(), format!("{} pids", pids.len()));
        Ok(())
    }
    fn is_on(&self, _: &str) -> Result<bool, String> {
        Err("no services here".into())
    }
    fn start(&self, _: &str) -> Result<(), String> {
        Err("no services here".into())
    }
    fn stop(&self, _: &str) -> Result<(), String> {
        Err("no services here".into())
    }
}

impl kiln_exec::Units for FakeServices {
    fn allowed_cpus(&self, _: &str) -> Result<String, String> {
        Ok(String::new())
    }
    fn set_allowed_cpus(&self, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn start_scope(&self, _: &str, _: &str, _: &[u32]) -> Result<(), String> {
        Ok(())
    }
    fn is_on(&self, service: &str) -> Result<bool, String> {
        Ok(self.on.lock().unwrap().contains(service))
    }
    fn start(&self, service: &str) -> Result<(), String> {
        self.say("start", service);
        if service == "kiln-broken.service" {
            return Err("屏幕还亮着".into());
        }
        self.on.lock().unwrap().insert(service.into());
        Ok(())
    }
    fn stop(&self, service: &str) -> Result<(), String> {
        std::thread::sleep(self.stopping);
        if self.on.lock().unwrap().remove(service) {
            self.say("stop", service);
        }
        Ok(())
    }
}

/// A fake host for host changes: a KVM parameter and systemd units.
struct FakeHost {
    root: std::path::PathBuf,
    journal: std::path::PathBuf,
    units: FakeUnits,
    /// Where VMs keep their files.
    files: std::path::PathBuf,
}

impl FakeHost {
    fn new(dir: &Path) -> FakeHost {
        let root = dir.join("host");
        for (rel, value) in [
            ("proc/sys/kernel/random/boot_id", "boot-1\n"),
            ("sys/module/kvm/parameters/halt_poll_ns", "200000\n"),
        ] {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, value).unwrap();
        }
        FakeHost {
            root,
            journal: dir.join("journal"),
            units: FakeUnits::default(),
            files: dir.to_path_buf(),
        }
    }

    /// Services for this host, and a Machines (one kilnd) using them.
    fn services(&self) -> FakeServices {
        FakeServices {
            root: self.root.clone(),
            ..FakeServices::default()
        }
    }

    fn machines_with(&self, services: &FakeServices) -> Arc<Machines> {
        let host = kiln_exec::Host::new(&self.root).with_units(services.clone());
        Arc::new(
            Machines::with_host_changes(HostChanges::new(host, &self.journal))
                .with_layout(layout(&self.files)),
        )
    }

    /// A Machines (one kilnd) changing this host.
    fn machines(&self) -> Arc<Machines> {
        let host = kiln_exec::Host::new(&self.root).with_units(self.units.clone());
        Arc::new(
            Machines::with_host_changes(HostChanges::new(host, &self.journal))
                .with_layout(layout(&self.files)),
        )
    }

    fn halt_poll_ns(&self) -> String {
        std::fs::read_to_string(self.root.join("sys/module/kvm/parameters/halt_poll_ns"))
            .unwrap()
            .trim()
            .into()
    }

    fn allowed(&self) -> String {
        self.units
            .0
            .lock()
            .unwrap()
            .get("system.slice")
            .cloned()
            .unwrap_or_default()
    }

    fn journals(&self) -> usize {
        std::fs::read_dir(&self.journal).map_or(0, |d| d.count())
    }
}

fn kvm(to: &str) -> HostChangeEntry {
    HostChangeEntry {
        id: "kvm:halt_poll_ns".into(),
        source: kiln_plan::ArgSource::Kiln.into(),
        change: HostChange::KvmParam {
            name: "halt_poll_ns".into(),
            from: None,
            to: to.into(),
        },
    }
}

fn isolate(cpus: &str) -> HostChangeEntry {
    HostChangeEntry {
        id: "isolate-host".into(),
        source: kiln_plan::ArgSource::Kiln.into(),
        change: HostChange::IsolateHost {
            allowed_cpus: cpus.parse().unwrap(),
            units: vec!["system.slice".into()],
        },
    }
}

/// VM `name`, holding no CPUs (so several fit).
fn vm_named(name: &str) -> Plan {
    let mut p = plan();
    p.vm = name.into();
    p.vm_id = Some(id_for(name));
    p.placement.held = None;
    p
}

#[tokio::test]
async fn host_changes_are_shared_while_vms_run_and_undone_after() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let host = FakeHost::new(dir.path());
    let machines = host.machines();

    let mut a = vm_named("a");
    a.host_changes = vec![kvm("50000"), isolate("2-7")];
    let va = machines.start(&a).await.unwrap();
    assert_eq!(host.halt_poll_ns(), "50000");
    assert_eq!(host.allowed(), "2-7");

    // Another value for a host-wide parameter is refused.
    let mut b = vm_named("b");
    b.host_changes = vec![kvm("100")];
    let err = machines.start(&b).await.unwrap_err();
    assert!(matches!(err, StartError::HostClash(_)), "{err}");
    assert_eq!(machines.state(&id_for("b")), State::Stopped);
    assert_eq!(host.halt_poll_ns(), "50000");

    // The same value is shared; host units keep off both VMs' CPUs.
    b.host_changes = vec![kvm("50000"), isolate("0-1,4-7")];
    machines.start(&b).await.unwrap();
    assert_eq!(host.allowed(), "4-7");

    // The snapshot shows the shared changes, who needs them, and what
    // stopping puts back.
    let groups = machines.host_changes();
    let kvm_group = groups
        .iter()
        .find(|g| g.owner == "_kvm-halt_poll_ns")
        .unwrap();
    assert_eq!(kvm_group.vms, ["a", "b"]);
    let step = &kvm_group.steps[0];
    assert_eq!(step.kind, "write");
    assert!(
        step.target
            .ends_with("/sys/module/kvm/parameters/halt_poll_ns"),
        "{step:?}"
    );
    assert_eq!(step.before.as_deref(), Some("200000"));
    assert_eq!(step.after.as_deref(), Some("50000"));
    let iso = groups.iter().find(|g| g.owner == "_isolate").unwrap();
    assert_eq!(iso.steps[0].kind, "allowed_cpus");
    assert_eq!(iso.steps[0].target, "system.slice");
    assert_eq!(iso.steps[0].before.as_deref(), Some("不限"));
    assert_eq!(iso.steps[0].after.as_deref(), Some("4-7"));
    let said: Vec<String> = machines
        .log()
        .recent(Some(&id_for("b")), 50)
        .into_iter()
        .map(|e| e.message)
        .collect();
    assert!(said.iter().any(|m| m.starts_with("启动失败")), "{said:?}");
    assert!(
        said.iter().any(|m| m == "宿主机改动已完成：2 项"),
        "{said:?}"
    );

    // A stops: what B needs stays.
    va.force_stop().await.unwrap();
    assert_eq!(host.halt_poll_ns(), "50000");
    assert_eq!(host.allowed(), "0-1,4-7");

    // kilnd restarts while B runs: its changes stay in effect.
    machines.release().await;
    let second = host.machines();
    let found = second
        .recover(&names(&["test", "a", "b", "garbled", "silent"]))
        .await;
    assert_eq!(found.len(), 1);
    assert!(found[0].1.is_ok(), "{found:?}");
    assert_eq!(host.halt_poll_ns(), "50000");
    assert_eq!(host.allowed(), "0-1,4-7");

    // B stops: the host is as it was.
    second
        .get(&id_for("b"))
        .unwrap()
        .force_stop()
        .await
        .unwrap();
    assert_eq!(host.halt_poll_ns(), "200000");
    assert_eq!(host.allowed(), "");
    assert_eq!(host.journals(), 0);
}

#[tokio::test]
async fn a_failed_start_undoes_its_host_changes() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let host = FakeHost::new(dir.path());
    let machines = host.machines();

    // A change that cannot be made: nothing else is done.
    let mut bad = vm_named("a");
    bad.host_changes = vec![
        kvm("50000"),
        HostChangeEntry {
            id: "kvm:nope".into(),
            source: kiln_plan::ArgSource::Kiln.into(),
            change: HostChange::KvmParam {
                name: "no_such_param".into(),
                from: None,
                to: "1".into(),
            },
        },
    ];
    let err = machines.start(&bad).await.unwrap_err().to_string();
    assert!(err.contains("KVM 没有参数 no_such_param"), "{err}");
    assert_eq!(host.halt_poll_ns(), "200000");

    // QEMU fails after the changes were made: they are undone.
    let mut broken = vm_named("a");
    broken.host_changes = vec![kvm("50000"), isolate("2-7")];
    broken
        .qemu
        .args
        .push(Arg::new("x", "-device", Some(Opts::head("no-such-device"))));
    let err = machines.start(&broken).await.unwrap_err().to_string();
    assert!(err.contains("no-such-device"), "{err}");
    assert_eq!(host.halt_poll_ns(), "200000");
    assert_eq!(host.allowed(), "");
    assert_eq!(host.journals(), 0);
    assert_eq!(machines.state(&id_for("a")), State::Stopped);
}

fn service(unit: &str) -> HostChangeEntry {
    HostChangeEntry {
        id: format!("service:{unit}"),
        source: kiln_plan::ArgSource::Kiln.into(),
        change: HostChange::Service { unit: unit.into() },
    }
}

#[tokio::test]
async fn services_are_on_from_before_the_changes_until_after_them() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let host = FakeHost::new(dir.path());
    let services = host.services();
    let machines = host.machines_with(&services);

    // Started before anything else changes, whatever the plan's order.
    let mut a = vm_named("a");
    a.host_changes = vec![kvm("50000"), service("kiln-x.service")];
    let va = machines.start(&a).await.unwrap();
    assert_eq!(services.said(), ["start kiln-x.service (200000)"]);
    assert_eq!(host.halt_poll_ns(), "50000");
    let groups = machines.host_changes();
    let group = groups.iter().find(|g| g.owner == "_service-kiln-x");
    let group = group.expect("the service is shown");
    assert_eq!(group.vms, ["a"]);
    assert_eq!(group.steps[0].kind, "service");
    assert_eq!(group.steps[0].target, "kiln-x.service");

    // A second VM shares it; it stays on while either runs.
    let mut b = vm_named("b");
    b.host_changes = vec![service("kiln-x.service"), service("kiln-y.service")];
    machines.start(&b).await.unwrap();
    assert_eq!(services.said(), ["start kiln-y.service (50000)"]);
    va.force_stop().await.unwrap();
    assert_eq!(services.said(), Vec::<String>::new());
    assert_eq!(host.halt_poll_ns(), "200000");

    // kilnd restarts while B runs: its services are not touched.
    machines.release().await;
    let second = host.machines_with(&services);
    let found = second.recover(&names(&["a", "b"])).await;
    assert!(found[0].1.is_ok(), "{found:?}");
    assert_eq!(services.said(), Vec::<String>::new());
    assert_eq!(services.on(), ["kiln-x.service", "kiln-y.service"]);

    // B stops: they go in the reverse order.
    let vb = second.get(&id_for("b")).unwrap();
    vb.force_stop().await.unwrap();
    assert_eq!(
        services.said(),
        [
            "stop kiln-y.service (200000)",
            "stop kiln-x.service (200000)"
        ]
    );
    assert_eq!(host.journals(), 0);
}

/// The reason is told, the rest is done; and nobody turns the service on
/// for a VM that runs already.
#[tokio::test]
async fn a_vm_starts_without_a_service_that_fails() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let host = FakeHost::new(dir.path());
    let services = host.services();
    let machines = host.machines_with(&services);

    let mut a = vm_named("a");
    a.host_changes = vec![
        service("kiln-broken.service"),
        service("kiln-x.service"),
        kvm("50000"),
    ];
    machines.start(&a).await.unwrap();
    assert_eq!(
        services.said(),
        [
            "start kiln-broken.service (200000)",
            "start kiln-x.service (200000)"
        ]
    );
    assert_eq!(host.halt_poll_ns(), "50000");
    let said: Vec<_> = machines
        .log()
        .recent(Some(&id_for("a")), 50)
        .into_iter()
        .map(|e| (e.level, e.message))
        .collect();
    let told = |level, m: &str| said.contains(&(level, m.to_string()));
    let why = "服务 kiln-broken.service 没能启动：屏幕还亮着。不靠它，继续启动";
    assert!(told(kiln_plan::Level::Warn, why), "{said:?}");
    let made = "宿主机改动已完成：2 项";
    assert!(told(kiln_plan::Level::Info, made), "{said:?}");

    // Adjusted, and taken over by the next kilnd.
    let mut nicer = a.clone();
    nicer.host_changes.push(isolate("2-7"));
    machines.adjust(&nicer, None).await.unwrap();
    machines.release().await;
    let second = host.machines_with(&services);
    let found = second.recover(&names(&["a"])).await;
    assert!(found[0].1.is_ok(), "{found:?}");
    assert_eq!(services.said(), Vec::<String>::new());
    assert_eq!(services.on(), ["kiln-x.service"]);

    let va = second.get(&id_for("a")).unwrap();
    va.force_stop().await.unwrap();
    assert_eq!(services.said(), ["stop kiln-x.service (200000)"]);
    assert_eq!(host.journals(), 0);
}

#[tokio::test]
async fn a_vm_that_does_not_start_gives_its_services_back() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let host = FakeHost::new(dir.path());
    let services = host.services();
    let machines = host.machines_with(&services);

    // What a failed service was to set up may be what is missing now.
    let mut a = vm_named("a");
    a.host_changes = vec![
        service("kiln-broken.service"),
        service("kiln-x.service"),
        HostChangeEntry {
            id: "vfio:0000:01:00.0".into(),
            source: kiln_plan::ArgSource::Kiln.into(),
            change: HostChange::VfioBind {
                address: "0000:01:00.0".into(),
                from_driver: None,
                force: false,
            },
        },
        kvm("50000"),
    ];
    let err = machines.start(&a).await.unwrap_err().to_string();
    let why = "宿主机上没有 PCI 设备 0000:01:00.0；\
               服务 kiln-broken.service 没能启动：屏幕还亮着";
    assert!(err.ends_with(why), "{err}");
    assert_eq!(host.halt_poll_ns(), "200000");
    assert_eq!(services.on(), Vec::<String>::new());
    assert_eq!(host.journals(), 0);

    // QEMU fails after everything was made: undone, the service last.
    services.said();
    a.host_changes = vec![service("kiln-x.service"), kvm("50000")];
    a.qemu
        .args
        .push(Arg::new("x", "-device", Some(Opts::head("no-such-device"))));
    machines.start(&a).await.unwrap_err();
    assert_eq!(
        services.said(),
        [
            "start kiln-x.service (200000)",
            "stop kiln-x.service (200000)"
        ]
    );
    assert_eq!(host.journals(), 0);
}

/// QEMU is gone at once, but its service takes longer to stop than the
/// limit on QEMU: that is no failure to stop, and `Stopped` waits for it.
#[tokio::test]
async fn a_slow_service_is_not_taken_for_a_stuck_qemu() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let host = FakeHost::new(dir.path());
    let services = FakeServices {
        stopping: Duration::from_secs(3),
        ..host.services()
    };
    let machines = host.machines_with(&services);
    let mut a = vm_named("a");
    a.host_changes = vec![service("kiln-x.service")];
    let vm = machines.start(&a).await.unwrap();
    let (stopped, how) = tokio::join!(
        // Enough for QEMU, not for the service.
        vm.wait_stopped(Duration::from_secs(2)),
        vm.force_stop()
    );
    assert!(stopped);
    assert_eq!(how.unwrap(), Stopped::Forced);
    assert_eq!(machines.state(&id_for("a")), State::Stopped);
    assert_eq!(services.on(), Vec::<String>::new());
}

/// Nice value of a thread, from field 19 of its stat file.
fn nice_of(pid: i32, tid: i32) -> i32 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/task/{tid}/stat")).unwrap();
    let after = &stat[stat.rfind(')').unwrap() + 2..];
    after.split(' ').nth(16).unwrap().parse().unwrap()
}

#[tokio::test]
async fn a_running_vm_is_adjusted_in_place() {
    if !have(QEMU) {
        return;
    }
    let cpus = allowed_cpus();
    let pick = |i: usize| cpus[i.min(cpus.len() - 1)];
    let dir = common::test_dir();
    let host = FakeHost::new(dir.path());
    let machines = host.machines();

    let a = vm_named("a");
    let mut a = a;
    a.placement.held = Some(CpuList::new([pick(0), pick(1)]));
    let vm = machines.start(&a).await.unwrap();
    let vcpus = vm.vcpus().await.unwrap();

    // Other vCPUs, a lower priority and host tuning, all while it runs.
    let mut moved = a.clone();
    moved.placement.vcpus = vec![pick(2), pick(1)];
    moved.placement.held = Some(CpuList::new([pick(1), pick(2)]));
    moved.placement.nice = Some(5);
    moved.host_changes = vec![kvm("50000"), isolate("0")];
    let done = machines.adjust(&moved, None).await.unwrap();
    assert_eq!(done.placement, moved.placement);
    assert_eq!(affinity(vm.pid, vcpus[0].thread_id), pick(2).to_string());
    assert_eq!(nice_of(vm.pid, vcpus[0].thread_id), 5);
    assert_eq!(host.halt_poll_ns(), "50000");
    assert_eq!(host.allowed(), "0");
    assert_eq!(
        machines.held()[&id_for("a")].1,
        moved.placement.held.clone().unwrap()
    );
    // The record follows, so a new kilnd takes over the adjusted VM.
    let record: serde_json::Value = serde_json::from_slice(
        &std::fs::read(instance(dir.path(), "a").join("runtime.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(record["plan"]["placement"]["vcpus"][0], pick(2));

    // Anything else takes a restart, and nothing changes.
    let mut bigger = moved.clone();
    bigger
        .qemu
        .args
        .iter_mut()
        .find(|a| a.id == "m")
        .unwrap()
        .value = Some(Opts::head("128"));
    let err = machines.adjust(&bigger, None).await.unwrap_err();
    assert!(
        matches!(&err, AdjustError::NeedsRestart(m) if m.iter().any(|x| x == "参数 m")),
        "{err}"
    );

    // CPUs another VM holds are refused. This needs a CPU that `a` does
    // not hold, so it is skipped on hosts with fewer than four CPUs
    // (CI runners for private repositories have two).
    let b_runs = cpus.len() >= 4;
    if b_runs {
        let mut b = vm_named("b");
        b.placement.vcpus = vec![pick(3), pick(3)];
        b.placement.held = Some(CpuList::new([pick(3)]));
        machines.start(&b).await.unwrap();
        let mut onto_b = moved.clone();
        onto_b.placement.vcpus = vec![pick(3), pick(1)];
        onto_b.placement.held = Some(CpuList::new([pick(1), pick(3)]));
        let err = machines.adjust(&onto_b, None).await.unwrap_err();
        assert!(matches!(err, AdjustError::CpuClash { .. }), "{err}");
    } else {
        eprintln!("skipped the second VM: fewer than four CPUs here");
    }
    assert_eq!(machines.get(&id_for("a")).unwrap().plan().unwrap(), moved);

    // Tuning off again: the host is as it was.
    let mut plain = moved.clone();
    plain.host_changes.clear();
    machines.adjust(&plain, None).await.unwrap();
    assert_eq!(host.halt_poll_ns(), "200000");
    assert_eq!(host.allowed(), "");
    assert_eq!(host.journals(), 0);

    machines
        .get(&id_for("a"))
        .unwrap()
        .force_stop()
        .await
        .unwrap();
    if b_runs {
        machines
            .get(&id_for("b"))
            .unwrap()
            .force_stop()
            .await
            .unwrap();
    }
}
