//! Probing a fake host tree.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::*;

fn write(root: &Path, rel: &str, content: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

fn link(root: &Path, rel: &str, target: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    symlink(target, p).unwrap();
}

/// Four logical CPUs: two cores with two threads, all sharing one L3.
fn fake_host(root: &Path) {
    write(
        root,
        "proc/cpuinfo",
        "processor\t: 0\nvendor_id\t: AuthenticAMD\nmodel name\t: Test CPU\nflags\t\t: fpu svm topoext constant_tsc nonstop_tsc sse\n\nprocessor\t: 1\n",
    );
    write(
        root,
        "proc/meminfo",
        "MemTotal:       16384000 kB\nMemFree: 1 kB\n",
    );
    write(root, "proc/sys/kernel/osrelease", "6.18.0-test\n");
    write(
        root,
        "proc/cmdline",
        "root=UUID=abc quiet isolcpus=2-3 amd_iommu=on iommu=pt\n",
    );
    write(root, "sys/devices/system/cpu/online", "0-2\n");
    write(
        root,
        "sys/devices/system/cpu/cpu0/cpufreq/scaling_driver",
        "amd-pstate-epp\n",
    );
    for id in 0..4u32 {
        let d = format!("sys/devices/system/cpu/cpu{id}");
        let core = id / 2;
        write(root, &format!("{d}/topology/core_id"), &core.to_string());
        write(root, &format!("{d}/topology/die_id"), "0");
        write(root, &format!("{d}/topology/physical_package_id"), "0");
        write(
            root,
            &format!("{d}/topology/thread_siblings_list"),
            &format!("{}-{}", core * 2, core * 2 + 1),
        );
        write(root, &format!("{d}/cache/index0/level"), "1");
        write(root, &format!("{d}/cache/index3/level"), "3");
        write(root, &format!("{d}/cache/index3/shared_cpu_list"), "0-3");
        write(
            root,
            &format!("{d}/cpufreq/amd_pstate_prefcore_ranking"),
            &(200 - id).to_string(),
        );
        write(root, &format!("{d}/cpufreq/scaling_governor"), "powersave");
    }
    write(root, "dev/kvm", "");
    write(
        root,
        "sys/devices/system/clocksource/clocksource0/current_clocksource",
        "hpet\n",
    );
    write(
        root,
        "sys/devices/system/clocksource/clocksource0/available_clocksource",
        "hpet acpi_pm \n",
    );
    write(root, "sys/module/kvm/parameters/halt_poll_ns", "200000\n");
    write(root, "sys/module/kvm_amd/parameters/avic", "Y\n");
    write(root, "sys/module/kvm_amd/parameters/nested", "0\n");
    write(
        root,
        "sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages",
        "512",
    );
    write(
        root,
        "sys/kernel/mm/hugepages/hugepages-2048kB/free_hugepages",
        "500",
    );

    fs::create_dir_all(root.join("sys/kernel/iommu_groups/13")).unwrap();
    for (addr, class, driver) in [
        ("0000:01:00.0", "0x030000", "nvidia"),
        ("0000:01:00.1", "0x040300", "snd_hda_intel"),
    ] {
        let d = format!("sys/bus/pci/devices/{addr}");
        write(root, &format!("{d}/vendor"), "0x10de");
        write(root, &format!("{d}/device"), "0x28e0");
        write(root, &format!("{d}/class"), class);
        link(
            root,
            &format!("{d}/driver"),
            &format!("../../../bus/pci/drivers/{driver}"),
        );
        link(
            root,
            &format!("{d}/iommu_group"),
            "../../../kernel/iommu_groups/13",
        );
    }
    write(root, "sys/bus/pci/devices/0000:01:00.0/boot_vga", "0");

    for (port, devnum) in [("3-2", 2), ("3-2:1.0", 0), ("usb3", 1)] {
        let d = format!("sys/bus/usb/devices/{port}");
        write(root, &format!("{d}/busnum"), "3");
        write(root, &format!("{d}/devnum"), &devnum.to_string());
        write(root, &format!("{d}/idVendor"), "258a");
        write(root, &format!("{d}/idProduct"), "01b6");
    }
    write(root, "sys/bus/usb/devices/3-2/product", "Keyboard");

    write(
        root,
        "etc/qemu/bridge.conf",
        "# comment\nallow br0\nallow  virbr0 # trailing\ninclude /etc/qemu/more.conf\n",
    );
    write(
        root,
        "etc/qemu/more.conf",
        "allow br1\ndeny virbr0\ninclude /etc/qemu/bridge.conf\n",
    );
    for (name, state, carrier) in [
        ("br0", "up", "1"),
        ("br1", "down", "0"),
        ("virbr0", "unknown", "1"),
    ] {
        write(root, &format!("sys/class/net/{name}/bridge/stp_state"), "0");
        write(root, &format!("sys/class/net/{name}/operstate"), state);
        write(root, &format!("sys/class/net/{name}/carrier"), carrier);
    }
    write(root, "sys/class/net/br0/brif/enp5s0/port_no", "1");
    write(root, "sys/class/net/br0/brif/tap0/port_no", "2");
    write(root, "sys/class/net/enp5s0/operstate", "up");
    let uefi = |exe: &str, feats: &str| {
        format!(
            r#"{{"description":"d","interface-types":["uefi"],"mapping":{{"device":"flash","executable":{{"filename":"{exe}","format":"raw"}},"nvram-template":{{"filename":"/fw/VARS.fd","format":"raw"}}}},"targets":[{{"architecture":"x86_64","machines":["pc-q35-*"]}}],"features":[{feats}]}}"#
        )
    };
    write(
        root,
        "usr/share/qemu/firmware/50-secure.json",
        &uefi("/fw/CODE.secboot.fd", r#""secure-boot","requires-smm""#),
    );
    write(
        root,
        "usr/share/qemu/firmware/60-plain.json",
        &uefi("/fw/CODE.fd", ""),
    );
    write(
        root,
        "usr/share/qemu/firmware/70-hidden.json",
        &uefi("/fw/HIDDEN.fd", ""),
    );
    write(root, "etc/qemu/firmware/70-hidden.json", "");
    write(
        root,
        "usr/share/qemu/firmware/80-arm.json",
        r#"{"interface-types":["uefi"],"mapping":{"device":"flash"},"targets":[{"architecture":"aarch64","machines":["virt-*"]}]}"#,
    );
    write(root, "usr/share/qemu/firmware/90-broken.json", "{");
}

#[test]
fn probes_fake_host() {
    let dir = tempfile::tempdir().unwrap();
    fake_host(dir.path());
    let h = probe(dir.path());

    assert_eq!(h.cpu.vendor, CpuVendor::Amd);
    assert_eq!(h.cpu.model_name, "Test CPU");
    assert_eq!(
        h.cpu.flags,
        ["svm", "topoext", "constant_tsc", "nonstop_tsc"]
    );
    assert_eq!(h.cpu.scaling_driver.as_deref(), Some("amd-pstate-epp"));
    assert_eq!(h.cpu.cpus.len(), 4);
    let c3 = h.cpu.cpu(3).unwrap();
    assert!(!c3.online);
    assert_eq!(
        (c3.core, c3.siblings.as_slice(), c3.l3.as_slice(), c3.rank),
        (1, &[2, 3][..], &[0, 1, 2, 3][..], Some(197))
    );
    assert_eq!(c3.governor.as_deref(), Some("powersave"));

    assert_eq!(
        h.memory,
        MemoryInfo {
            total_mib: 16000,
            hugepages_2m_total: 512,
            hugepages_2m_free: 500
        }
    );
    assert_eq!(
        h.kvm,
        KvmInfo {
            available: true,
            module: Some("kvm_amd".into()),
            halt_poll_ns: Some(200000),
            apicv: Some(true),
            nested: Some(false)
        }
    );
    assert_eq!(
        h.iommu,
        IommuInfo {
            enabled: true,
            groups: 1
        }
    );

    assert_eq!(h.pci.len(), 2);
    assert_eq!(h.pci[0].driver.as_deref(), Some("nvidia"));
    assert_eq!(h.pci[0].iommu_group, Some(13));
    assert_eq!(h.pci[0].base_class(), Some(3));
    assert_eq!(h.pci[1].address, "0000:01:00.1");

    assert_eq!(h.usb.len(), 1, "interfaces and root hubs are skipped");
    assert_eq!(
        (h.usb[0].vendor.as_str(), h.usb[0].port_path.as_str()),
        ("0x258a", "3-2")
    );
    assert_eq!(h.usb[0].product_name.as_deref(), Some("Keyboard"));

    assert_eq!(h.kernel.release, "6.18.0-test");
    assert_eq!(
        h.kernel.cmdline.get("isolcpus").map(String::as_str),
        Some("2-3")
    );
    assert!(
        !h.kernel.cmdline.contains_key("root"),
        "unrelated options are not kept"
    );

    assert_eq!(h.clock.current.as_deref(), Some("hpet"));
    assert_eq!(
        h.clock.tsc_stable(),
        Some(false),
        "the kernel dropped the TSC"
    );

    assert_eq!(h.bridge_allow, ["br0", "virbr0", "br1"]);
    assert_eq!(h.bridge_deny, ["virbr0"], "include is followed once");
    let br: Vec<_> = h
        .bridges
        .iter()
        .map(|b| (b.name.as_str(), b.up, b.allowed, b.ports.len()))
        .collect();
    assert_eq!(
        br,
        [
            ("br0", true, true, 2),
            ("br1", false, true, 0),
            ("virbr0", true, false, 0)
        ],
        "enp5s0 is no bridge; deny wins over allow"
    );

    let fw: Vec<_> = h
        .firmware
        .iter()
        .map(|f| f.executable.as_deref().unwrap())
        .collect();
    assert_eq!(
        fw,
        ["/fw/CODE.secboot.fd", "/fw/CODE.fd"],
        "hidden, non-x86 and broken descriptors are skipped"
    );
    assert!(h.firmware[0].has_feature("secure-boot"));
    assert!(h.firmware[0].supports_machine("pc-q35-11.1"));
    assert_eq!(
        h.firmware[0].descriptor,
        "/usr/share/qemu/firmware/50-secure.json"
    );
    assert!(
        h.problems.iter().any(|p| p.contains("90-broken")),
        "{:?}",
        h.problems
    );
}

#[test]
fn empty_root_degrades_gracefully() {
    let dir = tempfile::tempdir().unwrap();
    let h = probe(dir.path());
    assert!(h.cpu.cpus.is_empty());
    assert!(!h.kvm.available);
    assert!(!h.iommu.enabled);
    assert_eq!(h.clock.tsc_stable(), None);
    assert!(!h.problems.is_empty());
}

#[test]
fn cpulist_parsing() {
    assert_eq!(parse_cpulist("0-2,8"), Some(vec![0, 1, 2, 8]));
    assert_eq!(parse_cpulist(""), Some(vec![]));
    assert_eq!(parse_cpulist("3-1"), None);
}

#[test]
fn finds_devices_the_host_uses() {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    for a in [
        "0000:01:00.0",
        "0000:02:00.0",
        "0000:03:00.0",
        "0000:05:00.0",
        "0000:06:00.0",
    ] {
        write(r, &format!("sys/bus/pci/devices/{a}/class"), "0x000000\n");
    }
    // The root filesystem on a dm-crypt volume over an NVMe partition.
    write(
        r,
        "proc/self/mountinfo",
        "24 1 0:22 / / rw - btrfs /dev/mapper/root rw\n\
         25 24 259:1 / /boot rw - vfat /dev/nvme0n1p1 rw\n\
         26 24 0:5 / /dev/shm rw - tmpfs tmpfs rw\n\
         27 24 0:23 / /mnt/My\\040Data rw - ext4 /dev/sdb1 rw\n",
    );
    link(r, "dev/mapper/root", "../dm-0");
    link(
        r,
        "sys/class/block/dm-0",
        "../../devices/virtual/block/dm-0",
    );
    write(r, "sys/devices/virtual/block/dm-0/slaves/nvme0n1p2/x", "");
    let nvme = "../../devices/pci0000:00/0000:00:01.2/0000:02:00.0/nvme/nvme0/nvme0n1";
    link(r, "sys/class/block/nvme0n1p2", &format!("{nvme}/nvme0n1p2"));
    link(r, "sys/class/block/nvme0n1p1", &format!("{nvme}/nvme0n1p1"));
    // A USB disk: its xHCI controller counts.
    link(
        r,
        "sys/class/block/sdb1",
        "../../devices/pci0000:00/0000:00:08.3/0000:06:00.0/usb3/3-1/3-1:1.0/host0/sda/sdb1",
    );
    write(r, "proc/swaps", "Filename Type Size Used Priority\n");
    // A screen on the integrated GPU, an unplugged one on the dGPU.
    link(
        r,
        "sys/class/drm/card1",
        "../../devices/pci0000:00/0000:00:08.1/0000:05:00.0/drm/card1",
    );
    write(r, "sys/class/drm/card1-eDP-1/status", "connected\n");
    write(r, "sys/class/drm/card1-eDP-1/enabled", "enabled\n");
    link(
        r,
        "sys/class/drm/card0",
        "../../devices/pci0000:00/0000:00:01.1/0000:01:00.0/drm/card0",
    );
    write(r, "sys/class/drm/card0-DP-1/status", "disconnected\n");
    write(r, "sys/class/drm/card0-DP-1/enabled", "disabled\n");
    // The default route over Wi-Fi.
    write(
        r,
        "proc/net/route",
        "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
         wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\n\
         wlan0\t0001A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\n",
    );
    link(
        r,
        "sys/class/net/wlan0",
        "../../devices/pci0000:00/0000:00:02.2/0000:03:00.0/net/wlan0",
    );

    let h = probe(r);
    let uses = |a: &str| {
        h.pci
            .iter()
            .find(|d| d.address == a)
            .unwrap()
            .host_use
            .clone()
    };
    assert!(uses("0000:01:00.0").is_empty());
    assert_eq!(
        uses("0000:02:00.0"),
        [
            HostUse::Storage {
                device: "dm-0".into(),
                mounts: vec!["/".into()]
            },
            HostUse::Storage {
                device: "nvme0n1p1".into(),
                mounts: vec!["/boot".into()]
            },
        ]
    );
    assert_eq!(
        uses("0000:06:00.0"),
        [HostUse::Storage {
            device: "sdb1".into(),
            mounts: vec!["/mnt/My Data".into()]
        }]
    );
    assert_eq!(
        uses("0000:05:00.0"),
        [HostUse::Display {
            connector: "eDP-1".into()
        }]
    );
    assert_eq!(
        uses("0000:03:00.0"),
        [HostUse::Network {
            interface: "wlan0".into()
        }]
    );
    assert_eq!(
        uses("0000:02:00.0")[1].to_string(),
        "nvme0n1p1 挂载在 /boot"
    );
    // Asked about one device, the answer is the same.
    for d in &h.pci {
        assert_eq!(host_use(r, &d.address), d.host_use, "{}", d.address);
    }
    assert!(host_use(r, "0000:09:00.0").is_empty());
}

#[test]
fn units_are_found_where_systemd_looks() {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    write(r, "etc/systemd/system/kiln-a.service", "[Service]\n");
    write(r, "usr/lib/systemd/system/kiln-b.service", "[Service]\n");
    // A link counts, also when it points out of this tree.
    link(r, "etc/systemd/system/kiln-c.service", "/opt/c.service");
    for unit in ["kiln-a.service", "kiln-b.service", "kiln-c.service"] {
        assert!(has_unit(r, unit), "{unit}");
    }
    for unit in ["kiln-d.service", "", "..", "../system/kiln-a.service"] {
        assert!(!has_unit(r, unit), "{unit}");
    }
}

#[test]
fn time_zones_are_found_under_the_root_only() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "usr/share/zoneinfo/Asia/Shanghai", "TZif");
    assert!(has_timezone(dir.path(), "Asia/Shanghai"));
    assert!(!has_timezone(dir.path(), "Asia/Tokyo"));
    assert!(!has_timezone(dir.path(), "Asia"));
    assert!(!has_timezone(dir.path(), "../zoneinfo/Asia/Shanghai"));
    assert!(!has_timezone(dir.path(), ""));
}
