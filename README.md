<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/banner-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/banner-light.svg">
  <img alt="kiln — Direct-QMP KVM/VFIO orchestration for dedicated workstations" src="docs/images/banner-light.svg" width="100%">
</picture>

<p>
  <a href="https://github.com/kiln-vm/kiln/releases"><img alt="Release" src="https://img.shields.io/github/v/release/kiln-vm/kiln?style=flat-square&color=c2410c"></a>
  <a href="LICENSE"><img alt="License" src="https://img.shields.io/github/license/kiln-vm/kiln?style=flat-square"></a>
  <img alt="Rust 1.88+" src="https://img.shields.io/badge/rust-1.88%2B-c2410c?style=flat-square">
  <img alt="Platform: Linux x86_64 with KVM" src="https://img.shields.io/badge/platform-Linux%20x86__64%20%2B%20KVM-555?style=flat-square">
  <img alt="QEMU over QMP, no libvirt" src="https://img.shields.io/badge/QEMU-QMP%2C%20no%20libvirt-555?style=flat-square">
</p>

<p><b>English</b> · <a href="README.zh-CN.md">简体中文</a></p>

<p>
  <a href="#overview">Overview</a> ·
  <a href="#features">Features</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#installation">Installation</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#reference">Reference</a>
</p>

</div>

Kiln runs KVM virtual machines on a Linux host that is dedicated to them: an industrial
PC, a lab machine, a workstation with a passed-through GPU. A root daemon, `kilnd`, drives
QEMU directly over QMP, without libvirt. Before anything touches the host it computes a
complete start plan you can read — the exact QEMU command, which host CPU every vCPU gets,
which host settings change — and every host change it makes is journaled and undone when
the VM stops.

> [!TIP]
> **Recommended setup: the full kiln-vm stack.** Run VMs with [Kiln](https://github.com/kiln-vm/kiln), use
> [kiln-qemu](https://github.com/kiln-vm/kiln-qemu) as the QEMU binary and [kiln-ovmf](https://github.com/kiln-vm/kiln-ovmf) as the UEFI
> firmware, add [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile) for a coherent OEM hardware
> identity, and check the result inside Windows with [kiln-vm-check](https://github.com/kiln-vm/kiln-vm-check). Each
> part also works on its own with stock QEMU and OVMF, but only together does one identity reach
> SMBIOS, ACPI, PCI and the firmware: kiln-qemu patch 0002 adds the QEMU options
> kiln-hardware-profile writes, and kiln-ovmf applies the identity to the tables the firmware
> builds itself.

## Overview

Kiln is for people who give a machine to one or a few VMs and care where each thread runs:
latency-sensitive Windows guests with VFIO passthrough, control and HMI software on an
industrial PC, build or test VMs pinned next to them. It replaces a stack of hand-written
QEMU scripts, `virsh` XML and ad-hoc `sysfs` tweaks with one declarative TOML file per VM,
a planner you can dry-run, and a daemon that cleans up after itself.

| At a glance | |
| :--- | :--- |
| Version | v0.11.1 ([changelog](docs/CHANGELOG.md), in Chinese) |
| Components | `kilnd` (root daemon), `kiln` (CLI); HTTP + JSON API v1 on a Unix socket |
| Hypervisor | QEMU with KVM, controlled over QMP; recommended: [kiln-qemu](https://github.com/kiln-vm/kiln-qemu), any other build can be selected per host or per VM |
| Language | Rust 2024 edition, minimum Rust 1.88 |
| Platform | Linux x86_64 with KVM and systemd; an IOMMU for PCI passthrough |
| Configuration | One TOML file per VM (`/etc/kiln/vms/<name>.toml`) plus an optional `/etc/kiln/host.toml` |
| License | [Apache-2.0](LICENSE) |
| Related | [kiln-qemu](https://github.com/kiln-vm/kiln-qemu) · [kiln-ovmf](https://github.com/kiln-vm/kiln-ovmf) · [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile) · [kiln-vm-check](https://github.com/kiln-vm/kiln-vm-check) |

The design documents under [`docs/`](docs/INDEX.md) are written in Chinese. The CLI prints
English; some plan notes and host advice are still printed in Chinese.

## Features

### Plan before you start

- **Dry-run start plans.** `kiln plan <vm>` computes everything a start would do — the QEMU
  command, CPU placement, the files and devices handed to QEMU, host changes, firmware,
  clock choice, identity values and notes — without touching the host. `kiln plan --file
  <toml>` does the same for a file that is not stored yet.
- **Structured arguments with IDs and provenance.** Every QEMU argument in a plan has a
  stable ID (`cpu`, `rtc`, `net0`, `blockdev:disk0-file`, …) and a source: `kiln`,
  `config`, `once`, `plugin:<name>`, or combinations such as `kiln+plugin:<name>`. The
  text view lists what plugins added or changed; `--json` gives the full structure and
  `--argv` prints only the rendered command line.
- **Edits without forking the generator.** `[[qemu.arg]]` entries in the VM file change an
  argument by ID (`set`, `unset`, `value`, `remove`) or add a new one. Entries needed only
  now and then get `with = "<set>"`: they stay out until a start asks for them with
  `kiln vm start <vm> --with <set>`. For a one-off change, `--edit '{ id = "cpu", unset =
  ["invtsc"] }'` and `--skip-plugin <name>` apply without changing the file; `kiln plan`
  takes the same options to preview them.
- **Errors stop the start.** Notes carry a level (`info`, `warn`, `error`) and a stable code
  such as `placement.pin_taken` or `pci.group_incomplete`. A plan with an error cannot
  start and `kiln plan` exits with status `2`. A preview reserves nothing; the real start
  re-plans against the host as it is then.
- **Resources instead of paths.** Disk images, firmware, ACPI tables, sockets, taps and
  passthrough devices are listed as typed resources and referenced as `@{id}` in the
  arguments. kilnd opens images itself and passes file descriptors (`-add-fd`), so image
  files keep their owner and permissions. A changed qcow2 backing chain between plan and
  start is refused (`plan_stale`).

### Direct QMP control

- **No libvirt.** kilnd starts QEMU with `-S` (paused), `-nodefaults`, a QMP socket and a
  seccomp sandbox, then over QMP reads the vCPU thread IDs (`query-cpus-fast`) and IO
  threads (`query-iothreads`), sets each thread's affinity and nice value, and only then
  sends `cont`.
- **Exit reasons survive.** Every plan carries `-action shutdown=pause,panic=pause`: when the
  guest shuts down or panics, QEMU pauses and kilnd reads why before it lets QEMU exit. The
  reason (`guest_shutdown`, `user_shutdown`, `forced`, `external_stop`, `guest_crashed`,
  `qemu_failed`, `unknown`) and the last 10 lines of the QEMU log are kept as `last_exit`.
- **Bring your own QEMU.** The binary is chosen per VM (`[qemu] binary`), per host
  (`host.toml`) or by `kilnd --qemu`; `kiln host qemu [<path>]` checks that a path is a
  usable QEMU.

### CPU placement

- **Four modes.** `cpu.pin` is `exclusive` (default), `shared`, `none`, or an explicit host
  CPU list such as `"0-7,16-23"`. With a list and a guest with SMT, guest cores are paired
  to physical cores and their SMT siblings, whatever the host's sibling numbering.
- **Whole cores, L3-aware.** `exclusive` hands out whole free physical cores (SMT siblings
  included) that no other running VM holds: one L3 domain if one has enough, otherwise
  domains filled fastest first, and within a domain the best-ranked cores (the firmware's
  preferred-core ranking). Not enough cores is an error that names who holds what. See the
  [placement map](#cpu-placement-map).
- **Reserved cores for the host.** `host.toml` `cpu.reserved = "auto"` keeps the lowest
  physical core of every L3 domain for the host (on a 16-core, two-domain Ryzen 9 7945HX:
  CPUs 0-1 and 16-17); a CPU list overrides it. VMs never get reserved cores for vCPUs.
- **Emulator and IO threads.** For `exclusive` and CPU lists, QEMU's other threads run on
  the reserved cores, preferring the vCPUs' L3 domain; `cpu.emulator_cpus` and
  `cpu.iothread_cpus` override this. `shared` VMs float in the pool of unreserved, unheld
  CPUs and are moved automatically when an exclusive VM starts or stops.
- **Cache topology.** `cpu.cache = "auto"` passes the host's cache description to the guest
  only when `model = "host"` and all vCPUs sit in one L3 domain.

### Host tuning with an undo journal

- **Per-VM tuning switches.** `cpu.isolate_host` limits `init.scope`, `system.slice` and
  `user.slice` to the CPUs the VM does not hold (systemd `AllowedCPUs`, via D-Bus);
  `cpu.migrate_irqs` moves movable host IRQs off them (VFIO IRQs stay); `cpu.performance`
  sets the `performance` cpufreq governor on the vCPUs' CPUs; `cpu.vcpu_nice` sets the vCPU
  threads' nice value; `cpu.guest_pm` adds `-overcommit cpu-pm=on`; `[kvm] halt_poll_ns`
  sets the KVM module parameter while the VM runs. The first three need pinned vCPUs.
- **Journal first, then change.** For each change kilnd reads the current value, writes it to
  `/var/lib/kiln/journal/<vm-id>.json` (mode 0600, synced to disk) and only then writes the
  new value. On stop, or when any start step fails, the steps are undone in reverse order.
- **Only Kiln's values are undone.** A value that someone else changed in the meantime is kept,
  with a warning. A journal from an earlier boot is void. Changes shared by several running
  VMs (`_isolate`, `_irqs`, `_governor`, `_kvm-<param>`) are merged and stay until the last
  VM that needs them stops; conflicting `halt_poll_ns` values are refused
  (`host_change_clash`).
- **Inspect and advise.** `kiln host changes` lists the changes in effect, grouped by owner
  with original and current values. `kiln host advice` checks virtualization, IOMMU, SMT and
  TSC and suggests kernel parameters (`iommu=pt`, `nohz_full`, `rcu_nocbs`); it changes
  nothing. Kiln never edits the boot loader or BIOS.

### Supervision, crash takeover and lifecycle

- **kilnd can restart under running VMs.** QEMU and swtpm run in their own session and their
  own `kiln-<vm-id>.scope`, and `kilnd.service` uses `KillMode=process`. A new kilnd reads
  `/run/kiln/instances/<ID>/runtime.json`, accepts a process only if its PID and start time
  match, reconnects to QMP and takes the VM over.
- **The `lost` state.** If QMP is unreachable but the process may still run, the VM is `lost`:
  its CPUs, host changes and device grants stay held, kilnd retries QMP every 10 seconds
  without limit, and `kiln vm stop` ends the process by its verified identity before
  anything is released. A record whose plan kilnd cannot read is managed in a degraded mode
  (status, shutdown, stop; no live adjust).
- **Lifecycle policy.** `[lifecycle]` sets `autostart`, `autostart_order`, `autostart_delay`,
  `on_crash = "stop" | "restart"` and `restart_limit = "3/10m"`. The desired state is
  stored per VM with the boot ID, so kilnd can tell a host reboot from its own restart.
  Autostart is covered by automated tests with simulated boot IDs; acceptance on a real
  host reboot is still pending ([roadmap](docs/ROADMAP.md), in Chinese).
- **Host shutdown.** When the whole host shuts down, kilnd presses every VM's power button and
  waits up to `host.toml` `[shutdown] timeout` (default 2 min, at most 9 min) before forcing
  the rest off.
- **Host services.** `[lifecycle] services` names systemd services (only
  `kiln-<name>.service`) that are on while the VM runs, for setup and cleanup of your own.
  They start before every other host change and stop once all of those are undone. If one
  fails, you are warned and told why, and the VM starts without it.
- **A graphics card without logging out.** The bundled `kiln-gpu-handoff.service` takes an
  NVIDIA card from a running KDE desktop before the VM starts and hands it back after
  shutdown. It runs only for VMs that list it; see
  [docs/GPU_HANDOFF.md](docs/GPU_HANDOFF.md) (in Chinese).

### Devices

- **VFIO passthrough with guard rails.** `[[pci]]` devices are checked at plan time: the
  device must exist, the IOMMU must be on, every device of its IOMMU group must be listed,
  bridges are refused, and the boot display gets a warning. Devices the host is using — a
  lit display, storage with mounted partitions or swap, the default-route NIC — are an
  error; `force = true` or a configured host service turns it into a warning, and the host
  is checked again right before the driver changes. At start, devices move to `vfio-pci`
  through `driver_override` and go back to their original driver on stop; kilnd refuses to
  unbind a GPU while host processes hold `/dev/dri/*` or `/dev/nvidia*` open, and lists them.
- **PCIe layout.** Every PCIe device gets its own root port, functions of one physical slot
  become one multi-function device, and two spare ports are left for hotplug.
- **USB hotplug and replug.** `[[usb]]` devices are matched by vendor and product ID
  (`optional = true` skips a missing one). At runtime `kiln usb attach <vm> <vendor:product>`
  or `--bus/--addr` plugs a device in for this run. kilnd listens to kernel uevents: when a
  device attached by ID is unplugged and plugged back, it hands the new device node to
  QEMU's user and QEMU reconnects. Two host devices with the same ID are never handed over
  (`usb_ambiguous`), so the host keeps its own identical keyboard.
- **Networking.** `[[network]]` modes `user` (with `forward` rules), `bridge` and `tap`; NIC
  models `virtio`, `e1000e` and `igb`. For bridges kilnd creates the tap itself, checks
  `/etc/qemu/bridge.conf`, and hands the open tap to QEMU.
- **Disks.** Buses `nvme`, `virtio` and `sata`; `qcow2` or `raw` files and block devices;
  `cache = "none"` (default), `aio = "io_uring"` (default), `native` or `threads`; `discard`
  on by default; one IO thread per virtio disk by default; CD-ROMs on SATA, read-only.
  `kiln disk create <name> --size 128G` creates a qcow2 image through kilnd and never
  overwrites.

### Firmware, TPM, Hyper-V and clocks

- **Firmware from descriptors.** UEFI firmware is chosen from QEMU firmware descriptor files
  (`/usr/share/qemu/firmware`, overridable from `/etc/qemu/firmware`); `secure_boot = "auto"`
  picks a Secure Boot build for Windows, enables SMM when required, and warns when the
  variable template has no enrolled keys. Per-VM UEFI variables live in `nvram.fd`.
- **TPM 2.0.** `[tpm] enable = "auto"` (on for Windows) runs swtpm as a helper with per-VM
  state in `tpm/`; QEMU starts only after swtpm's socket is ready.
- **Hyper-V enlightenments.** On for Windows by default, using QEMU's recommended set; `hv-avic`
  is added when the host has AVIC/APICv; `exclude` drops an item together with the items
  that depend on it.
- **Clock policy.** `[clock]` resolves `auto` per guest and host: `hv-time` for Windows with
  Hyper-V, TSC for Windows without it, kvmclock otherwise; `invtsc` only when the host's TSC
  is constant and trusted by the kernel. `rtc_timezone` runs the guest RTC in another time
  zone. The plan's `clock.summary` note shows every resolved value. Kiln detects an
  unstable host TSC and points to [docs/HOST_TSC.md](docs/HOST_TSC.md) (in Chinese); it does
  not install fixes.

### Identity, history and operations

- **Deterministic identity.** Each VM has an `[identity] seed`, written on first save. UUID,
  system/board/chassis serials, disk serials and MAC addresses (locally administered unicast)
  are derived as SHA-256(seed ‖ `kiln-identity-v1:` ‖ label): the same every start,
  unrelated across VMs, never copied from the host. Explicit values win. A full OEM
  identity is the job of the [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile)
  plugin.
- **Change the whole identity.** `kiln vm identity list|show|create|use` shows the computer
  the guest sees, makes a new one (`create --brand dell`, from the brands the VM's plugins
  offer) and goes back to any earlier one. Every identity keeps its number for good. A change
  is checked first and applies from the next start; disks and TPM state stay as they are.
- **Config history and safe edits.** Every save keeps the replaced file (latest 50 per VM);
  `kiln vm history list|show|revert`. Saves carry a `revision` and fail with
  `config_changed` if the file changed meanwhile. Edits go through `toml_edit`, so comments
  and layout survive.
- **Snapshots.** `kiln vm snapshot create|list|revert|delete` takes offline snapshots: an
  internal qcow2 snapshot of every writable disk plus copies of `nvram.fd` and `tpm/`.
- **Live adjust.** `kiln vm adjust <vm>` moves vCPU, emulator and IO threads, changes nice
  and the tuning switches on a running VM; anything that would change the QEMU command is
  refused with the list of arguments that need a restart. `--save` writes the change back
  into the file.
- **Observability.** `kiln stats` (host CPU load, per-vCPU busy and wait time from
  `schedstat`, VM exits per second from QMP `query-stats`, sampled every 2 s), `kiln events`,
  `kiln log`, per-run QEMU/swtpm logs (`kiln vm logs`, latest 10 runs), and `kiln bench`,
  a cyclictest-style timer latency measurement on the host CPUs that no VM uses.
- **Remote screen.** VNC goes through a Unix socket, never a TCP port. `kiln vm vnc <vm>`
  bridges it to `127.0.0.1:5900` for a VNC viewer; keyboard and mouse need `--control` and
  `display.input = true`.

### Plan plugins

- **Any language, one JSON in, one JSON out.** A plugin reads `{plan_version, plugin, config,
  host, plan, assets_dir}` on stdin and writes the edited plan on stdout. Plugins run in the
  order of the VM's `[[plugin]]` entries, at plan, start and live-adjust time.
- **Sandboxed and checked.** Plugins run as `kiln-plugin` without network, with a clean
  environment, `no_new_privs`, a timeout (default 10 s, at most 60 s) and a 1 MiB output
  limit. Their result is accepted only if it passes the [five gates](#plugin-gates): an
  allowlist of options they may add or change, protected arguments (`name`, `S`, `qmp`,
  `vnc`, `sandbox`, …), forbidden options (`-monitor`, `-daemonize`, `-set`, …), and no
  file paths except `@{id}` references to files in the plugin's own `assets/`.
- **Testable.** `kiln plugin test <dir>` runs a plugin's fixtures in the same sandbox, twice,
  and fails on any difference; `kiln plugin input` prints the exact stdin for a fixture.
  The repository ships [`plugins/asset-tag`](plugins/asset-tag) (Python) and the same minimal
  plugin in Rust, Go and shell + jq under [`plugins/examples`](plugins/examples). Guide:
  [docs/PLUGINS.md](docs/PLUGINS.md) (in Chinese).

### Security model

- **One privileged process.** Only `kilnd` runs as root, and it listens on no network socket:
  `/run/kiln/kilnd.sock` is `0660 root:kiln`, and every connection is checked again with
  `SO_PEERCRED` and the caller's supplementary groups, so a loosened socket mode does not let
  strangers in.
- **The `kiln` group is root-equivalent.** Its members can point VMs at any disk and pass
  through any device. Add only trusted administrators. Installing plugins needs root.
- **QEMU without privileges.** QEMU and swtpm run as `kiln-qemu` with QEMU's seccomp sandbox
  (`-sandbox on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny`).
  kilnd opens disks and taps for them and grants VFIO groups and USB nodes only while the VM
  runs, then restores the original owner and mode.
- **A sandboxed daemon.** `kilnd.service` keeps a reduced capability set, `NoNewPrivileges`,
  `ProtectSystem=full` and a system-call filter; the unit file explains each option it does
  not enable.
- **Audit trail.** Every request that changes something, every screen connection and every
  refused caller is logged with the caller's kernel-reported uid to
  `/var/log/kiln/audit.log` (JSON lines, 0600, rotated at 8 MiB) and to the journal;
  `kiln audit` reads it.

## Architecture

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/architecture-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/architecture-light.svg">
  <img alt="Kiln architecture: callers, the root daemon kilnd and its crates, the unprivileged QEMU and plugin users, and state on disk" src="docs/images/architecture-light.svg" width="100%">
</picture>

Callers in the `kiln` group reach `kilnd` only through its Unix socket. Inside kilnd the
work flows left to right through library crates that do not depend on the daemon:

| Crate | Role |
| :--- | :--- |
| `kiln-spec` | VM and host TOML: structure, validation (all problems at once, with field paths), schema migration, comment-preserving edits |
| `kiln-hostinfo` | Read-only host probe: CPU topology, L3 domains, core ranks, IOMMU groups, PCI/USB, KVM, firmware descriptors, bridges |
| `kiln-plan` | Pure planner: config + host info → plan v2. No I/O, no clock, no randomness; snapshot-tested. Also the plugin rules |
| `kiln-plugin` | Plugin manifests, trust checks, sandboxed execution, install and fixtures; shared by kilnd and `kiln plugin` |
| `kiln-exec` | Host changes and their undo journal: VFIO binding, cpufreq, IRQs, KVM parameters, systemd `AllowedCPUs`, scopes and host services |
| `kiln-qmp` | Async QMP client: replies matched by ID, event stream, vCPU and IO threads, `cont`, `device_add`/`device_del` |
| `kiln-api` · `kiln-client` | Wire types (OpenAPI 3.1 in [`api/openapi.json`](api/openapi.json)) and the HTTP-over-Unix-socket client |
| `kilnd` · `kiln-cli` | The daemon (API, VM index, start orchestration, supervision, lifecycle, audit) and the `kiln` binary |

`kiln-spec`, `kiln-hostinfo` and `kiln-plan` use no async runtime and need no root, so the
planner is fully tested in unprivileged CI. Details: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)
(in Chinese).

## How it works

### Start pipeline

```mermaid
flowchart LR
    A["vms/NAME.toml<br/>+ host.toml"] --> B["kiln-hostinfo<br/>probe the host"]
    B --> C["kiln-plan<br/>plan v2"]
    C --> D["plugins<br/>sandboxed, checked"]
    D --> E{"errors?"}
    E -- "yes: exit 2" --> X["refused<br/>host untouched"]
    E -- "no" --> F["kiln-exec<br/>journal, then change"]
    F --> G["deliver resources<br/>start swtpm"]
    G --> H["QEMU -S<br/>as kiln-qemu, seccomp"]
    H --> I["QMP: thread IDs<br/>pin, nice"]
    I --> J["cont<br/>guest runs"]
```

`kiln plan` stops after the check. A real start plans again with the CPUs other VMs hold at
that moment (and retries up to three times if a CPU is taken in between). If any later step
fails, delivered resources are released and host changes undone in reverse order.

<a id="cpu-placement-map"></a>

### CPU placement

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/cpu-placement-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/cpu-placement-light.svg">
  <img alt="CPU placement map: two L3 domains with reserved cores, an exclusive Windows VM, a pinned Linux VM and free cores" src="docs/images/cpu-placement-light.svg" width="100%">
</picture>

The map is the real result of `kiln plan win11` on a two-L3 host while `debian-dev` runs
pinned to CPUs 4-7 (output [below](#placement-and-host-changes)).

### Host changes and rollback

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/host-journal-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/host-journal-light.svg">
  <img alt="Host changes are recorded in an undo journal before they are made and undone in reverse order" src="docs/images/host-journal-light.svg" width="100%">
</picture>

### VM lifecycle

```mermaid
stateDiagram-v2
    [*] --> stopped
    stopped --> starting : vm start / autostart
    starting --> running : threads pinned, cont
    starting --> stopped : failure, changes undone
    running --> paused : vm pause
    paused --> running : vm resume
    running --> shutting_down : vm shutdown (power button)
    shutting_down --> stopped : guest powered off
    shutting_down --> stopping : timeout, forced
    running --> stopping : vm stop
    stopping --> stopped : process gone, changes undone
    running --> lost : QMP gone, process may live
    lost --> running : QMP back (retry every 10 s)
    lost --> stopped : exit confirmed, resources released
```

<a id="plugin-gates"></a>

### Plugin gates

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/plugin-gates-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/plugin-gates-light.svg">
  <img alt="The five gates a plan plugin passes: trust, isolation, format, review and provenance" src="docs/images/plugin-gates-light.svg" width="100%">
</picture>

## In action

Real output of `kiln` against a demo daemon on a Ryzen 9 7945HX laptop: the dry run, the
identities and the plugins from 0.11.0, the rest from 0.9.3. It has three VMs:
`debian-dev` (running, pinned to CPUs 4-7), `win11` (stopped, with the
[kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile) plugin) and
`ci-runner` (stopped, diskless). Lines are trimmed where marked with `…`; scratch paths are
shown as the installed paths.

**Daemon, VMs and who holds which CPUs**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-status-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-status-light.svg">
  <img alt="Terminal: kiln status, kiln vm list, kiln vm status and kiln host cpus" src="docs/images/term-status-light.svg">
</picture>

**What kilnd knows about the host**: L3 domains and core ranks, IOMMU groups, the boot
display, firmware descriptors, and suggested kernel parameters.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-host-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-host-light.svg">
  <img alt="Terminal: kiln host and kiln host advice" src="docs/images/term-host-light.svg">
</picture>

**A dry run**: paused start, seccomp sandbox, `@{id}` resources, placement and identity.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-plan-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-plan-light.svg">
  <img alt="Terminal: kiln plan debian-dev" src="docs/images/term-plan-light.svg">
</picture>

<a id="placement-and-host-changes"></a>

**Placement and host changes** for the exclusive Windows VM, with the TPM state and plugin.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-plan-win11-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-plan-win11-light.svg">
  <img alt="Terminal: placement and host changes in kiln plan win11" src="docs/images/term-plan-win11-light.svg">
</picture>

**Provenance**: every argument has an ID and a source; a one-off `--edit` shows up as `once`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-provenance-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-provenance-light.svg">
  <img alt="Terminal: plan arguments with IDs and sources" src="docs/images/term-provenance-light.svg">
</picture>

**Errors stop before the host is touched**: the CPUs are held by another VM and the GPU's
audio function is missing from its IOMMU group.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-plan-errors-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-plan-errors-light.svg">
  <img alt="Terminal: a plan with errors exits with status 2" src="docs/images/term-plan-errors-light.svg">
</picture>

**Another computer for the guest**: every identity keeps its number, and one command goes back.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-identity-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-identity-light.svg">
  <img alt="Terminal: kiln vm identity create, list, show and use" src="docs/images/term-identity-light.svg">
</picture>

**Monitoring from the host side** and **plugins**:

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-stats-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-stats-light.svg">
  <img alt="Terminal: kiln stats" src="docs/images/term-stats-light.svg">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-plugins-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-plugins-light.svg">
  <img alt="Terminal: kiln plugin list and kiln plugin test" src="docs/images/term-plugins-light.svg">
</picture>

## Requirements

| Requirement | Notes |
| :--- | :--- |
| Linux x86_64 with KVM | `/dev/kvm`; hardware virtualization (SVM / VT-x) enabled — `kiln host advice` checks it |
| systemd | socket activation, `AllowedCPUs`, VM scopes, `systemd-sysusers` |
| QEMU | recommended: [kiln-qemu](https://github.com/kiln-vm/kiln-qemu) at `/opt/kiln-qemu/bin/qemu-system-x86_64`; any other `qemu-system-x86_64` works (default `/usr/bin/qemu-system-x86_64`); `qemu-img` for disks |
| swtpm | for TPM 2.0 (on by default for Windows guests) |
| UEFI firmware | recommended: [kiln-ovmf](https://github.com/kiln-vm/kiln-ovmf); any OVMF/edk2 package with QEMU firmware descriptors (e.g. `edk2-ovmf`) also works; not needed for `type = "bios"` |
| `iproute2`, `kmod` | bridge taps; loading `vfio-pci` |
| IOMMU | only for PCI passthrough (`kiln host advice` shows the BIOS option and kernel parameters) |
| Rust 1.88+ | only to build from source |

On Debian/Ubuntu, CI installs `qemu-system-x86 qemu-utils swtpm`. The Arch Linux package
depends on `qemu-system-x86 qemu-img swtpm iproute2 kmod systemd` with `edk2-ovmf` optional.

## Installation

### Prebuilt release

Each [release](https://github.com/kiln-vm/kiln/releases) has a Linux x86_64 archive with the
`kiln` and `kilnd` binaries and `packaging/` for the service setup, and a `SHA256SUMS.txt`:

```bash
curl -LO https://github.com/kiln-vm/kiln/releases/download/v0.11.1/kiln-v0.11.1-linux-x86_64.tar.gz
curl -LO https://github.com/kiln-vm/kiln/releases/download/v0.11.1/SHA256SUMS.txt
sha256sum -c SHA256SUMS.txt
tar -xzf kiln-v0.11.1-linux-x86_64.tar.gz
cd kiln-v0.11.1-linux-x86_64
sudo install -Dm755 -t /usr/bin kilnd kiln
```

Then, in the same directory, [set up the service](#set-up-the-service).

### Arch Linux

[`packaging/arch/PKGBUILD`](packaging/arch/PKGBUILD) builds the tagged release, runs the test
suite in `check()`, and installs the binaries, the systemd units, the card switching script,
the sysusers file and `/usr/lib/kiln/plugins`:

```bash
cd packaging/arch && makepkg -si
```

### From source

```bash
git clone --branch v0.11.1 https://github.com/kiln-vm/kiln.git
cd kiln
cargo build --release --locked -p kilnd -p kiln-cli
sudo install -Dm755 -t /usr/bin target/release/kilnd target/release/kiln
```

### Set up the service

From the extracted archive or the source tree:

```bash
sudo install -Dm644 packaging/sysusers.d/kiln.conf /usr/lib/sysusers.d/kiln.conf
sudo systemd-sysusers /usr/lib/sysusers.d/kiln.conf      # group kiln, users kiln-qemu and kiln-plugin
sudo install -Dm644 -t /usr/lib/systemd/system packaging/systemd/kilnd.socket packaging/systemd/kilnd.service
sudo install -Dm755 -t /usr/bin packaging/gpu-handoff/kiln-gpu-handoff                          # optional: card switching
sudo install -Dm644 -t /usr/lib/systemd/system packaging/gpu-handoff/kiln-gpu-handoff.service   # optional: card switching
sudo install -dm755 /usr/lib/kiln/plugins
sudo systemctl daemon-reload
```

Choose how kilnd starts:

| Mode | Command |
| :--- | :--- |
| At boot (needed for `autostart`) | `sudo systemctl enable --now kilnd.service` |
| On the first request only | `sudo systemctl enable --now kilnd.socket` (without enabling `kilnd.service`) |

Give the socket to trusted administrators only — the `kiln` group is root-equivalent — then
log in again and check the connection:

```bash
sudo usermod -aG kiln "$USER"
kiln status
```

### Recommended companions

Install the kiln-vm QEMU and firmware next to Kiln, then point `host.toml` at that QEMU:

1. [kiln-qemu](https://github.com/kiln-vm/kiln-qemu#installation): install the release binary as
   `/opt/kiln-qemu/bin/qemu-system-x86_64`.
2. [kiln-ovmf](https://github.com/kiln-vm/kiln-ovmf#installation): `sudo ./scripts/install.sh` puts the firmware and its
   QEMU firmware descriptor under `/etc/qemu/`; Kiln selects it through the descriptor.
3. Select the QEMU for every VM in `/etc/kiln/host.toml`:

   ```toml
   schema = 1

   [qemu]
   binary = "/opt/kiln-qemu/bin/qemu-system-x86_64"
   ```

4. For a coherent OEM identity, install [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile#installation)
   and enable it per VM.

`kiln host qemu` then checks that this default QEMU is usable.

## Quick start

### Rootless development daemon

Try the planner without installing anything. A development kilnd runs as your user with its
own directories, so it never takes over VMs of a system service. Host changes (VFIO, IRQs,
cpufreq, isolation) need root and are not available here.

```bash
cargo build --locked -p kilnd -p kiln-cli

dev_dir=$(mktemp -d /tmp/kiln-dev.XXXXXXXX)
./target/debug/kilnd --socket "$dev_dir/kilnd.sock" --socket-mode 600 \
  --config-dir "$dev_dir/etc" --state-dir "$dev_dir/state" \
  --run-dir "$dev_dir/run" --audit-log "$dev_dir/audit.log" \
  --plugins-dir "$dev_dir/plugins"
```

In a second terminal, store a diskless VM and plan it (`KILN_SOCKET` is the path above):

```bash
export KILN_SOCKET=/tmp/kiln-dev.XXXXXXXX/kilnd.sock
./target/debug/kiln status

cat > /tmp/demo.toml <<'TOML'
schema = 2
name = "demo"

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
TOML

./target/debug/kiln vm apply /tmp/demo.toml
./target/debug/kiln plan demo
```

On a KVM-capable host this prints `stored demo` and `plan for demo: ok`. No guest is booted.

### A first VM on an installed host

```bash
kiln disk create debian --size 32G        # /var/lib/kiln/disks/debian.qcow2
$EDITOR debian.toml                        # see Configuration below
kiln vm apply debian.toml                  # validates, adds id and identity seed
kiln plan debian                           # read it before you start
kiln vm start debian
kiln vm vnc debian                         # VNC viewer on 127.0.0.1:5900
kiln vm shutdown debian
```

## Usage

| Task | Commands |
| :--- | :--- |
| See the host | `kiln host`, `kiln host status`, `kiln host advice`, `kiln host cpus`, `kiln host changes` |
| Preview a change | `kiln plan <vm> --edit '<inline [[qemu.arg]]>'`, `kiln plan --file new.toml`, `kiln plan <vm> --argv` |
| Start with extra arguments | `kiln vm start <vm> --with <set>`: adds the `[[qemu.arg]]` entries of the configuration whose `with` names that set |
| Edit safely | `kiln vm edit <vm>` (in `$VISUAL`/`$EDITOR`, checked against the revision), `kiln vm history list <vm>`, `kiln vm history revert <vm> <id>` |
| Change the guest's brand and serial numbers | `kiln vm identity list <vm>`, `kiln vm identity create <vm> --brand <brand>`, `kiln vm identity use <vm> <number>` |
| Retune a running VM | `kiln vm adjust <vm> --pin 8-15 --nice -10 --performance on`, add `--save` to keep it |
| Plug USB in and out | `kiln usb attach <vm> 258a:01b6`, `kiln usb attach <vm> --bus 3 --addr 4`, `kiln usb list <vm>`, `kiln usb detach <vm> <id>` |
| Snapshots | `kiln vm snapshot create <vm> --label before-update`, `kiln vm snapshot revert <vm> <id>` |
| Diagnose | `kiln vm status <vm>` (with `last_exit`), `kiln vm logs <vm> latest`, `kiln log --vm <vm>`, `kiln audit`, `kiln stats --all`, `kiln events` |
| Measure latency | `kiln bench --cpus 4-7 --seconds 30` |
| Use the API | `curl --unix-socket /run/kiln/kilnd.sock http://kilnd/v1/health` (schema: [`api/openapi.json`](api/openapi.json)) |

## Configuration

A VM file, with the defaults spelled out where they matter:

```toml
schema = 2
name = "win11"                  # also the file name: /etc/kiln/vms/win11.toml

[guest]
os = "windows"                  # windows | linux | other: picks bus, NIC, VGA, TPM, Hyper-V defaults

[cpu]
cores = 8
threads = 2
pin = "exclusive"               # exclusive | shared | none | "0-7,16-23"
isolate_host = true
migrate_irqs = true
performance = true
vcpu_nice = -10

[memory]
size = "16G"
prealloc = true

[[disk]]
path = "/var/lib/kiln/images/win11.qcow2"
bus = "nvme"                    # nvme | virtio | sata

[[network]]
mode = "bridge"
bridge = "br0"
model = "igb"                   # virtio | e1000e | igb

[[pci]]                         # list every function of the IOMMU group
address = "0000:01:00.0"
[[pci]]
address = "0000:01:00.1"

[[usb]]
vendor = "0x373b"
product = "0x101b"
optional = true

[lifecycle]
autostart = true
on_crash = "restart"
restart_limit = "3/10m"
```

| Section | Main keys (default) |
| :--- | :--- |
| `[lifecycle]` | `autostart` (false), `autostart_order` (0), `autostart_delay` ("0s"), `on_crash` ("stop"), `restart_limit` ("3/10m"), `services` |
| `[guest]` | `os` ("other") |
| `[cpu]` | `cores`, `threads` (1), `sockets` (1), `model` ("host"), `pin` ("exclusive"), `emulator_cpus`, `iothread_cpus`, `cache` ("auto"), `isolate_host`, `migrate_irqs`, `performance`, `vcpu_nice`, `guest_pm` |
| `[memory]` | `size`, `prealloc` (false), `hugepages` (false, 2M pages) |
| `[firmware]` | `type` ("uefi"), `secure_boot` ("auto"), `code`, `vars_template` |
| `[tpm]` · `[hyperv]` | `enable` ("auto": on for Windows); `[hyperv] exclude` |
| `[clock]` | `source`, `invtsc`, `tsc_frequency`, `hpet`, `rtc_base`, `rtc_timezone`, `rtc_driftfix`, `pit_lost_ticks`, `kvmclock` (all "auto") |
| `[[disk]]` | `path`, `format`, `bus`, `cache` ("none"), `aio` ("io_uring"), `discard` (true), `iothread` ("auto"), `media`, `boot`, `serial`, `readonly` |
| `[[network]]` | `mode` (user · bridge · tap), `model`, `forward`, `bridge`, `mac`, `enable` |
| `[[pci]]` · `[[usb]]` | `address`, `rom`, `force`; `vendor`, `product`, `port`, `optional` |
| `[display]` · `[controllers]` | `type` ("vnc" over a Unix socket · "none"), `vga`, `resolution`, `tablet` (true), `input` (false); `usb` (true) |
| `[kvm]` | `halt_poll_ns` |
| `[identity]` | `seed` (written on save), `uuid`, `serial`, `board_serial`, `brand` (one a plugin offers) |
| `[[plugin]]` · `[qemu]` · `[[qemu.arg]]` | plugin `name` + `config`; `binary`, `machine`, `extra_args`; argument edits by ID, grouped into sets by `with` |
| `[[acpi_table]]` | `file`: extra compiled ACPI tables |

`/etc/kiln/host.toml` (optional, re-read when it changes):

| Key | Default | Meaning |
| :--- | :--- | :--- |
| `cpu.reserved` | `"auto"` | host CPUs never given to vCPUs; `auto` = lowest core of each L3 domain |
| `shutdown.timeout` | `"2m"` | how long a host shutdown waits for guests (at most 9 min) |
| `qemu.binary` | kilnd `--qemu` | QEMU used by VMs that do not name one |
| `qemu.sandbox` | `true` | QEMU's seccomp sandbox; turn off only for features that spawn programs |

Unknown keys are errors, never ignored. Older schema versions are migrated on read with
comments kept. The full reference with every key, default and rule is
[docs/CONFIG.md](docs/CONFIG.md) (in Chinese).

## Reference

All commands accept `--socket <path>` (env `KILN_SOCKET`, default `/run/kiln/kilnd.sock`) and
`--json`.

| Command | What it does |
| :--- | :--- |
| `kiln status` · `version` · `whoami` | daemon health and version, and how the daemon authorized you |
| `kiln plan <vm>` · `--file <toml>` | the start plan; `--argv`, `--with <set>` (repeatable), `--edit <toml>` (repeatable), `--skip-plugin <name>` (repeatable); exit status 2 on errors |
| `kiln host` | probed host: CPUs, L3 domains, KVM, IOMMU, PCI, USB, bridges, firmware |
| `kiln host advice` · `status` · `cpus` · `changes` | kernel/BIOS advice, live status, CPU holders, active host changes (undo journals) |
| `kiln host qemu [<binary>]` · `host config show\|apply\|edit` | check a QEMU binary; view or update `host.toml` |
| `kiln vm list` · `show` · `apply <file>` · `edit` · `delete` | stored configurations; `delete` keeps history, disks and firmware state |
| `kiln vm history list\|show\|revert <vm> [<id>]` | earlier versions of a configuration |
| `kiln vm identity list\|show\|create\|use <vm> [<number>] [--brand <brand>]` | the computer the guest sees: list all it has had, make a new one, go back |
| `kiln vm start <vm>` | plan and start; `--with <set>`, `--edit`, `--skip-plugin` for this start only |
| `kiln vm shutdown <vm> [--timeout <s>]` · `stop` · `reset` · `pause` · `resume` | power control (`shutdown` presses the power button, then stops after the timeout) |
| `kiln vm status [<vm>]` | state, PID, uptime, CPUs, last exit |
| `kiln vm adjust <vm>` | `--pin`, `--emulator-cpus`, `--iothread-cpus`, `--nice`, `--isolate-host`, `--migrate-irqs`, `--performance`, `--halt-poll-ns`, `--save` |
| `kiln vm snapshot list\|create\|revert\|delete <vm> [<id>] [--label <name>]` | offline snapshots of disks and firmware state |
| `kiln vm logs <vm> [<run>\|latest] [--process <name>]` | QEMU and helper logs of the last ten runs |
| `kiln vm vnc <vm> [--control] [--listen <addr>] [--once]` | VNC screen on a local TCP port (default `127.0.0.1:5900`) |
| `kiln disk list [<path>]` · `disk create <name\|path> --size <size>` | default disk directory and free space; new qcow2 image |
| `kiln usb list\|attach\|detach <vm> …` | USB devices of a running VM, this run only |
| `kiln events` · `log [--vm] [--limit]` · `audit [--vm] [--limit]` · `stats [--all]` | state changes, event log, audit log, monitoring samples |
| `kiln bench [--cpus] [--seconds] [--interval-us] [--priority]` | host timer latency per CPU (defaults: free CPUs, 10 s, 1000 µs, SCHED_FIFO 80) |
| `kiln plugin list` · `install <dir>` · `test <dir> [--fixture] [--bless]` · `input <dir> --fixture <f>` | plugins on disk, without kilnd; `--plugins-dir` (env `KILN_PLUGINS_DIR`) |

`kilnd` options (all have defaults for the systemd service):

| Option | Default |
| :--- | :--- |
| `--socket` (env `KILN_SOCKET`) · `--socket-group` · `--socket-mode` · `--allow-uid` | `/run/kiln/kilnd.sock` · `kiln` · `660` · none |
| `--config-dir` (env `KILN_CONFIG_DIR`) · `--plugins-dir` (env `KILN_PLUGINS_DIR`) | `/etc/kiln` · `/usr/lib/kiln/plugins` |
| `--state-dir` · `--run-dir` · `--audit-log` | `/var/lib/kiln` · `/run/kiln` · `/var/log/kiln/audit.log` (empty: journal only) |
| `--qemu` (env `KILN_QEMU`) · `--swtpm` · `--qemu-img` | `/usr/bin/qemu-system-x86_64` · `/usr/bin/swtpm` · `/usr/bin/qemu-img` |
| `--qemu-user` · `--plugin-user` | `kiln-qemu` · `kiln-plugin` |
| `kilnd openapi` | print the OpenAPI document and exit |

The HTTP API (paths, error codes such as `vm_lost`, `cpu_clash`, `restart_needed`) is
described in [docs/PROJECT_SPEC.md](docs/PROJECT_SPEC.md#7-api) (in Chinese) and
[`api/openapi.json`](api/openapi.json).

## Ecosystem

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/ecosystem-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/ecosystem-light.svg">
  <img alt="The Kiln ecosystem: kiln-hardware-profile, kiln, kiln-qemu, kiln-ovmf and kiln-vm-check" src="docs/images/ecosystem-light.svg" width="100%">
</picture>

| Repository | Role | Latest | Language |
| :--- | :--- | :--- | :--- |
| [kiln](https://github.com/kiln-vm/kiln) | Orchestrator: `kilnd` daemon + `kiln` CLI | v0.11.1 | Rust |
| [kiln-qemu](https://github.com/kiln-vm/kiln-qemu) | QEMU 11.1.4 + patches by category | v1.2.2 | C |
| [kiln-ovmf](https://github.com/kiln-vm/kiln-ovmf) | Dynamic OEM UEFI firmware (edk2-stable202611) | v1.1.1 | EDK II / Python |
| [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile) | Plan v2 plugin: coherent OEM hardware identity | v1.5.0 | Python |
| [kiln-vm-check](https://github.com/kiln-vm/kiln-vm-check) | Windows guest identity & consistency inspector | v1.2.0 | Go |

Recommended: run Kiln with kiln-qemu and kiln-ovmf, and add kiln-hardware-profile when the guest
needs a coherent OEM identity (see [Recommended companions](#recommended-companions)). Kiln also
runs with stock QEMU and OVMF.

## Documentation

All documents are in Chinese.

| Document | Contents |
| :--- | :--- |
| [docs/INDEX.md](docs/INDEX.md) | task-oriented index and troubleshooting entry points |
| [docs/CONFIG.md](docs/CONFIG.md) | every VM and host key, defaults, CPU modes, clocks, USB, btrfs notes |
| [docs/PROJECT_SPEC.md](docs/PROJECT_SPEC.md) | current behaviour of kilnd, CLI and API; file locations; tests |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | processes, trust boundaries, crate dependencies, start data flow |
| [docs/PLUGINS.md](docs/PLUGINS.md) | plugin protocol v2, sandbox, rules, testing, full example sources |
| [docs/GPU_HANDOFF.md](docs/GPU_HANDOFF.md) | handing the graphics card to a VM without logging out |
| [docs/HOST_TSC.md](docs/HOST_TSC.md) | diagnosing an unsynchronized host TSC |
| [docs/ROADMAP.md](docs/ROADMAP.md) · [docs/CHANGELOG.md](docs/CHANGELOG.md) | status, pending acceptance, release history |
| [docs/REDESIGN.md](docs/REDESIGN.md) · [docs/MILESTONES.md](docs/MILESTONES.md) | design decisions and historical test records |

## Development

### Checks

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo xtask codegen --check
```

After changing API types, the plan format or the plugin protocol, run `cargo xtask codegen`
to regenerate `api/openapi.json`, the plugin v2 JSON schemas and the example plugin input
and output; CI fails when they are stale. CI also checks the build with Rust 1.88.

| Variable | Effect |
| :--- | :--- |
| `KILN_REQUIRE_EXAMPLES=1` | fail instead of skip when python3, jq or go for the example plugins is missing |
| `KILN_REQUIRE_QEMU=1` · `KILN_REQUIRE_KVM=1` | fail instead of skip without QEMU/swtpm or `/dev/kvm` |
| `KILN_TEST_IMAGE=<qcow2>` | boot a real Linux guest in the tests ([requirements](crates/kilnd/tests/guest.rs)) |
| `INSTA_UPDATE=always` | accept changed plan snapshots (`cargo test -p kiln-plan`) after reviewing the diff |

## Project layout

```text
kiln/
├── crates/
│   ├── kilnd/           # daemon: API, start orchestration, supervision, lifecycle, audit
│   ├── kiln-cli/        # the `kiln` binary
│   ├── kiln-client/     # HTTP client over the Unix socket
│   ├── kiln-api/        # wire types, OpenAPI
│   ├── kiln-spec/       # TOML configuration, validation, migration
│   ├── kiln-hostinfo/   # read-only host probe
│   ├── kiln-plan/       # pure planner and plugin rules
│   ├── kiln-plugin/     # plugin sandbox, install, fixtures
│   ├── kiln-exec/       # host changes and undo journal
│   ├── kiln-qmp/        # QMP client
│   ├── kiln-gateway/    # HTTP gateway
│   └── xtask/           # cargo xtask codegen
├── api/                 # generated OpenAPI and plugin v2 schemas
├── plugins/             # asset-tag and example plugins (Rust, Go, jq)
├── packaging/           # systemd units, sysusers.d, card switching service, Arch PKGBUILD
├── docs/                # documentation (Chinese) and README images
└── web/                 # web UI
```

## License

Kiln is licensed under the [Apache License, Version 2.0](LICENSE).
