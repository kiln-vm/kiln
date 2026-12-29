//! Turns a configuration into a plan. The order of `-device` arguments is
//! deterministic: root ports first, then devices in configuration order.

use std::collections::{BTreeMap, BTreeSet};

use kiln_hostinfo::{
    CpuVendor, DiskImage, FirmwareDescriptor, FirmwareInterface, HostInfo, PciDevice,
};
use kiln_spec::*;

use crate::clock::{self, ClockPlan, Source};
use crate::identity::Deriver;
use crate::placement::{Placement, place};
use crate::qemu::{Arg, Opts};
use crate::*;

/// Free PCIe root ports left for hot-plugging devices later.
mod args;
mod checks;
mod devices;
mod disks;
mod firmware;
mod host_changes;
mod identity;
mod machine;
mod network;

const SPARE_ROOT_PORTS: usize = 2;
/// The socket resources of the control channel and the screen.
const QMP: &str = "socket:qmp";
const VNC: &str = "socket:vnc";
/// SATA ports on the q35 built-in AHCI controller.
const SATA_PORTS: usize = 6;
/// Units kept off the vCPUs' CPUs by `cpu.isolate_host`.
const HOST_UNITS: &[&str] = &["init.scope", "system.slice", "user.slice"];

struct Builder<'a> {
    spec: &'a VmSpec,
    host: &'a HostInfo,
    ctx: &'a PlanContext,
    windows: bool,
    clock: ClockPlan,
    /// IO threads created for disks.
    iothreads: usize,
    notes: Notes,
    resources: Vec<Resource>,
    head: Vec<Arg>,
    ports: Vec<Arg>,
    devices: Vec<Arg>,
    tail: Vec<Arg>,
    helpers: Vec<Helper>,
    host_changes: Vec<HostChangeEntry>,
}

pub(crate) fn build(spec: &VmSpec, host: &HostInfo, ctx: &PlanContext) -> Plan {
    let mut b = Builder {
        spec,
        host,
        ctx,
        windows: spec.guest.os == GuestOs::Windows,
        clock: ClockPlan::default(),
        iothreads: 0,
        notes: Notes::default(),
        resources: Vec::new(),
        head: Vec::new(),
        ports: Vec::new(),
        devices: Vec::new(),
        tail: Vec::new(),
        helpers: Vec::new(),
        host_changes: Vec::new(),
    };

    b.check_host();
    b.check_ids();
    let placement = place(spec, host, ctx, &mut b.notes);
    b.clock = clock::resolve(spec, host, &placement, &mut b.notes);
    let identity = b.identity();

    b.services();
    b.base(&identity);
    let firmware = b.firmware();
    b.machine_cpu_memory(&placement, firmware.as_ref());
    b.usb_controller();
    b.disks(&identity);
    b.iothread_note(&placement);
    b.networks(&identity);
    b.passthrough();
    for _ in 0..SPARE_ROOT_PORTS {
        b.root_port();
    }
    b.tpm();
    b.display();
    b.usb_devices();
    b.tuning(&placement);
    b.extra_args();

    let mut args = b.head;
    args.extend(b.ports);
    args.extend(b.devices);
    args.extend(b.tail);
    // The VM's own QEMU, else host.toml's, else kilnd's --qemu.
    let binary = spec
        .qemu
        .binary
        .clone()
        .or_else(|| ctx.host_config.qemu.binary.clone())
        .unwrap_or_else(|| ctx.qemu_binary.clone());
    let mut plan = Plan {
        plan_version: PLAN_VERSION,
        vm: spec.name.to_string(),
        vm_id: spec.id.clone(),
        ok: true,
        resources: b.resources,
        qemu: QemuCommand {
            binary,
            args,
            env: QemuEnv {
                tz: b.clock.timezone.clone(),
            },
            qmp: ResourceId::kiln(QMP),
            vnc: (spec.display.kind == DisplayKind::Vnc).then(|| ResourceId::kiln(VNC)),
        },
        helpers: b.helpers,
        host_changes: b.host_changes,
        placement,
        identity,
        plugins: spec.plugins.iter().map(|p| p.name.clone()).collect(),
        notes: b.notes.0,
    };
    plan.refresh();
    if !spec.qemu.arg.is_empty() {
        crate::edits::apply_arg_edits(&mut plan, &spec.qemu.arg, crate::edits::SOURCE_CONFIG);
    }
    plan
}

/// A host PCI function to pass through and its optional ROM file.
type Function = (String, Option<String>);

/// The firmware chosen for a UEFI guest.
struct ChosenFirmware {
    code: String,
    vars: String,
    secure: bool,
    requires_smm: bool,
}

fn disk_id(d: &Disk, i: usize) -> String {
    d.id.clone().unwrap_or_else(|| format!("disk{i}"))
}

fn net_id(n: &Network, i: usize) -> String {
    n.id.clone().unwrap_or_else(|| format!("net{i}"))
}

fn usb_id(u: &UsbPassthrough, i: usize) -> String {
    u.id.clone().unwrap_or_else(|| format!("usb{i}"))
}
