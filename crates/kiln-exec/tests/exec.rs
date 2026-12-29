//! Applying and undoing host changes against a fake `/sys` and `/proc`,
//! with a failure or a crash injected at every write.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use kiln_exec::{ExecError, Faults, Host, adopt, apply, recover};
use kiln_plan::{HostChange, HostChangeEntry};

fn put(root: &Path, rel: &str, value: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, value).unwrap();
}

/// A small host: 8 CPUs, a few IRQs, one device already on vfio-pci.
fn fake_host() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    put(r, "proc/sys/kernel/random/boot_id", "boot-1\n");
    put(r, "sys/module/kvm/parameters/halt_poll_ns", "200000\n");
    for cpu in 0..8 {
        let d = format!("sys/devices/system/cpu/cpu{cpu}/cpufreq");
        put(r, &format!("{d}/scaling_governor"), "powersave\n");
        put(
            r,
            &format!("{d}/scaling_available_governors"),
            "performance powersave\n",
        );
    }
    for irq in [1, 9, 16, 24, 25, 30] {
        put(r, &format!("proc/irq/{irq}/smp_affinity_list"), "0-7\n");
    }
    put(r, "proc/irq/default_smp_affinity", "ff\n");
    // 0000:01:00.0 is on vfio-pci with legacy IRQ 30 and MSI 25.
    let dev = "sys/bus/pci/devices/0000:01:00.0";
    put(r, &format!("{dev}/irq"), "30\n");
    put(r, &format!("{dev}/msi_irqs/25"), "msix\n");
    fs::create_dir_all(r.join("sys/bus/pci/drivers/vfio-pci")).unwrap();
    std::os::unix::fs::symlink(
        r.join("sys/bus/pci/drivers/vfio-pci"),
        r.join(dev).join("driver"),
    )
    .unwrap();
    dir
}

/// Every file under the fake host, journals excluded.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.join("sys"), root.join("proc")];
    while let Some(dir) = stack.pop() {
        for e in fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            let t = e.file_type().unwrap();
            if t.is_symlink() {
                out.insert(
                    p.clone(),
                    format!("-> {}", fs::read_link(&p).unwrap().display()),
                );
            } else if t.is_dir() {
                out.insert(p.clone(), "<dir>".into());
                stack.push(p);
            } else {
                out.insert(p.clone(), fs::read_to_string(&p).unwrap().trim_end().into());
            }
        }
    }
    out
}

fn entry(id: &str, change: HostChange) -> HostChangeEntry {
    HostChangeEntry {
        id: id.into(),
        source: kiln_plan::ArgSource::Kiln.into(),
        change,
    }
}

fn changes() -> Vec<HostChangeEntry> {
    vec![
        entry(
            "kvm:halt_poll_ns",
            HostChange::KvmParam {
                name: "halt_poll_ns".into(),
                from: Some("200000".into()),
                to: "50000".into(),
            },
        ),
        entry(
            "cpu-governor",
            HostChange::CpuGovernor {
                cpus: "2-3".parse().unwrap(),
                from: Some("powersave".into()),
                to: "performance".into(),
            },
        ),
        entry(
            "irq-affinity",
            HostChange::IrqAffinity {
                cpus: "0-1".parse().unwrap(),
            },
        ),
    ]
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel))
        .unwrap()
        .trim_end()
        .into()
}

#[test]
fn applies_and_undoes_every_change() {
    let fake = fake_host();
    let root = fake.path();
    let journals = root.join("journal");
    let before = snapshot(root);
    let host = Host::new(root);

    let applied = apply(&host, &journals, "win11", &changes()).unwrap();
    assert_eq!(
        read(root, "sys/module/kvm/parameters/halt_poll_ns"),
        "50000"
    );
    assert_eq!(
        read(root, "sys/devices/system/cpu/cpu2/cpufreq/scaling_governor"),
        "performance"
    );
    assert_eq!(
        read(root, "sys/devices/system/cpu/cpu4/cpufreq/scaling_governor"),
        "powersave"
    );
    assert_eq!(read(root, "proc/irq/9/smp_affinity_list"), "0-1");
    // The VFIO device's IRQs stay where they are.
    assert_eq!(read(root, "proc/irq/25/smp_affinity_list"), "0-7");
    assert_eq!(read(root, "proc/irq/30/smp_affinity_list"), "0-7");
    assert_eq!(read(root, "proc/irq/default_smp_affinity"), "00000003");
    assert_eq!(
        applied.notes,
        ["中断：4 个移到 CPU 0-1，直通设备的 2 个留在原处"]
    );
    let journal = applied.journal().path().to_path_buf();
    assert!(journal.exists());
    // 1 + 2 governors + 4 IRQs + new IRQs + default
    assert_eq!(applied.journal().steps().len(), 9);
    // An IRQ allocated meanwhile gets the new default; one moved by
    // someone else since is theirs.
    put(root, "proc/irq/40/smp_affinity_list", "0-1\n");
    put(root, "proc/irq/41/smp_affinity_list", "5\n");
    let after_run = |root: &Path| {
        fs::remove_dir_all(root.join("proc/irq/40")).unwrap();
        fs::remove_dir_all(root.join("proc/irq/41")).unwrap();
    };

    // A second set of changes for the same owner waits for the first.
    let again = apply(&host, &journals, "win11", &changes()).unwrap_err();
    assert!(matches!(again.error, ExecError::JournalExists(_)));

    let undone = applied.rollback(&host);
    assert!(undone.complete, "{undone:?}");
    assert!(undone.warnings.is_empty(), "{undone:?}");
    assert_eq!(read(root, "proc/irq/40/smp_affinity_list"), "0-7");
    assert_eq!(read(root, "proc/irq/41/smp_affinity_list"), "5");
    after_run(root);
    assert_eq!(snapshot(root), before);
    assert!(!journal.exists());
}

/// How many writes a full apply makes.
fn writes_of_full_apply() -> usize {
    let fake = fake_host();
    let host = Host::new(fake.path());
    let applied = apply(&host, &fake.path().join("journal"), "vm", &changes()).unwrap();
    let n = host.writes_made();
    applied.rollback(&host);
    n
}

#[test]
fn a_failure_at_any_write_undoes_everything_before_it() {
    let total = writes_of_full_apply();
    assert_eq!(total, 8);
    // Writes 4-7 move IRQs; the kernel refusing one is not a failure
    // (`refused_irq_moves_are_skipped`).
    for n in (1..=total).filter(|n| !(4..=7).contains(n)) {
        let fake = fake_host();
        let root = fake.path();
        let before = snapshot(root);
        let host = Host::with_faults(
            root,
            Faults {
                fail_write: Some(n),
                ..Faults::default()
            },
        );
        let failed = apply(&host, &root.join("journal"), "vm", &changes()).unwrap_err();
        let undone = failed.undone.expect("undone after a failure");
        assert!(undone.complete, "write {n}: {undone:?}");
        assert_eq!(snapshot(root), before, "write {n}");
        assert!(fs::read_dir(root.join("journal")).unwrap().next().is_none());
    }
}

#[test]
fn refused_irq_moves_are_skipped() {
    for n in 4..=7 {
        let fake = fake_host();
        let root = fake.path();
        let before = snapshot(root);
        let host = Host::with_faults(
            root,
            Faults {
                fail_write: Some(n),
                ..Faults::default()
            },
        );
        let applied = apply(&host, &root.join("journal"), "vm", &changes()).unwrap();
        assert_eq!(
            applied.notes,
            [
                "中断：3 个移到 CPU 0-1，1 个不能移动（每 CPU 中断或由内核管理），直通设备的 2 个留在原处"
            ]
        );
        // One IRQ write fewer; new IRQs and the default as usual.
        assert_eq!(applied.journal().steps().len(), 8);
        assert!(applied.rollback(&host).complete);
        assert_eq!(snapshot(root), before);
    }
}

#[test]
fn a_crash_at_any_write_is_undone_by_recovery() {
    let total = writes_of_full_apply();
    for n in 1..=total {
        let fake = fake_host();
        let root = fake.path();
        let journals = root.join("journal");
        let before = snapshot(root);
        let host = Host::with_faults(
            root,
            Faults {
                crash_write: Some(n),
                ..Faults::default()
            },
        );
        let failed = apply(&host, &journals, "vm", &changes()).unwrap_err();
        assert_eq!(failed.error, ExecError::Crashed(n));
        assert!(failed.undone.is_none());
        if n > 1 {
            assert_ne!(snapshot(root), before, "write {n}: something changed");
        }

        // A new kilnd finds the journal and undoes it.
        let found = recover(&Host::new(root), &journals, |_| false);
        assert_eq!(found.len(), 1, "write {n}");
        let undone = found[0].1.as_ref().unwrap();
        assert!(
            undone.complete && undone.warnings.is_empty(),
            "write {n}: {undone:?}"
        );
        assert_eq!(snapshot(root), before, "write {n}");
        assert!(fs::read_dir(&journals).unwrap().next().is_none());
    }
}

#[test]
fn values_changed_by_others_are_left_alone() {
    let fake = fake_host();
    let root = fake.path();
    let host = Host::new(root);
    let applied = apply(&host, &root.join("journal"), "vm", &changes()).unwrap();
    put(root, "sys/module/kvm/parameters/halt_poll_ns", "1\n");
    let undone = applied.rollback(&host);
    assert!(undone.complete);
    assert_eq!(undone.warnings.len(), 1, "{undone:?}");
    assert!(undone.warnings[0].contains("保留不动"), "{undone:?}");
    assert_eq!(read(root, "sys/module/kvm/parameters/halt_poll_ns"), "1");
    assert_eq!(
        read(root, "sys/devices/system/cpu/cpu2/cpufreq/scaling_governor"),
        "powersave"
    );
}

#[test]
fn running_vms_keep_their_changes_and_reboots_void_journals() {
    let fake = fake_host();
    let root = fake.path();
    let journals = root.join("journal");
    let host = Host::new(root);
    drop(apply(&host, &journals, "running", &changes()[..1]).unwrap());

    // kilnd restarts: the VM still runs, so its journal is kept and taken over.
    assert!(recover(&host, &journals, |vm| vm == "running").is_empty());
    assert_eq!(
        read(root, "sys/module/kvm/parameters/halt_poll_ns"),
        "50000"
    );
    let adopted = adopt(&host, &journals, "running").unwrap().unwrap();
    assert!(adopt(&host, &journals, "other").unwrap().is_none());
    assert!(adopted.rollback(&host).complete);
    assert_eq!(
        read(root, "sys/module/kvm/parameters/halt_poll_ns"),
        "200000"
    );

    // After a reboot nothing in the journal is in effect: it is dropped
    // without touching the (new) values.
    drop(apply(&host, &journals, "vm", &changes()[..1]).unwrap());
    put(root, "proc/sys/kernel/random/boot_id", "boot-2\n");
    put(root, "sys/module/kvm/parameters/halt_poll_ns", "200000\n");
    let found = recover(&host, &journals, |_| false);
    assert_eq!(found.len(), 1);
    assert!(found[0].1.as_ref().unwrap().complete);
    assert!(fs::read_dir(&journals).unwrap().next().is_none());
}

#[test]
fn bad_changes_are_refused_before_anything_happens() {
    let fake = fake_host();
    let root = fake.path();
    let before = snapshot(root);
    let host = Host::new(root);
    for bad in [
        HostChange::KvmParam {
            name: "../../../etc/passwd".into(),
            from: None,
            to: "x".into(),
        },
        HostChange::KvmParam {
            name: "no_such_param".into(),
            from: None,
            to: "1".into(),
        },
        HostChange::CpuGovernor {
            cpus: "1".parse().unwrap(),
            from: None,
            to: "schedutil".into(),
        },
        HostChange::IrqAffinity {
            cpus: kiln_spec::CpuList::new([]),
        },
    ] {
        let failed = apply(&host, &root.join("journal"), "vm", &[entry("bad", bad)]).unwrap_err();
        assert!(matches!(failed.error, ExecError::Invalid(_)), "{failed:?}");
        assert_eq!(snapshot(root), before);
    }
    let failed = apply(&host, &root.join("journal"), "../x", &changes()).unwrap_err();
    assert!(matches!(failed.error, ExecError::Invalid(_)));
}

/// What the kernel does on the writes VFIO binding makes, enough for the
/// fake tree: `.native` names the driver a device binds to by itself.
fn fake_kernel(root: &Path, path: &str, value: &str) {
    let dev = |a: &str| root.join(format!("sys/bus/pci/devices/{a}"));
    let drivers = root.join("sys/bus/pci/drivers");
    let bind = |a: &str, d: &str| {
        std::os::unix::fs::symlink(drivers.join(d), dev(a).join("driver")).unwrap();
        std::os::unix::fs::symlink(dev(a), drivers.join(d).join(a)).unwrap();
    };
    match path {
        "modprobe" => {
            fs::create_dir_all(drivers.join(value)).unwrap();
            fs::write(drivers.join(value).join("unbind"), "").unwrap();
            // What comes with it (and what QEMU loads later), unused.
            for m in ["vfio_pci", "vfio_pci_core", "vfio_iommu_type1", "vfio"] {
                let sys = root.join("sys/module").join(m);
                fs::create_dir_all(&sys).unwrap();
                fs::write(sys.join("refcnt"), "0\n").unwrap();
            }
        }
        "modprobe -r" => {
            let _ = fs::remove_dir_all(drivers.join(value));
            let module = value.replace('-', "_");
            fs::remove_dir_all(root.join("sys/module").join(&module)).unwrap();
            if module == "vfio_pci" {
                fs::remove_dir_all(root.join("sys/module/vfio_pci_core")).unwrap();
            }
        }
        "/sys/bus/pci/drivers_probe" => {
            // Trigger files keep no value.
            fs::write(root.join("sys/bus/pci/drivers_probe"), "").unwrap();
            if dev(value).join("driver").exists() {
                return;
            }
            let ov = fs::read_to_string(dev(value).join("driver_override")).unwrap();
            let want = match ov.trim() {
                "(null)" => fs::read_to_string(dev(value).join(".native")).ok(),
                other => Some(other.to_string()),
            };
            if let Some(d) = want.map(|d| d.trim().to_string())
                && drivers.join(&d).is_dir()
            {
                bind(value, &d);
            }
        }
        p if p.ends_with("/driver/unbind") => {
            let link = dev(value).join("driver");
            let d = fs::read_link(&link).unwrap();
            fs::write(d.join("unbind"), "").unwrap();
            fs::remove_file(d.join(value)).unwrap();
            fs::remove_file(link).unwrap();
        }
        p if p.ends_with("/driver_override") && value.trim().is_empty() => {
            fs::write(root.join(p.trim_start_matches('/')), "(null)\n").unwrap();
        }
        _ => {}
    }
}

/// A GPU without a driver and its audio function on snd_hda_intel, like
/// this project's RTX 4060; vfio-pci is not loaded yet.
fn gpu_host() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    put(r, "proc/sys/kernel/random/boot_id", "boot-1\n");
    put(r, "sys/bus/pci/drivers/snd_hda_intel/unbind", "");
    // Loaded snd_hda_intel; VFIO is not loaded.
    put(r, "sys/module/snd_hda_intel/refcnt", "1\n");
    for (a, native) in [
        ("0000:02:00.0", None),
        ("0000:02:00.1", Some("snd_hda_intel")),
    ] {
        let d = format!("sys/bus/pci/devices/{a}");
        put(r, &format!("{d}/driver_override"), "(null)\n");
        if let Some(n) = native {
            put(r, &format!("{d}/.native"), n);
            std::os::unix::fs::symlink(
                r.join("sys/bus/pci/drivers").join(n),
                r.join(&d).join("driver"),
            )
            .unwrap();
            std::os::unix::fs::symlink(r.join(&d), r.join("sys/bus/pci/drivers").join(n).join(a))
                .unwrap();
        }
    }
    put(r, "sys/bus/pci/drivers_probe", "");
    fs::create_dir_all(r.join("proc/1/fd")).unwrap();
    dir
}

fn gpu_changes() -> Vec<HostChangeEntry> {
    ["0000:02:00.0", "0000:02:00.1"]
        .into_iter()
        .map(|a| {
            entry(
                &format!("vfio:{a}"),
                HostChange::VfioBind {
                    address: a.into(),
                    from_driver: None,
                    force: false,
                },
            )
        })
        .collect()
}

fn driver(root: &Path, a: &str) -> Option<String> {
    fs::read_link(root.join(format!("sys/bus/pci/devices/{a}/driver")))
        .ok()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
}

#[test]
fn devices_move_to_vfio_and_back() {
    let fake = gpu_host();
    let root = fake.path();
    let before = snapshot(root);
    let host = Host::new(root).with_kernel(fake_kernel);
    let applied = apply(&host, &root.join("journal"), "win11", &gpu_changes()).unwrap();
    assert_eq!(driver(root, "0000:02:00.0").as_deref(), Some("vfio-pci"));
    assert_eq!(driver(root, "0000:02:00.1").as_deref(), Some("vfio-pci"));
    assert_eq!(
        applied.notes,
        [
            "0000:02:00.0：没有驱动 → vfio-pci",
            "0000:02:00.1：snd_hda_intel → vfio-pci"
        ]
    );
    // modprobe, then override + probe, then override + unbind + probe.
    assert_eq!(host.writes_made(), 6);
    let undone = applied.rollback(&host);
    assert!(undone.complete && undone.warnings.is_empty(), "{undone:?}");
    assert_eq!(driver(root, "0000:02:00.0"), None);
    assert_eq!(
        driver(root, "0000:02:00.1").as_deref(),
        Some("snd_hda_intel")
    );
    assert_eq!(snapshot(root), before);
}

#[test]
fn vfio_binding_survives_a_failure_or_crash_anywhere() {
    for n in 1..=6 {
        for crash in [false, true] {
            let fake = gpu_host();
            let root = fake.path();
            let journals = root.join("journal");
            let before = snapshot(root);
            let faults = if crash {
                Faults {
                    crash_write: Some(n),
                    ..Faults::default()
                }
            } else {
                Faults {
                    fail_write: Some(n),
                    ..Faults::default()
                }
            };
            let host = Host::with_faults(root, faults).with_kernel(fake_kernel);
            let failed = apply(&host, &journals, "win11", &gpu_changes()).unwrap_err();
            if crash {
                assert!(failed.undone.is_none());
                let found = recover(&Host::new(root).with_kernel(fake_kernel), &journals, |_| {
                    false
                });
                let undone = found[0].1.as_ref().unwrap();
                assert!(
                    undone.complete && undone.warnings.is_empty(),
                    "crash {n}: {undone:?}"
                );
            } else {
                let undone = failed.undone.unwrap();
                assert!(
                    undone.complete && undone.warnings.is_empty(),
                    "fail {n}: {undone:?}"
                );
            }
            assert_eq!(snapshot(root), before, "crash={crash} write {n}");
        }
    }
}

#[test]
fn devices_in_use_by_host_processes_are_not_taken() {
    let fake = gpu_host();
    let root = fake.path();
    fs::create_dir_all(root.join("sys/bus/pci/devices/0000:02:00.0/drm/card1")).unwrap();
    fs::create_dir_all(root.join("proc/4242/fd")).unwrap();
    put(root, "proc/4242/comm", "kwin_wayland\n");
    std::os::unix::fs::symlink("/dev/dri/card1", root.join("proc/4242/fd/7")).unwrap();
    let before = snapshot(root);
    let host = Host::new(root).with_kernel(fake_kernel);
    let failed = apply(&host, &root.join("journal"), "win11", &gpu_changes()).unwrap_err();
    assert!(
        failed.error.to_string().contains("kwin_wayland（4242）"),
        "{}",
        failed.error
    );
    assert_eq!(snapshot(root), before);

    // Not allowed to see what the process has open: that is told.
    use std::os::unix::fs::PermissionsExt;
    let fds = root.join("proc/4242/fd");
    let mode = |m| fs::set_permissions(&fds, fs::Permissions::from_mode(m)).unwrap();
    mode(0o400);
    if fs::read_link(fds.join("7")).is_ok() {
        return; // root may see everything
    }
    let applied = apply(&host, &root.join("journal"), "win11", &gpu_changes()).unwrap();
    mode(0o700);
    assert!(
        applied.warnings[0].contains("CAP_SYS_PTRACE"),
        "{:?}",
        applied.warnings
    );
    assert!(applied.rollback(&host).complete);
    assert_eq!(snapshot(root), before);
}

/// The plan looked before the services ran; what the host still uses when
/// the device is about to move stops the start, unless it is forced.
#[test]
fn a_device_the_host_still_uses_is_not_taken() {
    let fake = gpu_host();
    let root = fake.path();
    let screen = "sys/class/drm/card1-DP-1";
    put(root, &format!("{screen}/status"), "connected\n");
    put(root, &format!("{screen}/enabled"), "enabled\n");
    std::os::unix::fs::symlink(
        "../../devices/pci0000:00/0000:00:01.1/0000:02:00.0/drm/card1",
        root.join("sys/class/drm/card1"),
    )
    .unwrap();
    let before = snapshot(root);
    let host = Host::new(root).with_kernel(fake_kernel);
    let failed = apply(&host, &root.join("journal"), "win11", &gpu_changes()).unwrap_err();
    let said = failed.error.to_string();
    assert!(said.contains("正在显示画面（DP-1）"), "{said}");
    assert_eq!(snapshot(root), before);

    let mut forced = gpu_changes();
    for entry in &mut forced {
        if let HostChange::VfioBind { force, .. } = &mut entry.change {
            *force = true;
        }
    }
    let applied = apply(&host, &root.join("journal"), "win11", &forced).unwrap();
    assert_eq!(driver(root, "0000:02:00.0").as_deref(), Some("vfio-pci"));
    assert!(applied.rollback(&host).complete);
    assert_eq!(snapshot(root), before);
}

/// systemd units in memory: a unit's `AllowedCPUs`, or `on` for a service.
#[derive(Clone, Default)]
struct FakeUnits(std::sync::Arc<std::sync::Mutex<BTreeMap<String, String>>>);

impl FakeUnits {
    fn get(&self, unit: &str) -> String {
        let units = self.0.lock().unwrap();
        units.get(unit).cloned().unwrap_or_default()
    }

    fn put(&self, unit: &str, value: &str) {
        self.0.lock().unwrap().insert(unit.into(), value.into());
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
    fn start_scope(&self, _: &str, _: &str, _: &[u32]) -> Result<(), String> {
        Ok(())
    }
    fn is_on(&self, service: &str) -> Result<bool, String> {
        Ok(self.get(service) == "on")
    }
    fn start(&self, service: &str) -> Result<(), String> {
        if self.get(service) == "broken" {
            return Err("屏幕还亮着".into());
        }
        self.put(service, "on");
        Ok(())
    }
    fn stop(&self, service: &str) -> Result<(), String> {
        match self.get(service).as_str() {
            "on" => self.put(service, ""),
            "stuck" => return Err("卡住了".into()),
            _ => {}
        }
        Ok(())
    }
}

fn service(unit: &str) -> HostChangeEntry {
    let change = HostChange::Service { unit: unit.into() };
    entry(&format!("service:{unit}"), change)
}

#[test]
fn services_are_started_and_stopped_again() {
    const UNIT: &str = "kiln-gpu.service";
    let fake = fake_host();
    let root = fake.path();
    let journals = root.join("journal");
    let units = FakeUnits::default();
    let host = Host::new(root).with_units(units.clone());

    let applied = apply(&host, &journals, "vm", &[service(UNIT)]).unwrap();
    assert_eq!(units.get(UNIT), "on");
    assert_eq!(applied.notes, ["服务 kiln-gpu.service 已启动"]);
    assert!(applied.rollback(&host).complete);
    assert_eq!(units.get(UNIT), "");

    // Someone else has it on: it is left alone, afterwards too.
    units.put(UNIT, "on");
    let applied = apply(&host, &journals, "vm", &[service(UNIT)]).unwrap();
    assert!(applied.journal().steps().is_empty());
    assert!(applied.rollback(&host).complete);
    assert_eq!(units.get(UNIT), "on");

    // It cannot start: the reason is told, and what came before is undone.
    units.put(UNIT, "broken");
    let mut changes = changes();
    changes.push(service(UNIT));
    let before = snapshot(root);
    let failed = apply(&host, &journals, "vm", &changes).unwrap_err();
    assert_eq!(
        failed.error.to_string(),
        "服务 kiln-gpu.service 没能启动：屏幕还亮着"
    );
    assert!(failed.undone.unwrap().complete);
    assert_eq!(snapshot(root), before);

    // Its stop commands fail but it is off: told, and nothing is left to do.
    units.put(UNIT, "");
    let applied = apply(&host, &journals, "vm", &[service(UNIT)]).unwrap();
    units.put(UNIT, "stuck");
    let undone = applied.rollback(&host);
    assert!(undone.complete);
    assert!(undone.warnings[0].contains("卡住了"), "{undone:?}");

    // Only units made for Kiln.
    for bad in ["sshd.service", "kiln-x.socket", "../kiln-x.service"] {
        let failed = apply(&host, &journals, "vm", &[service(bad)]).unwrap_err();
        assert!(matches!(failed.error, ExecError::Invalid(_)), "{failed:?}");
    }
    assert_eq!(fs::read_dir(&journals).unwrap().count(), 0);
}

#[test]
fn a_crash_around_a_service_leaves_it_off() {
    for n in 1..=2 {
        let fake = fake_host();
        let root = fake.path();
        let journals = root.join("journal");
        let units = FakeUnits::default();
        let faults = Faults {
            crash_write: Some(n),
            ..Faults::default()
        };
        let host = Host::with_faults(root, faults).with_units(units.clone());
        let two = [service("kiln-a.service"), service("kiln-b.service")];
        apply(&host, &journals, "vm", &two).unwrap_err();
        let host = Host::new(root).with_units(units.clone());
        let undone = recover(&host, &journals, |_| false).remove(0).1.unwrap();
        assert!(undone.complete && undone.warnings.is_empty(), "{undone:?}");
        assert_eq!(units.get("kiln-a.service"), "", "crash {n}");
        assert_eq!(units.get("kiln-b.service"), "", "crash {n}");
    }
}

fn isolate() -> Vec<HostChangeEntry> {
    vec![entry(
        "isolate-host",
        HostChange::IsolateHost {
            allowed_cpus: "16-31".parse().unwrap(),
            units: vec![
                "init.scope".into(),
                "system.slice".into(),
                "user.slice".into(),
            ],
        },
    )]
}

#[test]
fn host_units_are_kept_off_vm_cpus_and_released() {
    let fake = fake_host();
    let root = fake.path();
    let units = FakeUnits::default();
    // One unit already had a limit of its own.
    units
        .0
        .lock()
        .unwrap()
        .insert("user.slice".into(), "0-31".into());
    let host = Host::new(root).with_units(units.clone());
    let applied = apply(&host, &root.join("journal"), "win11", &isolate()).unwrap();
    assert_eq!(
        applied.notes,
        ["宿主机进程（init.scope、system.slice、user.slice）限制在 CPU 16-31"]
    );
    for u in ["init.scope", "system.slice", "user.slice"] {
        assert_eq!(units.0.lock().unwrap()[u], "16-31");
    }
    assert!(applied.rollback(&host).complete);
    let now = units.0.lock().unwrap().clone();
    assert_eq!(now["init.scope"], "");
    assert_eq!(now["user.slice"], "0-31");

    // Without systemd it cannot be done, and nothing is left behind.
    let failed = apply(&Host::new(root), &root.join("journal"), "win11", &isolate()).unwrap_err();
    assert!(
        failed.error.to_string().contains("没有连上 systemd"),
        "{}",
        failed.error
    );
}

#[test]
fn unit_limits_survive_a_failure_or_crash_anywhere() {
    for n in 1..=3 {
        for crash in [false, true] {
            let fake = fake_host();
            let root = fake.path();
            let journals = root.join("journal");
            let units = FakeUnits::default();
            let faults = Faults {
                crash_write: crash.then_some(n),
                fail_write: (!crash).then_some(n),
            };
            let host = Host::with_faults(root, faults).with_units(units.clone());
            let failed = apply(&host, &journals, "win11", &isolate()).unwrap_err();
            let undone = if crash {
                let host = Host::new(root).with_units(units.clone());
                recover(&host, &journals, |_| false).remove(0).1.unwrap()
            } else {
                failed.undone.unwrap()
            };
            assert!(
                undone.complete && undone.warnings.is_empty(),
                "{n} {crash}: {undone:?}"
            );
            assert!(
                units.0.lock().unwrap().values().all(String::is_empty),
                "{n} {crash}: {:?}",
                units.0.lock().unwrap()
            );
        }
    }
}

/// The real D-Bus code, against the user's own systemd: a scope with a
/// `sleep` in it, its AllowedCPUs set and lifted. Skipped without a user
/// session bus (CI).
#[test]
fn user_systemd_scopes_and_allowed_cpus() {
    let Ok(systemd) = kiln_exec::Systemd::session() else {
        eprintln!("skipped: no user session bus");
        return;
    };
    use kiln_exec::Units;
    let mut sleep = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let scope = format!("kiln-test-{}.scope", sleep.id());
    let started = systemd.start_scope(&scope, "Kiln test", &[sleep.id()]);
    if let Err(e) = &started
        && e.contains("org.freedesktop.DBus.Error.ServiceUnknown")
    {
        eprintln!("skipped: no user systemd ({e})");
        sleep.kill().unwrap();
        sleep.wait().unwrap();
        return;
    }
    started.unwrap();
    let cgroup = fs::read_to_string(format!("/proc/{}/cgroup", sleep.id())).unwrap();
    assert!(
        cgroup.contains(&format!("machine.slice/{scope}")),
        "{cgroup}"
    );
    assert_eq!(systemd.allowed_cpus(&scope).unwrap(), "");
    systemd.set_allowed_cpus(&scope, "0-1").unwrap();
    assert_eq!(systemd.allowed_cpus(&scope).unwrap(), "0-1");
    systemd.set_allowed_cpus(&scope, "").unwrap();
    assert_eq!(systemd.allowed_cpus(&scope).unwrap(), "");
    sleep.kill().unwrap();
    sleep.wait().unwrap();
}

/// The real D-Bus code for services, against the user's own systemd: unit
/// files that exist only until the next login. Skipped without one (CI).
#[test]
fn user_systemd_services() {
    use kiln_exec::Units;
    let systemd = kiln_exec::Systemd::session();
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("systemd/user"));
    let (Ok(systemd), Some(dir)) = (systemd, dir) else {
        eprintln!("skipped: no user session bus");
        return;
    };
    let name = |what: &str| format!("kiln-test{}-{what}.service", std::process::id());
    match systemd.start(&name("none")) {
        Err(e) if e.contains("not found") => {}
        other => {
            eprintln!("skipped: no user systemd ({other:?})");
            return;
        }
    }
    struct Files(Vec<PathBuf>);
    impl Drop for Files {
        fn drop(&mut self) {
            for f in &self.0 {
                let _ = fs::remove_file(f);
            }
        }
    }
    let mut files = Files(Vec::new());
    fs::create_dir_all(&dir).unwrap();
    let mut unit = |what: &str, lines: &str| {
        let path = dir.join(name(what));
        let head = "[Service]\nType=oneshot\nRemainAfterExit=yes\nNotifyAccess=all\n";
        fs::write(&path, format!("{head}{lines}\n")).unwrap();
        files.0.push(path);
        name(what)
    };

    // Slow enough that a reply before it is done would be noticed.
    let good = unit("good", "ExecStart=/bin/sleep 0.5\nExecStop=/bin/sleep 0.5");
    assert!(!systemd.is_on(&good).unwrap());
    systemd.stop(&good).unwrap();
    systemd.start(&good).unwrap();
    assert!(systemd.is_on(&good).unwrap());
    systemd.stop(&good).unwrap();
    assert!(!systemd.is_on(&good).unwrap());

    let says = "ExecStart=/bin/sh -c 'systemd-notify --status=\"屏幕还亮着\"; exit 1'";
    let says = unit("says", says);
    let e = systemd.start(&says).unwrap_err();
    assert_eq!(e, format!("屏幕还亮着（详细记录：journalctl -u {says}）"));
    assert!(!systemd.is_on(&says).unwrap());
    // It failed: stopping it has nothing to do.
    systemd.stop(&says).unwrap();

    // What cleans up after a failed start has the last word, and is done
    // before the failure is told.
    let tidies = unit(
        "tidies",
        "ExecStart=/bin/false\n\
         ExecStopPost=/bin/sh -c 'sleep 0.5; systemd-notify --status=\"屏幕还亮着；已还原\"'",
    );
    let e = systemd.start(&tidies).unwrap_err();
    assert_eq!(
        e,
        format!("屏幕还亮着；已还原（详细记录：journalctl -u {tidies}）")
    );
    systemd.stop(&tidies).unwrap();

    let mute = unit("mute", "ExecStart=/bin/false");
    let e = systemd.start(&mute).unwrap_err();
    assert!(e.starts_with("它的启动命令失败了"), "{e}");

    let stays = unit("stop", "ExecStart=/bin/true\nExecStopPost=/bin/false");
    systemd.start(&stays).unwrap();
    let e = systemd.stop(&stays).unwrap_err();
    assert!(e.starts_with("它的停止命令失败了"), "{e}");
    assert!(!systemd.is_on(&stays).unwrap());
    for failed in [&says, &tidies, &mute, &stays] {
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "reset-failed", failed])
            .status();
    }
}
