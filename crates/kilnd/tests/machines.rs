//! Starting and stopping real QEMU processes, without a guest OS. Skipped
//! when QEMU is not installed, unless `KILN_REQUIRE_QEMU` is set (as in CI).

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kiln_plan::{
    Arg, Helper, HostChange, HostChangeEntry, Level, Note, Opts, PLAN_VERSION, PinMode, Placement,
    Plan, Prepare, QemuCommand, ResolvedIdentity,
};
use kiln_spec::CpuList;
use kilnd::machines::{
    AdjustError, HostChanges, Machines, StartError, State, StateChange, Stopped, UsbTarget,
};
use tokio::sync::broadcast;
use tokio::time::timeout;

const QEMU: &str = "/usr/bin/qemu-system-x86_64";
const SWTPM: &str = "/usr/bin/swtpm";
const WAIT: Duration = Duration::from_secs(20);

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

/// A diskless two-vCPU VM: QEMU runs, but there is no guest OS.
fn plan(dir: &Path) -> Plan {
    let run = dir.join("run/vms/test").display().to_string();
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
                Opts::head(format!("unix:{run}/qmp.sock"))
                    .kv("server", "on")
                    .kv("wait", "off"),
            ),
        ),
    ];
    Plan {
        plan_version: PLAN_VERSION,
        vm: "test".into(),
        ok: true,
        qemu: QemuCommand {
            binary: QEMU.into(),
            argv: kiln_plan::qemu::render(QEMU, &args),
            args,
            timezone: None,
        },
        helpers: Vec::new(),
        prepare: vec![Prepare::Dir {
            path: run,
            mode: "0700".into(),
            qemu: true,
        }],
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

fn render(plan: &mut Plan) {
    plan.qemu.argv = kiln_plan::qemu::render(&plan.qemu.binary, &plan.qemu.args);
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
    let mut plan = plan(dir.path());
    plan.qemu.timezone = Some("Asia/Shanghai".into());
    let machines = Arc::new(Machines::default());
    let mut changes = machines.subscribe();

    let vm = machines.start(&plan).await.unwrap();
    assert_eq!(next(&mut changes).await, State::Starting);
    assert_eq!(next(&mut changes).await, State::Running);
    assert_eq!(machines.state("test"), State::Running);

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
    assert_eq!(machines.state("test"), State::Stopped);
    assert!(machines.get("test").is_none());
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
    let machines = Arc::new(Machines::default());
    let vm = machines.start(&plan(dir.path())).await.unwrap();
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
    let machines = Arc::new(Machines::default());

    let mut bad = plan(dir.path());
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
    let mut broken = plan(dir.path());
    broken
        .qemu
        .args
        .push(Arg::new("x", "-device", Some(Opts::head("no-such-device"))));
    render(&mut broken);
    let err = machines.start(&broken).await.unwrap_err().to_string();
    assert!(
        err.contains("QEMU 退出了") && err.contains("no-such-device"),
        "{err}"
    );

    assert!(machines.list().is_empty());
    assert_eq!(machines.state("test"), State::Stopped);
}

#[tokio::test]
async fn starts_swtpm_first_and_it_ends_with_qemu() {
    if !have(QEMU) || !have(SWTPM) {
        return;
    }
    let dir = common::test_dir();
    let mut plan = plan(dir.path());
    let sock = with_swtpm(dir.path(), &mut plan);

    let machines = Arc::new(Machines::default());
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
    let machines = Arc::new(Machines::default());

    let mut first = plan(&dir.path().join("a"));
    first.vm = "a".into();
    let a = machines.start(&first).await.unwrap();
    assert_eq!(machines.held()["a"], CpuList::new([cpus[0], cpus[1]]));

    let mut second = plan(&dir.path().join("b"));
    second.vm = "b".into();
    let err = machines.start(&second).await.unwrap_err().to_string();
    assert!(err.contains("冲突") && err.contains('a'), "{err}");

    // A shared VM floats on every online CPU except the reserved and held
    // ones.
    let mut shared = plan(&dir.path().join("s"));
    shared.vm = "s".into();
    shared.placement = Placement {
        mode: PinMode::Shared,
        pool: Some(CpuList::new(cpus[2..].iter().copied())),
        ..Placement::default()
    };
    let s = machines.start(&shared).await.unwrap();
    let online: CpuList = std::fs::read_to_string("/sys/devices/system/cpu/online")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let pool_of = |pid: i32| affinity(pid, pid);
    let without = |held: &[u32]| {
        CpuList::new(online.cpus().iter().copied().filter(|c| !held.contains(c))).to_string()
    };
    assert_eq!(pool_of(s.pid), without(&[cpus[0], cpus[1]]));

    // When `a` stops, the shared VM gets its CPUs back.
    a.force_stop().await.unwrap();
    assert_eq!(pool_of(s.pid), online.to_string());
    s.force_stop().await.unwrap();
}

/// Adds swtpm to `plan`, as the planner does for a TPM; returns its socket.
fn with_swtpm(dir: &Path, plan: &mut Plan) -> String {
    let run = dir.join("run/vms/test").display().to_string();
    let tpm = dir.join("tpm").display().to_string();
    let sock = format!("{run}/swtpm.sock");
    plan.prepare.push(Prepare::Dir {
        path: tpm.clone(),
        mode: "0700".into(),
        qemu: true,
    });
    plan.helpers.push(Helper {
        name: "swtpm".into(),
        argv: [
            SWTPM,
            "socket",
            "--tpm2",
            "--tpmstate",
            &format!("dir={tpm},mode=0600"),
            "--ctrl",
            &format!("type=unixio,path={sock},mode=0600"),
            "--terminate",
        ]
        .map(String::from)
        .to_vec(),
        socket: Some(sock.clone()),
    });
    plan.qemu.args.extend([
        Arg::new(
            "chardev:kiln-tpm",
            "-chardev",
            Some(Opts::head("socket").kv("id", "kiln-tpm").kv("path", &sock)),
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
    render(plan);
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
    let mut plan = plan(dir.path());
    let sock = with_swtpm(dir.path(), &mut plan);
    let run_root = dir.path().join("run");
    let record = run_root.join("vms/test/runtime.json");

    let first = Arc::new(Machines::default());
    let vm = first.start(&plan).await.unwrap();
    let pid = vm.pid;
    assert!(record.exists());
    first.release().await;
    drop(vm);
    assert!(first.get("test").is_none());
    assert!(
        Path::new(&format!("/proc/{pid}")).exists(),
        "QEMU keeps running"
    );
    assert!(swtpm_running(&sock));

    let second = Arc::new(Machines::default());
    let mut changes = second.subscribe();
    let found = second.recover(&run_root).await;
    assert_eq!(found, vec![("test".to_string(), Ok(State::Running))]);
    assert_eq!(next(&mut changes).await, State::Running);
    let vm = second.get("test").unwrap();
    assert_eq!(vm.pid, pid);
    assert_eq!(vm.vcpus().await.unwrap().len(), 2);
    assert_eq!(second.held()["test"], plan.placement.held.clone().unwrap());

    vm.pause().await.unwrap();
    assert_eq!(next(&mut changes).await, State::Paused);
    vm.resume().await.unwrap();
    assert_eq!(next(&mut changes).await, State::Running);

    // Exit is noticed through the pidfd, though QEMU is not our child any
    // more as far as the new Machines knows.
    assert_eq!(vm.force_stop().await.unwrap(), Stopped::Forced);
    assert_eq!(second.state("test"), State::Stopped);
    assert!(!record.exists(), "the record goes with the VM");
    assert!(!swtpm_running(&sock));
}

/// A record whose QEMU has gone is removed, and a helper it left is ended.
#[tokio::test]
async fn records_of_exited_vms_are_cleaned_up() {
    if !have(QEMU) || !have(SWTPM) {
        return;
    }
    let dir = common::test_dir();
    let mut plan = plan(dir.path());
    with_swtpm(dir.path(), &mut plan);
    let run_root = dir.path().join("run");
    let record = run_root.join("vms/test/runtime.json");

    let first = Arc::new(Machines::default());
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

    let second = Arc::new(Machines::default());
    let found = second.recover(&run_root).await;
    assert_eq!(found.len(), 1);
    let err = found[0].1.as_ref().unwrap_err();
    assert!(err.contains("已经退出"), "{err}");
    assert!(!record.exists());
    assert!(second.get("test").is_none());

    // Nothing to take over: an empty or missing run directory is fine.
    assert!(second.recover(&dir.path().join("nothing")).await.is_empty());
}

/// USB devices plug in and out of a running VM. A device that is not
/// present on the host can still be added by its IDs: QEMU connects it
/// once it appears, which lets this run anywhere.
#[tokio::test]
async fn usb_devices_plug_in_and_out() {
    if !have(QEMU) {
        return;
    }
    let dir = common::test_dir();
    let machines = Arc::new(Machines::default());
    let vm = machines.start(&plan(dir.path())).await.unwrap();
    assert!(vm.usb_list().await.unwrap().is_empty());

    let target = UsbTarget::Ids {
        vendor: 0x1d6b,
        product: 0xfffe,
    };
    let id = vm.usb_attach(target).await.unwrap();
    assert_eq!(id, "kiln-usb-1d6b-fffe");
    let listed = vm.usb_list().await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].vendor.as_deref(), Some("0x1d6b"));
    assert_eq!(listed[0].bus, None);
    let again = vm.usb_attach(target).await.unwrap_err();
    assert!(again.contains("已经接入"), "{again}");

    vm.usb_detach(&id).await.unwrap();
    assert!(vm.usb_list().await.unwrap().is_empty());
    let missing = vm.usb_detach(&id).await.unwrap_err();
    assert!(missing.contains("没有 ID"), "{missing}");
    // Only USB devices can be unplugged this way.
    assert!(vm.usb_detach("kiln-xhci").await.is_err());

    vm.force_stop().await.unwrap();

    // Without a controller the error says why.
    let mut bare = plan(dir.path());
    bare.qemu.args.retain(|a| a.id != "kiln-xhci");
    render(&mut bare);
    let vm = machines.start(&bare).await.unwrap();
    let err = vm.usb_attach(target).await.unwrap_err();
    assert!(err.contains("没有 USB 控制器"), "{err}");
    vm.force_stop().await.unwrap();
}

/// systemd units in memory.
#[derive(Clone, Default)]
struct FakeUnits(Arc<std::sync::Mutex<std::collections::BTreeMap<String, String>>>);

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
}

/// A fake host for host changes: a KVM parameter and systemd units.
struct FakeHost {
    root: std::path::PathBuf,
    journal: std::path::PathBuf,
    units: FakeUnits,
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
        }
    }

    /// A Machines (one kilnd) changing this host.
    fn machines(&self) -> Arc<Machines> {
        let host = kiln_exec::Host::new(&self.root).with_units(self.units.clone());
        Arc::new(Machines::with_host_changes(HostChanges::new(
            host,
            &self.journal,
        )))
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
        source: "kiln".into(),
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
        source: "kiln".into(),
        change: HostChange::IsolateHost {
            allowed_cpus: cpus.parse().unwrap(),
            units: vec!["system.slice".into()],
        },
    }
}

/// VM `name`, files under `dir/name`, holding no CPUs (so several fit).
fn vm_named(dir: &Path, name: &str) -> Plan {
    let mut p = plan(&dir.join(name));
    p.vm = name.into();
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

    let mut a = vm_named(dir.path(), "a");
    a.host_changes = vec![kvm("50000"), isolate("2-7")];
    let va = machines.start(&a).await.unwrap();
    assert_eq!(host.halt_poll_ns(), "50000");
    assert_eq!(host.allowed(), "2-7");

    // Another value for a host-wide parameter is refused.
    let mut b = vm_named(dir.path(), "b");
    b.host_changes = vec![kvm("100")];
    let err = machines.start(&b).await.unwrap_err();
    assert!(matches!(err, StartError::HostClash(_)), "{err}");
    assert_eq!(machines.state("b"), State::Stopped);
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
        .recent(Some("b"), 50)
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
    let found = second.recover(&dir.path().join("b/run")).await;
    assert_eq!(found.len(), 1);
    assert!(found[0].1.is_ok(), "{found:?}");
    assert_eq!(host.halt_poll_ns(), "50000");
    assert_eq!(host.allowed(), "0-1,4-7");

    // B stops: the host is as it was.
    second.get("b").unwrap().force_stop().await.unwrap();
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
    let mut bad = vm_named(dir.path(), "a");
    bad.host_changes = vec![
        kvm("50000"),
        HostChangeEntry {
            id: "kvm:nope".into(),
            source: "kiln".into(),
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
    let mut broken = vm_named(dir.path(), "a");
    broken.host_changes = vec![kvm("50000"), isolate("2-7")];
    broken
        .qemu
        .args
        .push(Arg::new("x", "-device", Some(Opts::head("no-such-device"))));
    render(&mut broken);
    let err = machines.start(&broken).await.unwrap_err().to_string();
    assert!(err.contains("no-such-device"), "{err}");
    assert_eq!(host.halt_poll_ns(), "200000");
    assert_eq!(host.allowed(), "");
    assert_eq!(host.journals(), 0);
    assert_eq!(machines.state("a"), State::Stopped);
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

    let a = vm_named(dir.path(), "a");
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
    assert_eq!(machines.held()["a"], moved.placement.held.clone().unwrap());
    // The record follows, so a new kilnd takes over the adjusted VM.
    let record: serde_json::Value = serde_json::from_slice(
        &std::fs::read(dir.path().join("a/run/vms/test/runtime.json")).unwrap(),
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
    render(&mut bigger);
    let err = machines.adjust(&bigger, None).await.unwrap_err();
    assert!(
        matches!(&err, AdjustError::NeedsRestart(m) if m.contains("参数 m")),
        "{err}"
    );

    // CPUs another VM holds are refused. This needs a CPU that `a` does
    // not hold, so it is skipped on hosts with fewer than four CPUs
    // (CI runners for private repositories have two).
    let b_runs = cpus.len() >= 4;
    if b_runs {
        let mut b = vm_named(dir.path(), "b");
        b.placement.vcpus = vec![pick(3), pick(3)];
        b.placement.held = Some(CpuList::new([pick(3)]));
        machines.start(&b).await.unwrap();
        let mut onto_b = moved.clone();
        onto_b.placement.vcpus = vec![pick(3), pick(1)];
        onto_b.placement.held = Some(CpuList::new([pick(1), pick(3)]));
        let err = machines.adjust(&onto_b, None).await.unwrap_err();
        assert!(matches!(err, AdjustError::CpuClash(_)), "{err}");
    } else {
        eprintln!("skipped the second VM: fewer than four CPUs here");
    }
    assert_eq!(machines.get("a").unwrap().plan(), moved);

    // Tuning off again: the host is as it was.
    let mut plain = moved.clone();
    plain.host_changes.clear();
    machines.adjust(&plain, None).await.unwrap();
    assert_eq!(host.halt_poll_ns(), "200000");
    assert_eq!(host.allowed(), "");
    assert_eq!(host.journals(), 0);

    machines.get("a").unwrap().force_stop().await.unwrap();
    if b_runs {
        machines.get("b").unwrap().force_stop().await.unwrap();
    }
}
