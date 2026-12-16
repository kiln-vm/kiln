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
        "# comment\nallow br0\nallow  virbr0 # trailing\n",
    );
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

    assert_eq!(h.bridge_allow, ["br0", "virbr0"]);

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
    assert!(!h.problems.is_empty());
}

#[test]
fn cpulist_parsing() {
    assert_eq!(parse_cpulist("0-2,8"), Some(vec![0, 1, 2, 8]));
    assert_eq!(parse_cpulist(""), Some(vec![]));
    assert_eq!(parse_cpulist("3-1"), None);
}
