//! Snapshot tests: fixed configurations on fixed hosts give fixed plans.
//! After an intended change, review and accept with
//! `INSTA_UPDATE=always cargo test -p kiln-plan` (or `cargo insta review`).

use std::path::PathBuf;

use kiln_hostinfo::{CpuInfo, CpuVendor, HostInfo, KvmInfo, LogicalCpu, MemoryInfo};
use kiln_plan::{HostChange, Level, Plan, PlanContext, PluginOp, PluginOutput, apply_plugin, plan};

fn fixture(rel: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn ryzen() -> HostInfo {
    serde_json::from_str(&fixture("hosts/ryzen-7945hx-rtx4060.json")).unwrap()
}

/// A small Intel laptop: 2 cores / 4 threads, no IOMMU, no firmware
/// descriptors, KVM present.
fn small_intel() -> HostInfo {
    let cpus = (0..4)
        .map(|id| LogicalCpu {
            id,
            online: true,
            core: id / 2,
            siblings: vec![id / 2 * 2, id / 2 * 2 + 1],
            l3: vec![0, 1, 2, 3],
            ..Default::default()
        })
        .collect();
    HostInfo {
        cpu: CpuInfo {
            vendor: CpuVendor::Intel,
            model_name: "Small Intel".into(),
            flags: vec!["vmx".into()],
            scaling_driver: None,
            cpus,
        },
        memory: MemoryInfo {
            total_mib: 8192,
            ..Default::default()
        },
        kvm: KvmInfo {
            available: true,
            module: Some("kvm_intel".into()),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn spec(name: &str) -> kiln_spec::VmSpec {
    kiln_spec::parse(&fixture(&format!("specs/{name}.toml"))).unwrap()
}

fn errors(p: &Plan) -> Vec<&str> {
    p.notes
        .iter()
        .filter(|n| n.level == Level::Error)
        .map(|n| n.code.as_str())
        .collect()
}

fn arg(p: &Plan, id: &str) -> String {
    p.arg(id)
        .and_then(|a| a.value.as_ref())
        .map(|v| v.to_string())
        .unwrap_or_else(|| panic!("no arg {id}"))
}

#[test]
fn win11_on_ryzen() {
    let p = plan(&spec("win11"), &ryzen(), &PlanContext::default());
    assert!(p.ok, "{:#?}", p.notes);
    insta::assert_json_snapshot!(p);
}

#[test]
fn linux_minimal_on_ryzen() {
    let p = plan(&spec("linux-minimal"), &ryzen(), &PlanContext::default());
    assert!(p.ok, "{:#?}", p.notes);
    assert!(p.identity.temporary);
    insta::assert_json_snapshot!(p);
}

#[test]
fn win11_on_small_intel_reports_every_problem() {
    let p = plan(&spec("win11"), &small_intel(), &PlanContext::default());
    assert!(!p.ok);
    assert_eq!(
        errors(&p),
        [
            "firmware.not_found",
            "pci.no_iommu",
            "pci.not_found",
            "pci.not_found"
        ]
    );
    insta::assert_json_snapshot!(p.notes);
}

/// The acceptance check for M1: the parts of the plan Kiln is responsible
/// for match what the old vm-studio actually ran for this VM (its last
/// launch log), apart from the differences listed in the comments.
#[test]
fn win11_matches_old_vm_studio() {
    let p = plan(&spec("win11"), &ryzen(), &PlanContext::default());

    assert_eq!(arg(&p, "smp"), "16,sockets=1,cores=8,threads=2");
    assert_eq!(arg(&p, "m"), "8192M");
    assert_eq!(
        arg(&p, "object:kiln-ram"),
        "memory-backend-ram,id=kiln-ram,size=8192M,prealloc=on"
    );
    assert_eq!(arg(&p, "overcommit"), "cpu-pm=on");
    assert_eq!(arg(&p, "uuid"), "2bbcd6c2-ccd0-49e8-8cdf-d999f0caa7e5");
    assert_eq!(arg(&p, "rtc"), "base=localtime,driftfix=slew");
    for g in [
        "global:kvm-pit.lost_tick_policy",
        "global:ICH9-LPC.disable_s3",
        "global:ICH9-LPC.disable_s4",
    ] {
        assert!(p.arg(g).is_some(), "{g}");
    }

    // Same placement as the old config: vCPUs on CCD0 (0-15), the rest of
    // QEMU and the host on CCD1 (16-31).
    assert_eq!(p.placement.vcpus, (0..16).collect::<Vec<_>>());
    assert_eq!(p.placement.emulator.as_ref().unwrap().to_string(), "16-31");
    assert_eq!(p.placement.nice, Some(-10));
    assert_eq!(p.placement.l3_domains, 1);

    // Old: host,migratable=off,…,invtsc=on,…,topoext=on,host-cache-info=on,l3-cache=off.
    // Difference: the old run had no Hyper-V enlightenments at all (they
    // were switched off together with the hypervisor bit); Kiln enables
    // QEMU's recommended set for Windows.
    let cpu = arg(&p, "cpu");
    for want in [
        "host",
        "migratable=off",
        "topoext=on",
        "invtsc=on",
        "host-cache-info=on",
        "l3-cache=off",
        "hv-relaxed=on",
        "hv-stimer-direct=on",
        "hv-avic=on",
    ] {
        assert!(cpu.split(',').any(|o| o == want), "{want} missing in {cpu}");
    }
    assert!(!cpu.contains("kvm=off") && !cpu.contains("hypervisor=off"));

    // Same firmware image, secure boot on, SMM required by that image.
    assert!(
        arg(&p, "blockdev:kiln-fw-code")
            .contains("filename=/usr/share/edk2/x64/OVMF_CODE.secboot.4m.fd")
    );
    assert!(p.arg("global:cfi.pflash01.secure").is_some());
    assert!(arg(&p, "machine").starts_with("q35,accel=kvm,smm=on,vmport=off,hpet=off"));

    // GPU and its audio function: one multi-function device on one port.
    let gpu = arg(&p, "kiln-hostdev-0000-01-00-0");
    let audio = arg(&p, "kiln-hostdev-0000-01-00-1");
    assert!(
        gpu.contains("host=0000:01:00.0")
            && gpu.contains("addr=0x0.0")
            && gpu.contains("multifunction=on"),
        "{gpu}"
    );
    let bus = |s: &str| {
        s.split(',')
            .find(|o| o.starts_with("bus="))
            .unwrap()
            .to_string()
    };
    assert_eq!(bus(&gpu), bus(&audio));
    assert!(audio.contains("addr=0x0.1"));

    // NVMe disk without host cache, native AIO, discard passed through.
    let file = arg(&p, "blockdev:disk0-file");
    for want in [
        "cache.direct=on",
        "aio=native",
        "discard=unmap",
        "filename=/var/lib/libvirt/images/win11/win11.qcow2",
    ] {
        assert!(file.contains(want), "{want} missing in {file}");
    }
    assert!(arg(&p, "disk0").starts_with("nvme,id=disk0,drive=disk0-fmt,serial="));
    assert!(arg(&p, "disk0").ends_with("bootindex=1"));

    // User networking with the SSH forward; the disabled bridge NIC is left out.
    assert_eq!(
        arg(&p, "netdev:net0"),
        "user,id=net0,hostfwd=tcp:127.0.0.1:2222-:22"
    );
    assert!(arg(&p, "net0").starts_with("e1000e,"));
    assert!(p.arg("net1").is_none());

    // TPM 2.0 through swtpm.
    assert!(p.arg("kiln-tpm-crb").is_some());
    assert_eq!(p.helpers[0].name, "swtpm");

    // The mouse dongle on port 1; the absent keyboard (optional) is skipped.
    assert_eq!(
        arg(&p, "usb1"),
        "usb-host,id=usb1,bus=kiln-xhci.0,vendorid=0x373b,productid=0x101b,port=1"
    );
    assert!(p.arg("usb0").is_none());

    // Host tuning as in the old run: host slices and IRQs on 16-31.
    // halt_poll_ns and the governor already have the wanted values on this
    // host, and the GPU is already bound to vfio-pci, so nothing to change there.
    assert_eq!(
        p.host_changes,
        [
            HostChange::IsolateHost {
                allowed_cpus: "16-31".parse().unwrap(),
                units: vec![
                    "init.scope".into(),
                    "system.slice".into(),
                    "user.slice".into()
                ],
            },
            HostChange::IrqAffinity {
                cpus: "16-31".parse().unwrap()
            },
        ]
    );
}

#[test]
fn plugin_edits_are_applied_and_tagged() {
    let mut p = plan(&spec("linux-minimal"), &ryzen(), &PlanContext::default());
    let out: PluginOutput = serde_json::from_value(serde_json::json!({
        "protocol": 1,
        "ops": [
            {"op": "set_option", "arg": "cpu", "key": "pmu", "value": "off"},
            {"op": "add_arg", "id": "my-rng", "flag": "-device", "value": "virtio-rng-pci,id=my-rng", "after": "net0"},
            {"op": "remove_option", "arg": "rtc", "key": "base"},
            {"op": "note", "level": "info", "message": "hello"}
        ]
    }))
    .unwrap();
    apply_plugin(&mut p, "demo", out).unwrap();
    assert!(arg(&p, "cpu").ends_with("pmu=off"));
    assert_eq!(p.arg("cpu").unwrap().source, "kiln+plugin:demo");
    let pos = |id: &str| p.qemu.args.iter().position(|a| a.id == id).unwrap();
    assert_eq!(pos("my-rng"), pos("net0") + 1);
    assert_eq!(p.arg("my-rng").unwrap().source, "plugin:demo");
    assert!(
        p.qemu
            .argv
            .contains(&"virtio-rng-pci,id=my-rng".to_string())
    );
    assert_eq!(p.notes.last().unwrap().source, "plugin:demo");
}

#[test]
fn plugin_cannot_touch_managed_args_and_failures_change_nothing() {
    let mut p = plan(&spec("linux-minimal"), &ryzen(), &PlanContext::default());
    let before = p.clone();
    for ops in [
        serde_json::json!([{"op": "set_option", "arg": "cpu", "key": "x", "value": "1"}, {"op": "remove_arg", "arg": "qmp"}]),
        serde_json::json!([{"op": "add_arg", "id": "m2", "flag": "-monitor", "value": "stdio"}]),
        serde_json::json!([{"op": "set_option", "arg": "nope", "key": "x", "value": "1"}]),
        serde_json::json!([{"op": "add_arg", "id": "cpu", "flag": "-device"}]),
    ] {
        let out: PluginOutput =
            serde_json::from_value(serde_json::json!({"protocol": 1, "ops": ops})).unwrap();
        assert!(apply_plugin(&mut p, "bad", out).is_err());
        assert_eq!(p, before);
    }
    let wrong = PluginOutput {
        protocol: 99,
        ops: vec![PluginOp::RemoveArg { arg: "cpu".into() }],
    };
    assert!(apply_plugin(&mut p, "bad", wrong).is_err());
}

#[test]
fn plans_are_deterministic() {
    let (s, h, c) = (spec("win11"), ryzen(), PlanContext::default());
    assert_eq!(plan(&s, &h, &c), plan(&s, &h, &c));
}
