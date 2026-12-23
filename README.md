# Kiln

English | [简体中文](README.zh-CN.md)

**Kiln** is a Linux KVM/VFIO virtualization platform engineered for dedicated workstations and industrial hosts. It manages QEMU directly over QMP without libvirt, providing deterministic dry-run start planning, exclusive L3-aware CPU pinning, VFIO PCIe/GPU passthrough, host tuning with guaranteed rollback, sandboxed Plan v2 plugins, and daemon crash takeover.

> **Latest Release:** `v0.9.3` · **Ecosystem:** [kiln-qemu](https://github.com/kiln-vm/kiln-qemu) · [kiln-ovmf](https://github.com/kiln-vm/kiln-ovmf) · [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile) · [kiln-vm-check](https://github.com/kiln-vm/kiln-vm-check)

---

## Architecture

![Kiln Platform Architecture](docs/images/kiln-architecture.svg)

### Process & Privilege Boundaries

| Binary | Default Account | Responsibility |
| :--- | :--- | :--- |
| `kilnd` | `root` (systemd service) | Owns VM specs, host probing, start planning, resource isolation, undo journals, QMP supervision, and Unix socket API (`/run/kiln/kilnd.sock`) |
| `kiln` | Unprivileged user (`kiln` group) | Direct CLI client for inspecting host topology, previewing plans, operating VMs, hotplugging USB devices, and testing/installing plugins |
| `kiln-gateway` | Unprivileged user | Optional web console and session proxy forwarding `/api/*` and VNC WebSockets to `kilnd` (default `127.0.0.1:8730`) |
| QEMU / `swtpm` | Dedicated `kiln-qemu` user | Runs inside QEMU seccomp sandbox with only explicitly staged files, disks, VFIO groups, and USB device nodes |

---

## Key Features

- **Deterministic Dry-Run Planning (`kiln plan`)**: Computes the exact QEMU argv, CPU/thread placement, staged resource paths, and host mutations before touching the host. Every argument modified by a plugin is explicitly annotated; invalid plans exit with code `2`.
- **Direct QMP Control (No libvirt)**: Launches QEMU paused (`-S`), queries live vCPU thread IDs over QMP, applies exact core affinity and scheduling priorities, and resumes the guest only after placement is confirmed.
- **Exclusive CPU Pinning & Latency Tuning**: Supports `exclusive`, `shared`, `none`, or explicit CPU lists; aligns emulator and disk IO threads onto reserved host CPUs in the same L3 cache domain; supports cgroup host process isolation, non-VFIO IRQ migration, `performance` cpufreq governor, and `kvm.halt_poll_ns` tuning.
- **Transactional Host Changes & Undo Journal**: Records every host mutation's original value to disk before changing it (VFIO driver bindings, cgroups, IRQ affinities, cpufreq, KVM params) and automatically rolls them back in reverse order when the VM exits.
- **Crash Takeover & Lost-Connection Recovery**: If `kilnd` restarts or crashes (`SIGKILL`), running QEMU and `swtpm` processes keep running undisturbed. On restart, `kilnd` reattaches to existing QMP sockets; temporary QMP disconnects transition the VM to `lost` while preserving host resources and retrying reconnection.
- **VFIO Passthrough, Native `igb` & USB Auto-Replug**: First-class PCIe/GPU passthrough, native `virtio` / `e1000e` / `igb` NIC models, and automatic `udev`-driven re-authorization and re-attachment when passed-through USB peripherals are unplugged and replugged.
- **Plan v2 Sandboxed Plugins**: External executables run in a network-isolated Linux namespace (`CLONE_NEWNET`), read a structured JSON v2 plan on `stdin`, and return strict whitelisted mutations checked against Kiln's protected-option lock list.
- **Snapshots, Config History & Live Tuning**: Offline qcow2 + NVRAM + TPM snapshots, versioned `vm.toml` revision history with instant revert, live runtime tuning (`kiln vm adjust`), host timer latency benchmarking (`kiln bench`), and structured audit logs.

---

## Working Principles

### 1. Start Planning & Execution Pipeline

```mermaid
flowchart LR
    A["vm.toml + host.toml"] --> B["kiln-hostinfo<br/>Probe CPU/L3/IOMMU/PCI/USB"]
    B --> C["kiln-plan<br/>Build Base Plan v2"]
    C --> D["kiln-plugin<br/>Run Plugins in NetNS Sandbox"]
    D --> E{"Whitelist &amp; Lock<br/>Verification"}
    E -- "Invalid (exit 2)" --> X["Abort (Zero Host Changes)"]
    E -- "Valid" --> F["Record Undo Journal &amp;<br/>Apply Host Mutations"]
    F --> G["Launch swtpm + QEMU (-S)<br/>as kiln-qemu + Seccomp"]
    G --> H["QMP Pin vCPU Threads<br/>&amp; Send cont"]
    H --> I["Guest Running"]
```

### 2. VM Lifecycle & Guaranteed Rollback

```mermaid
stateDiagram-v2
    [*] --> stopped
    stopped --> starting : vm start
    starting --> running : QMP pinned &amp; cont
    starting --> stopped : Rollback undo journal on error
    running --> paused : vm pause
    paused --> running : vm resume
    running --> lost : QMP disconnect (resources kept)
    lost --> running : QMP reattached / kilnd takeover
    running --> shutting_down : vm shutdown (ACPI)
    shutting_down --> stopping : Timeout expired
    running --> stopping : vm stop (SIGKILL)
    lost --> stopped : QEMU exit detected + rollback
    shutting_down --> stopped : Guest exited + reverse rollback
    stopping --> stopped : Process reaped + reverse rollback
```

---

## Quick Start (Rootless Development)

Requires **Rust 1.88+** on Linux (and **Node.js 22.12+** if building the embedded web UI; without `web/dist`, `kiln-gateway` serves a placeholder page).

```bash
# Optional: build embedded web UI
(cd web && IBM_TELEMETRY_DISABLED=true npm ci --ignore-scripts && npm run build)

# Build daemon, CLI, and gateway
cargo build --locked -p kilnd -p kiln-cli -p kiln-gateway
```

Start an isolated development daemon in terminal 1:

```bash
dev_dir=$(mktemp -d /tmp/kiln-dev.XXXXXXXX)
echo "$dev_dir/kilnd.sock"
./target/debug/kilnd --socket "$dev_dir/kilnd.sock" --socket-mode 600 \
  --config-dir "$dev_dir/etc" --state-dir "$dev_dir/state" \
  --run-dir "$dev_dir/run" --audit-log "$dev_dir/audit.log" \
  --plugins-dir "$dev_dir/plugins"
```

Store a minimal diskless demo VM and inspect its start plan in terminal 2:

```bash
export KILN_SOCKET=/tmp/kiln-dev.XXXXXXXX/kilnd.sock
./target/debug/kiln status

demo=$(mktemp /tmp/kiln-demo.XXXXXXXX.toml)
cat > "$demo" <<'TOML'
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

./target/debug/kiln vm apply "$demo"
./target/debug/kiln plan demo
```

On a KVM-capable host, this prints `stored demo` followed by `plan for demo: ok` without booting a guest. For a full workstation/Windows 11 passthrough config, see [docs/CONFIG.md](docs/CONFIG.md).

---

## Installation (systemd)

Prebuilt `kiln` and `kilnd` binaries are published on the [Releases](https://github.com/kiln-vm/kiln/releases) page, or build directly from source (for Arch Linux packaging, see [packaging/arch/PKGBUILD](packaging/arch/PKGBUILD)):

```bash
(cd web && IBM_TELEMETRY_DISABLED=true npm ci --ignore-scripts && npm run build)
cargo build --release --locked -p kilnd -p kiln-cli -p kiln-gateway

sudo install -Dm755 -t /usr/bin target/release/kilnd target/release/kiln target/release/kiln-gateway
sudo install -Dm644 packaging/sysusers.d/kiln.conf /usr/lib/sysusers.d/kiln.conf
sudo systemd-sysusers /usr/lib/sysusers.d/kiln.conf
sudo install -Dm644 -t /usr/lib/systemd/system packaging/systemd/kilnd.socket packaging/systemd/kilnd.service
sudo install -Dm644 -t /usr/lib/systemd/user packaging/systemd/kiln-gateway.service
sudo systemctl daemon-reload
```

Grant access **only to trusted host administrators** (members of `kiln` can manage disks, PCI/USB passthrough, and VMs), then log in again:

```bash
sudo usermod -aG kiln "$USER"
```

Choose a daemon activation mode:

| Mode | Command |
| :--- | :--- |
| Always-on service (required for VM `autostart` on boot) | `sudo systemctl enable --now kilnd.service` |
| Socket-activated on first CLI/API request | `sudo systemctl enable --now kilnd.socket` |

Optional web gateway (runs under your regular user):

```bash
systemctl --user daemon-reload
systemctl --user enable --now kiln-gateway.service
kiln-gateway login-url
```

> **Ubuntu / Debian note:** Install runtime dependencies `swtpm swtpm-tools qemu-system-data qemu-utils iproute2 kmod`. If AppArmor restricts `/usr/bin/swtpm`, allow `/var/lib/kiln/** rwk,` and `/run/kiln/** rwk,` in `/etc/apparmor.d/local/usr.bin.swtpm`.

---

## Essential CLI Reference

All commands accept `--socket <PATH>` (or `KILN_SOCKET`) and `--json`.

| Category | Commands |
| :--- | :--- |
| **Status** | `kiln status`, `kiln version`, `kiln whoami` |
| **Planning** | `kiln plan <VM> [--argv] [--edit <TOML>] [--skip-plugin <NAME>]`, `kiln plan --file <TOML>` |
| **VM Config** | `kiln vm list\|show\|apply\|edit\|delete`, `kiln vm history list\|show\|revert` |
| **Lifecycle** | `kiln vm start\|shutdown\|stop\|reset\|pause\|resume\|status` |
| **Live Tuning & Ops** | `kiln vm adjust <VM> [--pin …] [--nice …] [--save]`, `kiln vm snapshot list\|create\|revert\|delete`, `kiln vm logs`, `kiln vm vnc` |
| **Host & Storage** | `kiln host [advice\|status\|cpus\|changes\|qemu\|config]`, `kiln disk list\|create` |
| **USB Hotplug** | `kiln usb list <VM>`, `kiln usb attach <VM> <VID:PID>`, `kiln usb detach <VM> <ID>` |
| **Observability** | `kiln stats [--all]`, `kiln events`, `kiln log`, `kiln audit`, `kiln bench` |
| **Plugins (Local)** | `kiln plugin list`, `sudo kiln plugin install <DIR>`, `kiln plugin test <DIR>`, `kiln plugin input <DIR>` |

---

## Development & Verification

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo xtask codegen --check
(cd web && npm run check && npm run check:openapi && npm test && npm run build)
```

Whenever API types, plan schemas, or plugin contracts change, run `cargo xtask codegen` to regenerate `api/openapi.json`, JSON schemas, and TypeScript bindings.

---

## Repository Structure & Documentation

```text
kiln/
├── api/                 # Generated OpenAPI spec & Plan v2 plugin JSON schemas
├── crates/              # Rust workspace (kiln-spec, kiln-hostinfo, kiln-plan, kiln-plugin,
│                        # kiln-qmp, kiln-exec, kiln-api, kiln-client, kilnd, kiln-cli, kiln-gateway, xtask)
├── docs/                # Detailed documentation (Chinese) & architecture diagrams
├── packaging/           # systemd units, sysusers.d, and Arch PKGBUILD
├── plugins/             # Reference example plugins (Rust, Go, jq)
└── web/                 # Optional Svelte/TypeScript web console
```

- [Documentation Index (zh-CN)](docs/INDEX.md) · [Configuration Reference](docs/CONFIG.md) · [Architecture](docs/ARCHITECTURE.md) · [Specification & API](docs/PROJECT_SPEC.md) · [Plugin Development Guide](docs/PLUGINS.md) · [Roadmap](docs/ROADMAP.md) · [Changelog](docs/CHANGELOG.md)

---

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
