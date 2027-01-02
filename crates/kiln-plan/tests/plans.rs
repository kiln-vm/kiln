//! Snapshot tests: fixed configurations on fixed hosts give fixed plans.
//! After an intended change, review and accept with
//! `INSTA_UPDATE=always cargo test -p kiln-plan` (or `cargo insta review`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use kiln_hostinfo::{CpuInfo, CpuVendor, HostInfo, KvmInfo, LogicalCpu, MemoryInfo};
use kiln_plan::{
    HostChange, HostChangeEntry, ImageFormat, Level, Plan, PlanContext, PluginOutput, Resource,
    merge_plugin_output, plan,
};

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
            smt: None,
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
fn acpi_tables_are_passed_in_order() {
    let mut s = spec("win11");
    for f in ["/vm/battery.aml", "/vm/other.aml"] {
        s.acpi_tables.push(kiln_spec::AcpiTable { file: f.into() });
    }
    let p = plan(&s, &ryzen(), &PlanContext::default());
    assert!(errors(&p).is_empty(), "{:?}", p.notes);
    assert_eq!(arg(&p, "acpitable0"), "file=@{file:acpitable0}");
    assert_eq!(arg(&p, "acpitable1"), "file=@{file:acpitable1}");
    let path = |id: &str| match p.resource(id) {
        Some(Resource::File { path, .. }) => path.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(path("file:acpitable0"), "/vm/battery.aml");
    assert_eq!(path("file:acpitable1"), "/vm/other.aml");
    assert_eq!(p.arg("acpitable0").unwrap().flag, "-acpitable");
}

#[test]
fn bridges_are_checked_against_the_host() {
    let codes = |host: &HostInfo, br: &str| {
        let mut s = spec("linux-minimal");
        s.networks = vec![
            serde_json::from_value(serde_json::json!({"mode": "bridge", "bridge": br})).unwrap(),
        ];
        let p = plan(&s, host, &PlanContext::default());
        let mut c: Vec<String> = p
            .notes
            .iter()
            .map(|n| n.code.clone())
            .filter(|c| c.starts_with("network.bridge"))
            .collect();
        c.sort();
        c
    };
    let mut host = ryzen();
    host.bridge_allow = vec!["br0".into(), "br1".into()];
    host.bridge_deny = vec!["br1".into()];
    // A host snapshot without bridges: only bridge.conf is checked.
    assert!(codes(&host, "br0").is_empty());
    host.bridges = vec![
        kiln_hostinfo::HostBridge {
            name: "br0".into(),
            up: true,
            ports: vec![],
            allowed: true,
        },
        kiln_hostinfo::HostBridge {
            name: "br2".into(),
            up: false,
            ports: vec![],
            allowed: false,
        },
    ];
    assert!(codes(&host, "br0").is_empty());
    assert_eq!(
        codes(&host, "br1"),
        ["network.bridge_denied", "network.bridge_missing"]
    );
    assert_eq!(
        codes(&host, "br2"),
        ["network.bridge_down", "network.bridge_not_allowed"]
    );
}

#[test]
fn qemu_comes_from_the_vm_then_host_toml_then_kilnd() {
    let mut ctx = PlanContext {
        qemu_binary: "/kilnd/qemu".into(),
        ..PlanContext::default()
    };
    let mut s = spec("linux-minimal");
    assert_eq!(plan(&s, &ryzen(), &ctx).qemu.binary, "/kilnd/qemu");
    ctx.host_config.qemu.binary = Some("/host/qemu".into());
    assert_eq!(plan(&s, &ryzen(), &ctx).qemu.binary, "/host/qemu");
    s.qemu.binary = Some("/vm/qemu".into());
    assert_eq!(plan(&s, &ryzen(), &ctx).qemu.binary, "/vm/qemu");
}

#[test]
fn linux_minimal_on_ryzen() {
    let p = plan(&spec("linux-minimal"), &ryzen(), &PlanContext::default());
    assert!(p.ok, "{:#?}", p.notes);
    assert!(p.identity.temporary);
    insta::assert_json_snapshot!(p);
}

#[test]
fn the_guest_identity_is_what_the_arguments_say() {
    let mut s = spec("win11");
    s.identity.brand = Some("dell".into());
    let mut p = plan(&s, &ryzen(), &PlanContext::default());
    // Kiln's own values, as long as nothing changes them. The brand is for
    // the plugins to act on.
    let guest = p.guest_identity();
    assert_eq!(p.identity.brand.as_deref(), Some("dell"));
    assert_eq!(guest.uuid.as_deref(), Some(p.identity.uuid.as_str()));
    assert_eq!(guest.system.serial, Some(p.identity.serial.clone()));
    assert_eq!(guest.board.serial, Some(p.identity.board_serial.clone()));
    // net1 is switched off: the guest does not see it.
    assert_eq!(guest.macs.len(), 1);
    assert_eq!(guest.macs["net0"], p.identity.macs["net0"]);
    let serials = |g: &kiln_plan::GuestIdentity| -> BTreeMap<String, String> {
        let serial = |d: &kiln_plan::GuestPart| d.serial.clone().unwrap();
        g.disks
            .iter()
            .map(|(id, d)| (id.clone(), serial(d)))
            .collect()
    };
    assert_eq!(serials(&guest), p.identity.disk_serials);
    assert_eq!(guest.system.manufacturer, None);

    let (nic, disk) = (
        p.identity.macs.keys().next().unwrap().clone(),
        p.identity.disk_serials.keys().next().unwrap().clone(),
    );
    let edits: Vec<kiln_spec::ArgEdit> = serde_json::from_value(serde_json::json!([
        {"id": "uuid", "value": "00000000-0000-4000-8000-000000000001"},
        {"id": "smbios-type1", "set": {"manufacturer": "Acme, Inc.", "product": "A1", "family": "Rocket", "serial": "S1"}},
        {"flag": "-smbios", "value": "type=17,manufacturer=Initech,part=M1,serial=R1"},
        {"id": nic, "set": {"mac": "02:00:00:00:00:01"}},
        {"id": disk, "set": {"serial": "D1", "model": "Disk One"}},
    ]))
    .unwrap();
    kiln_plan::apply_arg_edits(&mut p, &edits, kiln_plan::SOURCE_CONFIG);
    let changed = p.guest_identity();
    assert_eq!(changed.system.manufacturer.as_deref(), Some("Acme, Inc."));
    assert_eq!(changed.family.as_deref(), Some("Rocket"));
    assert_eq!(changed.memory.product.as_deref(), Some("M1"));
    assert_eq!(changed.disks[&disk].product.as_deref(), Some("Disk One"));
    let numbers = changed.numbers();
    for (what, number) in [
        ("uuid".to_string(), "00000000-0000-4000-8000-000000000001"),
        ("serial".to_string(), "S1"),
        ("board serial".to_string(), p.identity.board_serial.as_str()),
        ("memory serial".to_string(), "R1"),
        (format!("{disk} serial"), "D1"),
        (format!("{nic} mac"), "02:00:00:00:00:01"),
    ] {
        assert!(numbers.contains(&(what, number)), "{number}: {numbers:?}");
    }
    // What Kiln worked out is as before.
    assert_eq!(p.identity.uuid, guest.uuid.unwrap());
}

#[test]
fn win11_on_small_intel_reports_every_problem() {
    let p = plan(&spec("win11"), &small_intel(), &PlanContext::default());
    assert!(!p.ok);
    assert_eq!(
        errors(&p),
        [
            // 16 vCPUs need 8 whole free cores; this host has 4 cores and
            // keeps one: exclusive VMs that do not fit are refused.
            "placement.no_free_cores",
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
    // The old setup kept the whole second CCD (16-31) for the host and
    // QEMU's other threads; as a host.toml that is `reserved = "16-31"`.
    let ctx = PlanContext {
        host_config: kiln_spec::parse_host("schema = 1\n[cpu]\nreserved = \"16-31\"").unwrap(),
        ..PlanContext::default()
    };
    let p = plan(&spec("win11"), &ryzen(), &ctx);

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
    assert!(arg(&p, "blockdev:kiln-fw-code").contains("filename=@{image:fw-code}"));
    assert!(matches!(
        p.resource("image:fw-code"),
        Some(Resource::Image { path, writable: false, .. })
            if path == "/usr/share/edk2/x64/OVMF_CODE.secboot.4m.fd"
    ));
    assert!(matches!(
        p.resource("state:fw-vars"),
        Some(Resource::StateFile { template: Some(t), .. })
            if t == "/usr/share/edk2/x64/OVMF_VARS.4m.fd"
    ));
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
        "filename=@{image:disk0}",
    ] {
        assert!(file.contains(want), "{want} missing in {file}");
    }
    assert_eq!(
        p.resource("image:disk0"),
        Some(&Resource::Image {
            id: kiln_plan::ResourceId::new("image:disk0").unwrap(),
            path: "/var/lib/libvirt/images/win11/win11.qcow2".into(),
            format: ImageFormat::Qcow2,
            writable: true,
            backing: None,
        })
    );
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
    // halt_poll_ns and the governor are listed even though the host has
    // the values already (VMs running together share them); the GPU is
    // already bound to vfio-pci, so nothing to change there.
    let changes: Vec<(&str, String, &HostChange)> = p
        .host_changes
        .iter()
        .map(|h| (h.id.as_str(), h.source.to_string(), &h.change))
        .collect();
    assert_eq!(
        changes,
        [
            (
                "isolate-host",
                "kiln".into(),
                &HostChange::IsolateHost {
                    allowed_cpus: "16-31".parse().unwrap(),
                    units: vec![
                        "init.scope".into(),
                        "system.slice".into(),
                        "user.slice".into()
                    ],
                }
            ),
            (
                "irq-affinity",
                "kiln".into(),
                &HostChange::IrqAffinity {
                    cpus: "16-31".parse().unwrap()
                }
            ),
            (
                "cpu-governor",
                "kiln".into(),
                &HostChange::CpuGovernor {
                    cpus: "0-15".parse().unwrap(),
                    from: Some("performance".into()),
                    to: "performance".into(),
                }
            ),
            (
                "kvm:halt_poll_ns",
                "kiln".into(),
                &HostChange::KvmParam {
                    name: "halt_poll_ns".into(),
                    from: Some("50000".into()),
                    to: "50000".into(),
                }
            ),
        ]
    );
}

/// Runs `edit` on the plan as JSON, the way a plugin sees it, and merges
/// the result. Paths are allowed under /assets/demo only.
fn run_plugin(p: &Plan, edit: impl FnOnce(&mut serde_json::Value)) -> Result<Plan, String> {
    let mut v = serde_json::to_value(p).unwrap();
    edit(&mut v);
    let out: PluginOutput =
        serde_json::from_value(serde_json::json!({"plan": v, "warnings": ["careful"]}))
            .map_err(|e| e.to_string())?;
    merge_plugin_output(p, out, "demo", &mut |path| {
        if path.starts_with("/assets/demo/") {
            Ok(path.to_string())
        } else {
            Err("不在 assets 里".into())
        }
    })
}

fn args(v: &mut serde_json::Value) -> &mut Vec<serde_json::Value> {
    v["qemu"]["args"].as_array_mut().unwrap()
}

fn find<'a>(v: &'a mut serde_json::Value, id: &str) -> &'a mut serde_json::Value {
    args(v).iter_mut().find(|a| a["id"] == id).unwrap()
}

#[test]
fn plugin_results_are_diffed_and_tagged() {
    let p = plan(&spec("linux-minimal"), &ryzen(), &PlanContext::default());
    let out = run_plugin(&p, |v| {
        find(v, "cpu")["value"] = serde_json::json!(format!("{},pmu=off", find(v, "cpu")["value"].as_str().unwrap()));
        let at = args(v).iter().position(|a| a["id"] == "net0").unwrap() + 1;
        args(v).insert(
            at,
            serde_json::json!({"id": "tag", "flag": "-smbios", "value": "type=3,asset=A-1", "source": "whatever"}),
        );
        args(v).insert(
            at,
            serde_json::json!({"id": "table", "flag": "-acpitable", "value": "file=@{demo:t}", "source": "kiln"}),
        );
        v["resources"].as_array_mut().unwrap().push(serde_json::json!({"kind": "file", "id": "demo:t", "path": "/assets/demo/t.aml"}));
        args(v).retain(|a| a["id"] != "kiln-tablet");
        v["host_changes"].as_array_mut().unwrap().push(serde_json::json!({
            "id": "kvm:halt_poll_ns", "source": "kiln",
            "change": {"kind": "kvm_param", "name": "halt_poll_ns", "from": "50000", "to": "0"}
        }));
    })
    .unwrap();

    assert!(arg(&out, "cpu").ends_with("pmu=off"));
    assert_eq!(
        out.arg("cpu").unwrap().source.to_string(),
        "kiln+plugin:demo"
    );
    assert_eq!(out.arg("rtc").unwrap().source.to_string(), "kiln");
    // Sources come from the diff, never from what the plugin wrote.
    assert_eq!(out.arg("tag").unwrap().source.to_string(), "plugin:demo");
    assert_eq!(out.arg("table").unwrap().source.to_string(), "plugin:demo");
    let pos = |id: &str| out.qemu.args.iter().position(|a| a.id == id).unwrap();
    assert_eq!(pos("table"), pos("net0") + 1);
    assert!(out.command_line().contains(&"type=3,asset=A-1".to_string()));
    assert_eq!(arg(&out, "table"), "file=@{demo:t}");
    assert!(matches!(out.resources.last(), Some(Resource::File { id, .. }) if id == "demo:t"));
    assert!(out.arg("kiln-tablet").is_none());
    assert_eq!(
        out.host_changes.last().unwrap().source.to_string(),
        "plugin:demo"
    );
    assert!(
        out.notes
            .iter()
            .any(|n| n.code == "plugin.warning" && n.message == "careful")
    );
    assert!(
        out.notes
            .iter()
            .any(|n| n.code == "plugin.removed" && n.message.contains("kiln-tablet"))
    );
    assert!(out.ok);

    // A plugin that changes nothing keeps every source, on a fresh plan
    // too, where Kiln built the option lists itself.
    let untouched = run_plugin(&p, |_| {}).unwrap();
    assert_eq!(untouched.qemu.args, p.qemu.args);
    assert_eq!(untouched.host_changes, p.host_changes);
    let win = plan(&spec("win11"), &ryzen(), &PlanContext::default());
    assert_eq!(run_plugin(&win, |_| {}).unwrap().qemu.args, win.qemu.args);

    // A second plugin run that changes nothing keeps every source.
    let again = run_plugin(&out, |_| {}).unwrap();
    assert_eq!(again.qemu.args, out.qemu.args);
}

#[test]
fn plugin_results_outside_the_rules_are_rejected() {
    let p = plan(&spec("win11"), &ryzen(), &PlanContext::default());
    type Edit = Box<dyn FnOnce(&mut serde_json::Value)>;
    let cases: Vec<(&str, Edit)> = vec![
        (
            "qmp",
            Box::new(|v| find(v, "qmp")["value"] = "tcp:0.0.0.0:4444".into()),
        ),
        ("qmp", Box::new(|v| args(v).retain(|a| a["id"] != "qmp"))),
        (
            "vnc",
            Box::new(|v| find(v, "vnc")["value"] = "0.0.0.0:0".into()),
        ),
        (
            "-monitor",
            Box::new(|v| {
                args(v).push(serde_json::json!({"id": "mon", "flag": "-monitor", "value": "stdio", "source": ""}))
            }),
        ),
        // QEMU reads `--qmp` as `-qmp`, and so does Kiln.
        (
            "-qmp",
            Box::new(|v| {
                args(v).push(serde_json::json!({"id": "q2", "flag": "--qmp", "value": "tcp:0.0.0.0:4444,server=on", "source": ""}))
            }),
        ),
        (
            "-action",
            Box::new(|v| {
                args(v).push(serde_json::json!({"id": "a2", "flag": "--action", "value": "shutdown=poweroff", "source": ""}))
            }),
        ),
        (
            "重复",
            Box::new(|v| {
                args(v).push(serde_json::json!({"id": "cpu", "flag": "-device", "value": null, "source": ""}))
            }),
        ),
        (
            "文件路径",
            Box::new(|v| {
                args(v).push(serde_json::json!({"id": "t", "flag": "-acpitable", "value": "file=/etc/shadow", "source": ""}))
            }),
        ),
        (
            "文件路径",
            Box::new(|v| {
                find(v, "kiln-vga")["value"] = "virtio-vga,id=kiln-vga,romfile=/tmp/x.rom".into()
            }),
        ),
        // Relative paths too: a path key holds a reference.
        (
            "文件路径",
            Box::new(|v| {
                args(v).push(serde_json::json!({"id": "t", "flag": "-acpitable", "value": "file=../../etc/shadow", "source": ""}))
            }),
        ),
        // Only file resources may be referred to: not the disk, not QMP.
        (
            "只能引用 file 资源",
            Box::new(|v| {
                args(v).push(serde_json::json!({"id": "c", "flag": "-chardev", "value": "socket,id=c,path=@{socket:qmp}", "source": ""}))
            }),
        ),
        (
            "只能引用 file 资源",
            Box::new(|v| {
                args(v).push(serde_json::json!({"id": "b", "flag": "-blockdev", "value": "driver=file,node-name=b,filename=@{image:disk0}", "source": ""}))
            }),
        ),
        (
            "assets",
            Box::new(|v| {
                v["resources"].as_array_mut().unwrap().push(
                    serde_json::json!({"kind": "file", "id": "demo:x", "path": "/etc/shadow"}),
                )
            }),
        ),
        (
            "只能添加 file 资源",
            Box::new(|v| {
                v["resources"].as_array_mut().unwrap().push(serde_json::json!({"kind": "image", "id": "x", "path": "/etc/shadow", "format": "raw", "writable": true}))
            }),
        ),
        (
            "不能修改资源 image:disk0",
            Box::new(|v| {
                let r = v["resources"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|r| r["id"] == "image:disk0")
                    .unwrap();
                r["path"] = "/etc/shadow".into();
            }),
        ),
        (
            "不能删除资源",
            Box::new(|v| {
                v["resources"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|r| r["id"] != "state:tpm")
            }),
        ),
        (
            "-set",
            Box::new(|v| {
                args(v).push(serde_json::json!({"id": "s", "flag": "-set", "value": "chardev.kiln-qmp.path=/tmp/q", "source": ""}))
            }),
        ),
        (
            "JSON",
            Box::new(|v| {
                args(v).push(serde_json::json!({"id": "j", "flag": "-blockdev", "value": "{\"driver\":\"file\",\"filename\":\"/etc/shadow\"}", "source": ""}))
            }),
        ),
        (
            "文件路径",
            Box::new(|v| {
                args(v).push(serde_json::json!({"id": "g", "flag": "-netdev", "value": "user,id=g,guestfwd=tcp:10.0.2.100:1-cmd:/bin/sh", "source": ""}))
            }),
        ),
        (
            "文件路径",
            Box::new(|v| {
                args(v).push(serde_json::json!({"id": "k", "flag": "-kernel", "value": "vmlinuz", "source": ""}))
            }),
        ),
        ("placement", Box::new(|v| v["placement"]["nice"] = 5.into())),
        (
            "identity",
            Box::new(|v| v["identity"]["uuid"] = "00000000-0000-4000-8000-000000000000".into()),
        ),
        (
            "helpers",
            Box::new(|v| v["helpers"][0]["binary"] = "/bin/sh".into()),
        ),
        (
            "qemu.qmp",
            Box::new(|v| v["qemu"]["qmp"] = "socket:vnc".into()),
        ),
        (
            "qemu.binary",
            Box::new(|v| v["qemu"]["binary"] = "/tmp/qemu".into()),
        ),
        (
            "qemu.env",
            Box::new(|v| v["qemu"]["env"]["TZ"] = "../../tmp/x".into()),
        ),
        ("格式", Box::new(|v| v["plan_version"] = 1.into())),
        // Kinds of host change Kiln does not know fail to parse.
        (
            "unknown variant",
            Box::new(|v| {
                v["host_changes"].as_array_mut().unwrap().push(serde_json::json!({
            "id": "x", "source": "", "change": {"kind": "write_file", "path": "/etc/passwd"}
        }))
            }),
        ),
        ("unknown field", Box::new(|v| v["extra"] = 1.into())),
    ];
    for (expect, edit) in cases {
        let err = run_plugin(&p, edit).unwrap_err();
        assert!(err.contains(expect), "expected「{expect}」in「{err}」");
    }
}

#[test]
fn host_change_ids_are_unique() {
    let p = plan(&spec("win11"), &ryzen(), &PlanContext::default());
    let mut ids: Vec<&str> = p
        .host_changes
        .iter()
        .map(|h: &HostChangeEntry| h.id.as_str())
        .collect();
    let n = ids.len();
    ids.dedup();
    assert_eq!(ids.len(), n);
    assert_eq!(p.plan_version, kiln_plan::PLAN_VERSION);
}

#[test]
fn plans_are_deterministic() {
    let (s, h, c) = (spec("win11"), ryzen(), PlanContext::default());
    assert_eq!(plan(&s, &h, &c), plan(&s, &h, &c));
}

/// CPUs are allocated by the host as a whole: reserved cores, exclusive
/// cores per VM, a shared pool, and conflicts with CPU lists.
#[test]
fn cpus_are_allocated_by_the_host() {
    let host = ryzen();
    let id = |n: &str| kiln_spec::VmId::from_random([n.as_bytes()[0]; 16]);
    let vm = |name: &str, pin: &str, cores: u32| {
        let mut spec = kiln_spec::parse(&format!(
            "schema = 2\nname = \"{name}\"\n[cpu]\ncores = {cores}\npin = \"{pin}\"\n[memory]\nsize = \"1G\"\n"
        ))
        .unwrap();
        spec.id = Some(id(name));
        spec
    };
    let mut ctx = PlanContext::default();

    // Default reservation: the first core of each L3 domain (CPUs 0-1 and
    // 16-17 on this two-CCD host).
    let a = plan(&vm("a", "exclusive", 4), &host, &ctx);
    assert!(a.ok, "{:?}", errors(&a));
    assert_eq!(a.placement.reserved.to_string(), "0-1,16-17");
    let a_held = a.placement.held.clone().unwrap();
    assert_eq!(a.placement.vcpus.len(), 4);
    assert_eq!(a_held.len(), 8, "whole cores, SMT siblings included");
    assert!(!a_held.intersects(&a.placement.reserved));
    assert_eq!(a.placement.l3_domains, 1);
    // QEMU's other threads: the reserved core in the vCPUs' L3 domain.
    let emu = a.placement.emulator.clone().unwrap();
    assert!(emu.len() == 2 && emu.cpus().iter().all(|c| a.placement.reserved.contains(*c)));

    // A second exclusive VM never gets the first one's cores.
    ctx.held.insert(id("a"), ("a".into(), a_held.clone()));
    let b = plan(&vm("b", "exclusive", 4), &host, &ctx);
    assert!(b.ok);
    assert!(!b.placement.held.as_ref().unwrap().intersects(&a_held));
    let mut replacement = vm("a", "exclusive", 4);
    replacement.id = Some(id("z"));
    let held = plan(&replacement, &host, &ctx).placement.held.unwrap();
    assert!(!held.intersects(&a_held));
    // Planning `a` again ignores its own entry.
    assert_eq!(
        plan(&vm("a", "exclusive", 4), &host, &ctx).placement.held,
        Some(a_held.clone())
    );

    // `b`, adjusted while it runs, keeps its cores (though `a`'s ordering
    // would now give it others), unless another VM took them meanwhile.
    let b_now = b.placement.clone();
    ctx.held.remove(&id("a"));
    let fresh = plan(&vm("b", "exclusive", 4), &host, &ctx);
    assert_ne!(fresh.placement.held, b_now.held);
    ctx.current = Some(b_now.clone());
    let kept = plan(&vm("b", "exclusive", 4), &host, &ctx);
    assert_eq!(kept.placement.vcpus, b_now.vcpus);
    assert_eq!(kept.placement.held, b_now.held);
    ctx.held
        .insert(id("x"), ("x".into(), b_now.held.clone().unwrap()));
    let moved = plan(&vm("b", "exclusive", 4), &host, &ctx);
    assert!(
        !moved
            .placement
            .held
            .unwrap()
            .intersects(b_now.held.as_ref().unwrap())
    );
    ctx.held.remove(&id("x"));
    ctx.current = None;
    ctx.held.insert(id("a"), ("a".into(), a_held.clone()));

    // A shared VM floats on everything neither reserved nor held.
    let s = plan(&vm("s", "shared", 4), &host, &ctx);
    let pool = s.placement.pool.clone().unwrap();
    assert!(s.placement.vcpus.is_empty());
    assert!(!pool.intersects(&a_held) && !pool.intersects(&s.placement.reserved));
    assert_eq!(pool.len(), 32 - 4 - 8);

    // Not enough free cores: refused, naming who holds what.
    let big = plan(&vm("big", "exclusive", 12), &host, &ctx);
    assert_eq!(errors(&big), ["placement.no_free_cores"]);
    let msg = &big
        .notes
        .iter()
        .find(|n| n.code == "placement.no_free_cores")
        .unwrap()
        .message;
    assert!(msg.contains("a 占用"), "{msg}");

    // A CPU list may not use another VM's CPUs; using reserved ones warns.
    let first = a_held.cpus()[0];
    let clash = plan(&vm("m", &format!("{first}"), 1), &host, &ctx);
    assert_eq!(errors(&clash), ["placement.pin_taken"]);
    let reserved = plan(&vm("r", "0", 1), &host, &ctx);
    assert!(reserved.ok);
    assert!(
        reserved
            .notes
            .iter()
            .any(|n| n.code == "placement.pin_reserved")
    );

    // An explicit reservation replaces the automatic one.
    ctx.host_config = kiln_spec::parse_host("schema = 1\n[cpu]\nreserved = \"30-31\"").unwrap();
    ctx.held.clear();
    let c = plan(&vm("c", "exclusive", 2), &host, &ctx);
    assert_eq!(c.placement.reserved.to_string(), "30-31");
    assert_eq!(c.placement.emulator.as_ref().unwrap().to_string(), "30-31");
}

/// This host's chosen layout (host.toml `reserved = "16-17"`): the 8-core
/// Win11 VM gets the whole first CCD, the host and QEMU's other threads
/// stay on the second.
#[test]
fn win11_gets_a_whole_ccd_when_only_ccd1_is_reserved() {
    let ctx = PlanContext {
        host_config: kiln_spec::parse_host("schema = 1\n[cpu]\nreserved = \"16-17\"").unwrap(),
        ..PlanContext::default()
    };
    let p = plan(&spec("win11"), &ryzen(), &ctx);
    assert_eq!(p.placement.vcpus, (0..16).collect::<Vec<_>>());
    assert_eq!(p.placement.l3_domains, 1);
    assert_eq!(p.placement.held.as_ref().unwrap().to_string(), "0-15");
    assert_eq!(p.placement.emulator.as_ref().unwrap().to_string(), "16-17");
    assert!(arg(&p, "cpu").contains("host-cache-info=on,l3-cache=off"));
}

/// `[clock]`: what `auto` picks, the rules for guests without the Hyper-V
/// clock, and a host whose TSC the kernel distrusts.
#[test]
fn clock_rules() {
    let vm = |extra: &str| {
        kiln_spec::parse(&format!(
            "schema = 2\nname = \"c\"\n[guest]\nos = \"windows\"\n[cpu]\ncores = 2\n[memory]\nsize = \"2G\"\n{extra}"
        ))
        .unwrap()
    };
    let ctx = PlanContext::default();
    let host = ryzen();
    let codes = |p: &Plan| p.notes.iter().map(|n| n.code.clone()).collect::<Vec<_>>();

    // Windows with Hyper-V: the Hyper-V clock, as before.
    let p = plan(&vm(""), &host, &ctx);
    assert!(arg(&p, "cpu").contains("hv-time=on"));
    assert!(arg(&p, "cpu").contains("invtsc=on"));
    assert_eq!(arg(&p, "rtc"), "base=localtime,driftfix=slew");

    // Windows without Hyper-V keeps time with the TSC: invtsc, no HPET, no
    // kvmclock, discard lost PIT ticks, slew the RTC.
    let p = plan(&vm("[hyperv]\nenable = \"off\"\n"), &host, &ctx);
    let cpu = arg(&p, "cpu");
    assert!(
        cpu.contains("invtsc=on") && cpu.contains("kvmclock=off"),
        "{cpu}"
    );
    assert!(!cpu.contains("hv-"));
    assert!(arg(&p, "machine").contains("hpet=off"));
    assert_eq!(
        arg(&p, "global:kvm-pit.lost_tick_policy"),
        "kvm-pit.lost_tick_policy=discard"
    );
    // The fixture host runs `performance`; one on `powersave` gets a
    // warning unless the VM switches its CPUs over.
    assert!(!codes(&p).contains(&"clock.tsc_governor".to_string()));
    let mut powersave = ryzen();
    for c in &mut powersave.cpu.cpus {
        c.governor = Some("powersave".into());
    }
    let p = plan(&vm("[hyperv]\nenable = \"off\"\n"), &powersave, &ctx);
    assert!(
        codes(&p).contains(&"clock.tsc_governor".to_string()),
        "{:?}",
        codes(&p)
    );
    let mut tuned = vm("[hyperv]\nenable = \"off\"\n");
    tuned.cpu.performance = true;
    let tuned = plan(&tuned, &powersave, &ctx);
    assert!(!codes(&tuned).contains(&"clock.tsc_governor".to_string()));
    let mut unpinned = vm("[hyperv]\nenable = \"off\"\n");
    unpinned.cpu.pin = kiln_spec::Pinning::None;
    let floating = plan(&unpinned, &host, &ctx);
    assert!(codes(&floating).contains(&"clock.tsc_unpinned".to_string()));

    // An explicit TSC frequency is passed in Hz.
    let p = plan(
        &vm("[hyperv]\nenable = \"off\"\n[clock]\ntsc_frequency = \"2.5GHz\"\n"),
        &host,
        &ctx,
    );
    assert!(arg(&p, "cpu").contains("tsc-frequency=2500000000"));

    // Using the TSC with Hyper-V on drops hv-time and what depends on it.
    let p = plan(&vm("[clock]\nsource = \"tsc\"\n"), &host, &ctx);
    let cpu = arg(&p, "cpu");
    assert!(
        !cpu.contains("hv-time") && !cpu.contains("hv-stimer"),
        "{cpu}"
    );
    assert!(cpu.contains("hv-vapic=on"));

    // Contradictions are errors.
    assert_eq!(
        errors(&plan(
            &vm("[hyperv]\nenable = \"off\"\n[clock]\nsource = \"hyperv\"\n"),
            &host,
            &ctx
        )),
        ["clock.hyperv_off"]
    );

    // The kernel dropped the TSC: auto leaves invtsc off and says why; a
    // guest that must use the TSC still gets it, with a warning.
    let mut shaky = ryzen();
    shaky.clock = kiln_hostinfo::ClockInfo {
        current: Some("hpet".into()),
        available: vec!["hpet".into(), "acpi_pm".into()],
    };
    let p = plan(&vm(""), &shaky, &ctx);
    assert!(!arg(&p, "cpu").contains("invtsc"));
    assert!(codes(&p).contains(&"clock.invtsc_off".to_string()));
    let p = plan(&vm("[hyperv]\nenable = \"off\"\n"), &shaky, &ctx);
    assert!(arg(&p, "cpu").contains("invtsc=on"));
    assert!(codes(&p).contains(&"clock.tsc_unstable".to_string()));

    // The RTC can keep another zone than the host's: QEMU runs in it.
    let p = plan(
        &vm("[clock]\nrtc_timezone = \"Asia/Shanghai\"\n"),
        &host,
        &ctx,
    );
    assert_eq!(p.qemu.env.tz.as_deref(), Some("Asia/Shanghai"));
    assert_eq!(arg(&p, "rtc"), "base=localtime,driftfix=slew");
    assert!(
        p.notes
            .iter()
            .any(|n| n.message.contains("localtime（Asia/Shanghai 时区）"))
    );
    // A UTC RTC ignores it, with a warning.
    let p = plan(
        &vm("[clock]\nrtc_base = \"utc\"\nrtc_timezone = \"Asia/Shanghai\"\n"),
        &host,
        &ctx,
    );
    assert_eq!(p.qemu.env.tz, None);
    assert!(codes(&p).contains(&"clock.timezone_unused".to_string()));
    // No zone: the host's, and nothing in the plan.
    assert_eq!(plan(&vm(""), &host, &ctx).qemu.env.tz, None);

    // Linux: kvmclock and a UTC RTC, nothing else added.
    let mut linux = vm("");
    linux.guest.os = kiln_spec::GuestOs::Linux;
    let p = plan(&linux, &host, &ctx);
    assert_eq!(arg(&p, "rtc"), "base=utc");
    assert!(p.arg("global:kvm-pit.lost_tick_policy").is_none());
    assert!(!arg(&p, "machine").contains("hpet"));
}

/// Every virtio disk gets an IO thread of its own by default; other buses
/// cannot have one; `cpu.iothread_cpus` moves them.
#[test]
fn virtio_disks_get_io_threads() {
    let vm = |extra: &str| {
        kiln_spec::parse(&format!(
            "schema = 2\nname = \"io\"\n[guest]\nos = \"linux\"\n[cpu]\ncores = 2\n{extra}\n[memory]\nsize = \"2G\"\n\
             [[disk]]\npath = \"/vm/a.qcow2\"\n[[disk]]\npath = \"/vm/b.raw\"\niothread = \"off\"\n\
             [[disk]]\npath = \"/vm/c.raw\"\nbus = \"sata\"\n"
        ))
        .unwrap()
    };
    let ctx = PlanContext::default();
    let p = plan(&vm(""), &ryzen(), &ctx);
    assert!(p.ok, "{:?}", errors(&p));
    assert_eq!(arg(&p, "object:kiln-io-disk0"), "iothread,id=kiln-io-disk0");
    assert!(arg(&p, "disk0").contains("iothread=kiln-io-disk0"));
    assert!(p.arg("object:kiln-io-disk1").is_none(), "switched off");
    assert!(!arg(&p, "disk1").contains("iothread"));
    assert!(p.arg("object:kiln-io-disk2").is_none(), "SATA has none");
    // By default they run with QEMU's other threads.
    assert_eq!(p.placement.iothreads, None);
    let note = p
        .notes
        .iter()
        .find(|n| n.code == "placement.iothreads")
        .unwrap();
    assert!(
        note.message.contains("和 QEMU 的其他线程在一起"),
        "{}",
        note.message
    );

    let p = plan(&vm("iothread_cpus = \"18-19\""), &ryzen(), &ctx);
    assert_eq!(p.placement.iothreads.as_ref().unwrap().to_string(), "18-19");

    let mut sata = vm("");
    sata.disks[2].iothread = kiln_spec::Switch::On;
    assert_eq!(errors(&plan(&sata, &ryzen(), &ctx)), ["disk.iothread_bus"]);
}

/// Every VM gets the USB controller, so USB devices can be plugged in
/// while it runs, unless `[controllers] usb = false`.
#[test]
fn usb_controller_is_always_there_unless_switched_off() {
    let vm = |extra: &str| {
        kiln_spec::parse(&format!(
            "schema = 2\nname = \"u\"\n[guest]\nos = \"linux\"\n[cpu]\ncores = 1\n[memory]\nsize = \"1G\"\n[display]\ntype = \"none\"\n{extra}"
        ))
        .unwrap()
    };
    let p = plan(&vm(""), &ryzen(), &PlanContext::default());
    assert!(arg(&p, "kiln-xhci").starts_with("qemu-xhci,id=kiln-xhci"));
    let p = plan(
        &vm("[controllers]\nusb = false\n"),
        &ryzen(),
        &PlanContext::default(),
    );
    assert!(p.arg("kiln-xhci").is_none());
    let err = kiln_spec::parse(
        "schema = 2\nname = \"u\"\n[cpu]\ncores = 1\n[memory]\nsize = \"1G\"\n[controllers]\nusb = false\n[[usb]]\nvendor = \"258a\"\nproduct = \"01b6\"\n",
    )
    .unwrap_err();
    assert!(err.to_string().contains("不能关掉 USB 控制器"), "{err}");
}

#[test]
fn devices_the_host_uses_are_only_passed_through_with_force() {
    let mut host = ryzen();
    for d in &mut host.pci {
        match d.address.as_str() {
            "0000:01:00.0" => {
                d.driver = Some("nvidia".into());
                d.host_use = vec![kiln_hostinfo::HostUse::Display {
                    connector: "DP-1".into(),
                }];
            }
            "0000:01:00.1" => d.driver = Some("snd_hda_intel".into()),
            _ => {}
        }
    }
    let mut s = spec("win11");
    let p = plan(&s, &host, &PlanContext::default());
    assert!(errors(&p).contains(&"pci.host_in_use"), "{:#?}", p.notes);
    let note = p
        .notes
        .iter()
        .find(|n| n.code == "pci.host_in_use")
        .unwrap();
    assert!(
        note.message.contains("正在显示画面（DP-1）"),
        "{}",
        note.message
    );
    assert!(note.message.contains("force = true"), "{}", note.message);

    s.pci[0].force = true;
    let p = plan(&s, &host, &PlanContext::default());
    assert!(!errors(&p).contains(&"pci.host_in_use"));
    let note = p
        .notes
        .iter()
        .find(|n| n.code == "pci.host_in_use")
        .unwrap();
    assert_eq!(note.level, kiln_plan::Level::Warn);
    let forced = |p: &Plan| -> Vec<bool> {
        let changes = p.host_changes.iter();
        changes
            .filter_map(|h| match &h.change {
                HostChange::VfioBind { force, .. } => Some(*force),
                _ => None,
            })
            .collect()
    };
    assert_eq!(forced(&p), [true, false], "only the one that says so");

    // A service may make the host let go of it: the start goes ahead, and
    // looks again before it takes the device.
    s.pci[0].force = false;
    s.lifecycle.services = vec!["kiln-gpu.service".into()];
    let p = plan(&s, &host, &PlanContext::default());
    assert!(!errors(&p).contains(&"pci.host_in_use"), "{:#?}", p.notes);
    let note = p.notes.iter().find(|n| n.code == "pci.host_in_use");
    assert_eq!(note.unwrap().level, kiln_plan::Level::Warn);
    assert!(note.unwrap().message.contains("kiln-gpu.service"));
    assert_eq!(forced(&p), [false, false]);
}

/// Services are the first change to the host, before the devices.
#[test]
fn services_come_before_every_other_change() {
    let mut s = spec("win11");
    s.lifecycle.services = vec!["kiln-b.service".into(), "kiln-a.service".into()];
    let mut host = ryzen();
    for d in &mut host.pci {
        if d.address.starts_with("0000:01:00.") {
            d.driver = None;
        }
    }
    let p = plan(&s, &host, &PlanContext::default());
    assert!(p.ok, "{:#?}", p.notes);
    let ids: Vec<&str> = p.host_changes.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(
        ids[..3],
        [
            "service:kiln-b.service",
            "service:kiln-a.service",
            "vfio:0000:01:00.0"
        ]
    );
    // What is not asked for is not written: plugins that know the kinds
    // from before see the same text.
    let text = serde_json::to_string(&p.host_changes[2].change).unwrap();
    assert!(!text.contains("force"), "{text}");
    let text = serde_json::to_string(&p.host_changes[0].change).unwrap();
    assert_eq!(text, r#"{"kind":"service","unit":"kiln-b.service"}"#);
}

#[test]
fn kernel_and_bios_advice() {
    let mut host = ryzen();
    host.kernel.cmdline.clear();
    host.kernel.nohz_full = Some(String::new());
    host.cpu.smt = Some("on".into());
    let config = kiln_spec::parse_host("schema = 1\n[cpu]\nreserved = \"16-31\"").unwrap();
    let codes = |a: &kiln_plan::HostAdvice| -> Vec<String> {
        a.notes.iter().map(|n| n.code.clone()).collect()
    };

    let a = kiln_plan::advise(&host, &config);
    assert_eq!(a.vm_cpus.to_string(), "0-15");
    assert_eq!(a.cmdline, ["iommu=pt", "nohz_full=0-15", "rcu_nocbs=0-15"]);
    let isol = a
        .notes
        .iter()
        .find(|n| n.code == "kernel.isolcpus")
        .unwrap();
    assert_eq!(isol.level, Level::Info, "only mentioned");
    assert!(codes(&a).contains(&"cpu.smt".to_string()));

    // Already set: nothing to suggest; isolcpus warned about.
    for (k, v) in [
        ("iommu", "pt"),
        ("nohz_full", "0-15"),
        ("rcu_nocbs", "0-7,8-15"),
        ("isolcpus", "0-15"),
    ] {
        host.kernel.cmdline.insert(k.into(), v.into());
    }
    let a = kiln_plan::advise(&host, &config);
    assert!(a.cmdline.is_empty(), "{:?}", a.cmdline);
    let isol = a
        .notes
        .iter()
        .find(|n| n.code == "kernel.isolcpus")
        .unwrap();
    assert_eq!(isol.level, Level::Warn);

    // No nohz_full in this kernel; no IOMMU on an Intel host; no SVM.
    host.kernel.nohz_full = None;
    host.kernel.cmdline.clear();
    host.iommu.enabled = false;
    host.cpu.vendor = kiln_hostinfo::CpuVendor::Intel;
    host.cpu.flags.retain(|f| f != "svm" && f != "vmx");
    let a = kiln_plan::advise(&host, &config);
    assert_eq!(a.cmdline, ["intel_iommu=on", "rcu_nocbs=0-15"]);
    let c = codes(&a);
    for code in [
        "bios.virtualization_off",
        "iommu.off",
        "kernel.no_nohz_full",
    ] {
        assert!(c.contains(&code.to_string()), "{code} in {c:?}");
    }
}

/// 4 cores / 8 threads numbered the other common way: CPU n and n+4 are
/// one physical core.
fn split_numbering() -> HostInfo {
    let mut h = small_intel();
    h.cpu.cpus = (0..8)
        .map(|id| LogicalCpu {
            id,
            online: true,
            core: id % 4,
            siblings: vec![id % 4, id % 4 + 4],
            l3: (0..8).collect(),
            ..Default::default()
        })
        .collect();
    h
}

#[test]
fn listed_cpus_pair_guest_smt_with_host_siblings() {
    let vm = |pin: &str, threads: u32| {
        kiln_spec::parse(&format!(
            "schema = 2\nname = \"p\"\n[cpu]\ncores = 2\nthreads = {threads}\npin = \"{pin}\"\n[memory]\nsize = \"1G\"\n"
        ))
        .unwrap()
    };
    let ctx = PlanContext::default();
    let split = |p: &Plan| p.notes.iter().any(|n| n.code == "placement.threads_split");
    let host = split_numbering();
    // Cores 2 and 3: guest core 0 → CPUs 2 and 6, guest core 1 → 3 and 7.
    let p = plan(&vm("2-3,6-7", 2), &host, &ctx);
    assert_eq!(p.placement.vcpus, [2, 6, 3, 7]);
    assert!(!split(&p));
    // Not whole cores: listed order, with the warning.
    let p = plan(&vm("1-3,6", 2), &host, &ctx);
    assert_eq!(p.placement.vcpus, [1, 2, 3, 6]);
    assert!(split(&p));
    // Without guest SMT nothing changes.
    let p = plan(&vm("3,7", 1), &host, &ctx);
    assert_eq!(p.placement.vcpus, [3, 7]);
    // Adjacent numbering (this Ryzen) was already right and stays so.
    let p = plan(&vm("4-7", 2), &ryzen(), &ctx);
    assert_eq!(p.placement.vcpus, [4, 5, 6, 7]);
    assert!(!split(&p));
}

fn edits(v: serde_json::Value) -> Vec<kiln_spec::ArgEdit> {
    serde_json::from_value(v).unwrap()
}

fn codes(p: &Plan, prefix: &str) -> Vec<(Level, String)> {
    p.notes
        .iter()
        .filter(|n| n.code.starts_with(prefix))
        .map(|n| (n.level, n.code.clone()))
        .collect()
}

#[test]
fn arg_edits_in_the_configuration_change_the_plan() {
    let mut s = spec("win11");
    s.qemu.extra_args = vec!["-global".into(), "a.b=1".into()];
    s.qemu.arg = edits(serde_json::json!([
        {"id": "rtc", "set": {"driftfix": "none", "clock": "host"}},
        {"id": "cpu", "unset": ["invtsc", "no-such-option"]},
        {"id": "msg", "remove": true},
        {"id": "extra:0", "value": "a.b=2"},
        {"flag": "-device", "value": "virtio-rng-pci,id=rng0"},
        {"id": "gone", "remove": true},
    ]));
    assert!(kiln_spec::check_arg_edits(&s.qemu.arg, "qemu.arg").is_empty());
    let p = plan(&s, &ryzen(), &PlanContext::default());
    assert!(p.ok, "{:#?}", p.notes);
    let rtc = p.arg("rtc").unwrap();
    assert_eq!(
        rtc.value.as_ref().unwrap().to_string(),
        "base=localtime,driftfix=none,clock=host"
    );
    assert_eq!(rtc.source.to_string(), "kiln+config");
    let cpu = p.arg("cpu").unwrap().value.as_ref().unwrap();
    assert!(cpu.get("invtsc").is_none() && cpu.get("topoext").is_some());
    assert!(p.arg("msg").is_none());
    assert_eq!(
        p.arg("extra:0")
            .unwrap()
            .value
            .as_ref()
            .unwrap()
            .to_string(),
        "a.b=2"
    );
    let rng = p.arg("user:4").unwrap();
    assert_eq!(
        (rng.flag.as_str(), rng.source.to_string().as_str()),
        ("-device", "config")
    );
    assert_eq!(p.command_line().last().unwrap(), "virtio-rng-pci,id=rng0");
    // Unused edits warn and do not stop the VM.
    assert_eq!(
        codes(&p, "qemu.arg"),
        [
            (Level::Warn, "qemu.arg_unused".into()),
            (Level::Warn, "qemu.arg_unused".into()),
            (Level::Info, "qemu.arg_edits".into()),
        ]
    );
}

#[test]
fn what_kilnd_needs_is_locked() {
    let mut s = spec("linux-minimal");
    s.qemu.arg = edits(serde_json::json!([
        {"id": "qmp", "value": "tcp:0.0.0.0:4444"},
        {"id": "S", "remove": true},
        {"flag": "-monitor", "value": "stdio"},
        {"id": "cpu", "flag": "-cpu"},
    ]));
    let p = plan(&s, &ryzen(), &PlanContext::default());
    assert!(!p.ok);
    assert_eq!(
        codes(&p, "qemu.arg"),
        [
            (Level::Error, "qemu.arg_locked".into()),
            (Level::Error, "qemu.arg_locked".into()),
            (Level::Error, "qemu.arg_locked".into()),
            (Level::Error, "qemu.arg_duplicate".into()),
        ]
    );
    assert_eq!(p.arg("S").unwrap().flag, "-S");
}

#[test]
fn arg_edits_have_one_shape() {
    let bad = edits(serde_json::json!([
        {"id": "cpu"},
        {"set": {"a": "1"}},
        {"id": "cpu", "remove": true, "unset": ["x"]},
        {"flag": "-device", "remove": true},
        {"id": "cpu", "set": {"a,b": "1"}},
        {"id": "two words", "remove": true},
    ]));
    let issues = kiln_spec::check_arg_edits(&bad, "qemu.arg");
    let paths: Vec<&str> = issues.iter().map(|i| i.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "qemu.arg[0]",
            "qemu.arg[1]",
            "qemu.arg[2]",
            "qemu.arg[3]",
            "qemu.arg[4]",
            "qemu.arg[5].id",
        ]
    );
    // Not a flag at all: the edit cannot even be read.
    let flag: Result<Vec<kiln_spec::ArgEdit>, _> =
        serde_json::from_value(serde_json::json!([{"flag": "device"}]));
    assert!(flag.is_err());
    let flag: Vec<kiln_spec::ArgEdit> =
        serde_json::from_value(serde_json::json!([{"flag": "--device"}])).unwrap();
    assert_eq!(flag[0].flag.as_ref().unwrap().as_str(), "-device");
}

#[test]
fn argument_sets_apply_to_the_starts_that_ask_for_them() {
    let mut s = spec("linux-minimal");
    s.qemu.arg = edits(serde_json::json!([
        {"id": "msg", "set": {"guest-name": "on"}, "with": "input"},
        {"flag": "-device", "value": "virtio-rng-pci,id=rng0"},
        {"flag": "-device", "value": "virtio-balloon-pci,id=bal0", "with": "input"},
        {"id": "gone", "remove": true, "with": "debug"},
    ]));
    // Not asked for: left out, and the plan says so.
    let plain = plan(&s, &ryzen(), &PlanContext::default());
    assert!(plain.ok, "{:#?}", plain.notes);
    assert_eq!(plain.arg("msg").unwrap().source.to_string(), "kiln");
    assert!(plain.arg("user:1").is_some() && plain.arg("user:2").is_none());
    let left_out = |p: &Plan| {
        let note = p.notes.iter().find(|n| n.code == "qemu.arg_sets_left_out");
        note.map(|n| n.message.clone())
    };
    assert_eq!(
        left_out(&plain).unwrap(),
        "没带参数组 debug、input（启动时加 --with <名称> 才带上）"
    );

    // Asked for: applied like any other entry; what an added argument is
    // called does not depend on the sets.
    let with = |names: &[&str]| {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        let s = s.clone().with_arg_sets(&names).unwrap();
        let mut p = plan(&s, &ryzen(), &PlanContext::default());
        kiln_plan::note_arg_sets(&mut p, &names);
        p
    };
    let p = with(&["input"]);
    assert!(p.ok, "{:#?}", p.notes);
    let msg = p.arg("msg").unwrap();
    assert_eq!(msg.value.as_ref().unwrap().get("guest-name"), Some("on"));
    assert_eq!(msg.source.to_string(), "kiln+config");
    assert_eq!(
        p.arg("user:1").unwrap().value,
        plain.arg("user:1").unwrap().value
    );
    assert_eq!(p.arg("user:2").unwrap().source.to_string(), "config");
    assert!(left_out(&p).unwrap().contains("debug"));
    assert!(!left_out(&p).unwrap().contains("input"));
    assert_eq!(
        codes(&p, "qemu.arg"),
        [
            (Level::Info, "qemu.arg_edits".into()),
            (Level::Info, "qemu.arg_sets_left_out".into()),
            (Level::Info, "qemu.arg_sets".into()),
        ]
    );

    let all = with(&["debug", "input"]);
    assert_eq!(left_out(&all), None);
    // An entry of a set is checked like any other: its argument is gone.
    assert!(all.notes.iter().any(|n| n.code == "qemu.arg_unused"));
}

#[test]
fn one_start_can_edit_args_and_skip_plugins() {
    let mut s = spec("linux-minimal");
    s.plugins = vec![
        serde_json::from_value(serde_json::json!({"name": "demo"})).unwrap(),
        serde_json::from_value(serde_json::json!({"name": "other"})).unwrap(),
    ];
    let mut p = plan(&s, &ryzen(), &PlanContext::default());
    kiln_plan::apply_arg_edits(
        &mut p,
        &edits(serde_json::json!([{"id": "msg", "set": {"guest-name": "on"}}])),
        kiln_plan::SOURCE_ONCE,
    );
    kiln_plan::skip_plugins(&mut p, &["other".into(), "nope".into()]);
    assert!(p.ok);
    assert_eq!(p.plugins, ["demo"]);
    assert_eq!(p.arg("msg").unwrap().source.to_string(), "kiln+once");
    assert_eq!(
        codes(&p, "plugin.skip"),
        [
            (Level::Info, "plugin.skipped".into()),
            (Level::Warn, "plugin.skip_unused".into()),
        ]
    );
}

#[test]
fn a_plugin_changing_your_edit_is_reported() {
    let mut s = spec("linux-minimal");
    s.qemu.arg = edits(serde_json::json!([
        {"id": "msg", "set": {"guest-name": "on"}},
        {"flag": "-global", "value": "x.y=1", "id": "mine"},
    ]));
    let p = plan(&s, &ryzen(), &PlanContext::default());
    let after = run_plugin(&p, |v| {
        let a = args(v);
        for x in a.iter_mut() {
            if x["id"] == "msg" {
                x["value"] = "timestamp=off".into();
            }
        }
        a.retain(|x| x["id"] != "mine");
    })
    .unwrap();
    let notes: Vec<&str> = after
        .notes
        .iter()
        .filter(|n| n.code == "plugin.overrode_edit")
        .map(|n| n.message.as_str())
        .collect();
    assert_eq!(
        notes,
        [
            "插件 demo 把你改的参数 msg 从「-msg timestamp=on,guest-name=on」改成了「-msg timestamp=off」",
            "插件 demo 删掉了你改过的参数 mine（-global x.y=1）",
        ]
    );
    assert_eq!(
        after.arg("msg").unwrap().source.to_string(),
        "kiln+config+plugin:demo"
    );
}

/// A qcow2 overlay: every layer below is a read-only image resource and a
/// node of its own, bottom first, so QEMU opens nothing by a header name.
#[test]
fn backing_layers_are_resources() {
    use kiln_hostinfo::{Backing, DiskImage, ImageProblem};
    let s = spec("linux-minimal");
    let top = s.disks[0].path.clone();
    let image = |path: &str, backing: Option<&str>| DiskImage {
        path: path.into(),
        qcow2: true,
        backing: backing.map(|b| Backing {
            name: b.into(),
            path: Some(b.into()),
            format: Some("qcow2".into()),
        }),
        problem: None,
    };
    let mut host = ryzen();
    host.images = vec![
        image(&top, Some("/img/mid.qcow2")),
        image("/img/mid.qcow2", Some("/img/base.qcow2")),
        image("/img/base.qcow2", None),
    ];
    let p = plan(&s, &host, &PlanContext::default());
    assert!(errors(&p).is_empty(), "{:?}", p.notes);
    assert!(matches!(
        p.resource("image:disk0"),
        Some(Resource::Image { backing: Some(b), writable: true, .. }) if b == "image:disk0.1"
    ));
    assert!(matches!(
        p.resource("image:disk0.1"),
        Some(Resource::Image { path, backing: Some(b), writable: false, .. })
            if path == "/img/mid.qcow2" && b == "image:disk0.2"
    ));
    assert!(matches!(
        p.resource("image:disk0.2"),
        Some(Resource::Image { path, backing: None, .. }) if path == "/img/base.qcow2"
    ));
    let ids: Vec<&str> = p.qemu.args.iter().map(|a| a.id.as_str()).collect();
    let at = |id: &str| ids.iter().position(|i| *i == id).unwrap();
    assert!(at("blockdev:disk0-backing2") < at("blockdev:disk0-backing1"));
    assert!(at("blockdev:disk0-backing1") < at("blockdev:disk0-fmt"));
    assert!(arg(&p, "blockdev:disk0-backing1").contains("backing=disk0-backing2"));
    assert!(!arg(&p, "blockdev:disk0-backing2").contains("backing="));
    assert!(arg(&p, "blockdev:disk0-fmt").contains("backing=disk0-backing1"));
    assert!(arg(&p, "blockdev:disk0-backing2-file").contains("filename=@{image:disk0.2}"));

    // A layer that is gone stops the plan.
    host.images[2].problem = Some(ImageProblem::Missing);
    let p = plan(&s, &host, &PlanContext::default());
    assert!(
        p.notes
            .iter()
            .any(|n| n.code == "disk.backing_unreadable" && n.level == Level::Error)
    );
}

/// Devices are handed over, not named: an argument may not refer to one.
#[test]
fn device_resources_are_not_values() {
    let mut p = plan(&spec("win11"), &ryzen(), &PlanContext::default());
    assert!(
        p.resource_problems().is_empty(),
        "{:?}",
        p.resource_problems()
    );
    p.resources.push(Resource::UsbDevice {
        id: kiln_plan::ResourceId::new("usb:x").unwrap(),
        vendor: kiln_spec::UsbId(0x1234),
        product: kiln_spec::UsbId(0x5678),
    });
    p.qemu.args.push(kiln_plan::Arg::new(
        "x",
        "-device",
        Some(
            kiln_plan::Opts::head("usb-host")
                .kv_ref("x", kiln_plan::ResourceId::new("usb:x").unwrap()),
        ),
    ));
    let problems = p.resource_problems();
    assert!(
        problems
            .iter()
            .any(|e| e.contains("@{usb:x}") && e.contains("设备")),
        "{problems:?}"
    );
}

#[test]
fn extra_args_cannot_take_qemu_away_from_kilnd() {
    let mut s = spec("win11");
    s.qemu.extra_args = vec![
        "-action".into(),
        "shutdown=poweroff".into(),
        "--qmp".into(),
        "tcp:0.0.0.0:4444,server=on".into(),
        "-no-shutdown".into(),
        "-device".into(),
        "virtio-rng-pci".into(),
    ];
    let p = plan(&s, &ryzen(), &PlanContext::default());
    assert!(!p.ok);
    assert_eq!(
        codes(&p, "qemu.arg_locked"),
        vec![(Level::Error, "qemu.arg_locked".to_string()); 2]
    );
    // The rest is kept; kilnd's own `-action` stays as it was.
    assert!(p.qemu.args.iter().any(|a| a.flag == "-no-shutdown"));
    assert_eq!(
        p.arg("action").unwrap().value.as_ref().unwrap().to_string(),
        "shutdown=pause,panic=pause"
    );
}

#[test]
fn plugins_may_only_introduce_reviewed_flags_and_cannot_switch_vm() {
    let p = plan(&spec("linux-minimal"), &ryzen(), &PlanContext::default());
    for flag in [
        "-vnc",
        "--vnc",
        "-s",
        "-gdb",
        "-serial",
        "-qtest",
        "-future-flag",
        "-display",
    ] {
        assert!(
            run_plugin(&p, |v| args(v)
                .push(serde_json::json!({"id":"demo:new","flag":flag,"value":"x"})))
            .is_err(),
            "{flag}"
        );
        assert!(
            run_plugin(&p, |v| find(v, "cpu")["flag"] = flag.into()).is_err(),
            "{flag}"
        );
    }
    assert!(
        run_plugin(&p, |v| v["vm_id"] =
            "00000000-0000-4000-8000-000000000000".into())
        .is_err()
    );
}

#[test]
fn network_model_igb_emits_igb_device() {
    let mut s = spec("linux-minimal");
    s.networks[0].model = Some(kiln_spec::NicModel::Igb);
    let p = plan(&s, &ryzen(), &PlanContext::default());
    let net0 = arg(&p, "net0");
    assert!(net0.starts_with("igb,id=net0,netdev=net0,"), "{net0}");
    assert!(net0.contains(",bus=kiln-rp"), "{net0}");
}
