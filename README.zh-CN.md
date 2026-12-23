# Kiln

[English](README.md) | 简体中文

**Kiln** 是面向工作站与工控场景的 Linux KVM/VFIO 虚拟机管理平台。它不依赖 libvirt，直接通过 QMP 管理 QEMU，提供确定性启动计划预览、感知 L3 缓存域的独占绑核、VFIO PCIe/GPU 直通、带回滚日志的宿主机调优、断网沙箱插件机制以及守护进程崩溃接管能力。

> **最新版本：** `v0.9.3` · **配套生态：** [kiln-qemu](https://github.com/kiln-vm/kiln-qemu) · [kiln-ovmf](https://github.com/kiln-vm/kiln-ovmf) · [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile) · [kiln-vm-check](https://github.com/kiln-vm/kiln-vm-check)

**[文档导航](docs/INDEX.md)** · [配置参考](docs/CONFIG.md) · [接口与行为](docs/PROJECT_SPEC.md) · [项目进度](docs/ROADMAP.md) · [更新日志](docs/CHANGELOG.md)

---

## 总体架构

![Kiln 平台架构图](docs/images/kiln-architecture.svg)

### 进程组成与权限边界

| 程序 | 默认运行身份 | 职责 |
| :--- | :--- | :--- |
| `kilnd` | `root`（systemd 系统服务） | 管理虚拟机配置与历史、宿主机拓扑探测、启动计划生成、资源隔离与回滚日志、QMP 监管，通过 Unix Socket（`/run/kiln/kilnd.sock`）对外提供 API |
| `kiln` | 普通用户（加入 `kiln` 组） | 命令行客户端，直连 `kilnd` 预览启动计划、管理虚拟机生命周期、热插拔 USB、调试/安装插件 |
| `kiln-gateway` | 普通用户 | 可选网页控制台与登录网关，转发 `/api/*` 与 VNC WebSocket 到 `kilnd`（默认 `127.0.0.1:8730`） |
| QEMU / `swtpm` | 专用低权限用户 `kiln-qemu` | 在 QEMU Seccomp 沙箱内运行，仅可访问本机显式交付的镜像、VFIO 组和 USB 设备节点 |

---

## 核心功能

- **启动前确定性计划预览（`kiln plan`）**：不动宿主机任何状态，先完整算出 QEMU 命令行、vCPU 绑核方案、资源交付路径与宿主机改动清单；插件新增或修改的每一项参数均单独标注，计划存在硬错误时返回退出码 `2`。
- **直连 QMP 控制（零 libvirt 依赖）**：以 `-S` 暂停态拉起 QEMU，通过 QMP 查询实时 vCPU 线程号并精准绑核、设置优先级，确认到位后再发送 `cont` 放行客户机。
- **L3 感知的独占绑核与低延迟调优**：支持 `exclusive` / `shared` / `none` / 手动核列表；自动把 QEMU 其他线程与磁盘 IO 线程放到宿主机保留核上；支持 cgroup 隔离宿主机进程、非 VFIO 中断迁移、`performance` 调频与 `kvm.halt_poll_ns` 动态调节。
- **事务式宿主机改动与逆序回滚**：修改 VFIO 驱动绑定、cgroup、IRQ 亲和性、cpufreq 和 KVM 参数前先落盘原值（Undo Journal），虚拟机关机或异常退出后按严格逆序自动还原。
- **崩溃接管与失联恢复**：`kilnd` 重启或被 `SIGKILL` 杀掉时，运行中的 QEMU 与 `swtpm` 不受影响；新 `kilnd` 启动后自动重新接管 QMP 连接，短暂断线切为 `lost` 保留宿主机资源并持续重试。
- **VFIO 直通、原生 `igb` 网卡与 USB 自动回插**：原生支持 GPU/PCIe 直通与 `virtio` / `e1000e` / `igb` 网卡模型；监听 `udev` 事件，直通 USB 外设拔掉再插回时自动重授权并重新接入。
- **Plan v2 断网沙箱插件**：插件进程运行在独立网络命名空间（`CLONE_NEWNET`）中，经标准输入读取 JSON 计划并输出差异补丁，经过 Kiln 独占选项锁定清单与白名单严格校验后才生效。
- **快照、配置历史与运行期热调优**：支持关机态 qcow2 + NVRAM + TPM 一致性快照、版本化配置回滚、不关机热调优（`kiln vm adjust`）、宿主机定时器延迟基准测试（`kiln bench`）与审计日志。

---

## 工作原理与流程

### 1. 启动计划与执行流水线

```mermaid
flowchart LR
    A["vm.toml + host.toml"] --> B["kiln-hostinfo<br/>探测 CPU/L3/IOMMU/PCI/USB"]
    B --> C["kiln-plan<br/>生成基础 Plan v2"]
    C --> D["kiln-plugin<br/>断网沙箱执行插件"]
    D --> E{"白名单与锁定项<br/>合法性校验"}
    E -- "失败（退出码 2）" --> X["中止（宿主机零改动）"]
    E -- "通过" --> F["记录回滚日志并<br/>应用宿主机改动"]
    F --> G["以 kiln-qemu 身份启动<br/>swtpm + QEMU (-S)"]
    G --> H["通过 QMP 绑定 vCPU 线程<br/>并发送 cont 放行"]
    H --> I["客户机运行中"]
```

### 2. 虚拟机状态机与退出回滚

```mermaid
stateDiagram-v2
    [*] --> stopped
    stopped --> starting : vm start
    starting --> running : QMP 绑核完成并 cont
    starting --> stopped : 启动失败自动逆序回滚
    running --> paused : vm pause
    paused --> running : vm resume
    running --> lost : QMP 断线（保留资源）
    lost --> running : 重连成功 / kilnd 重启接管
    running --> shutting_down : vm shutdown (ACPI)
    shutting_down --> stopping : 超时转强停
    running --> stopping : vm stop (强停)
    lost --> stopped : 检测到进程退出 + 逆序回滚
    shutting_down --> stopped : 客户机退出 + 逆序回滚
    stopping --> stopped : 回收进程 + 逆序回滚
```

---

## 开发运行（无需 root）

在 Linux 上准备 **Rust 1.88+**；如需完整网页控制台，另准备 **Node.js 22.12+** 构建前端（`kiln-gateway` 编译时嵌入 `web/dist`，无构建产物时显示占位页）。

```bash
# 可选：构建前端网页
(cd web && IBM_TELEMETRY_DISABLED=true npm ci --ignore-scripts && npm run build)

# 编译守护进程、命令行与网关
cargo build --locked -p kilnd -p kiln-cli -p kiln-gateway
```

在第一个终端使用独立临时目录启动开发守护进程：

```bash
dev_dir=$(mktemp -d /tmp/kiln-dev.XXXXXXXX)
echo "$dev_dir/kilnd.sock"
./target/debug/kilnd --socket "$dev_dir/kilnd.sock" --socket-mode 600 \
  --config-dir "$dev_dir/etc" --state-dir "$dev_dir/state" \
  --run-dir "$dev_dir/run" --audit-log "$dev_dir/audit.log" \
  --plugins-dir "$dev_dir/plugins"
```

在第二个终端保存无磁盘演示配置并预览启动计划：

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

在具备 KVM 的主机上将看到 `stored demo` 与 `plan for demo: ok`（仅预览不启动）。完整的 Win11 独显直通配置见 [docs/CONFIG.md](docs/CONFIG.md#完整示例)。

---

## 安装（systemd）

可直接从 [Releases](https://github.com/kiln-vm/kiln/releases) 下载预编译 `kiln` / `kilnd`，或按如下步骤源码安装（Arch Linux 打包脚本见 [packaging/arch/PKGBUILD](packaging/arch/PKGBUILD)）：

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

**只把可信管理员加入 `kiln` 组**（该组可控制宿主机磁盘、直通设备和虚拟机），加入后重新登录生效：

```bash
sudo usermod -aG kiln "$USER"
```

按需选择一种启用方式：

| 用途 | 命令 |
| :--- | :--- |
| 开机常驻启动 `kilnd` 并处理虚拟机的 [autostart](docs/CONFIG.md#lifecycle) | `sudo systemctl enable --now kilnd.service` |
| 仅按需激活，首次调用 CLI/API 时拉起 `kilnd` | `sudo systemctl enable --now kilnd.socket` |

需要网页控制台时，以普通用户启动网关：

```bash
systemctl --user daemon-reload
systemctl --user enable --now kiln-gateway.service
kiln-gateway login-url
```

> **Ubuntu / Debian 提示**：安装运行依赖 `swtpm swtpm-tools qemu-system-data qemu-utils iproute2 kmod`。若 AppArmor 拦截 `swtpm`，在 `/etc/apparmor.d/local/usr.bin.swtpm` 中放行 `/var/lib/kiln/** rwk,` 与 `/run/kiln/** rwk,` 即可。

---

## 常用 CLI 命令速览

所有命令均支持 `--socket <路径>`（或环境变量 `KILN_SOCKET`）与 `--json`。

| 分类 | 命令 |
| :--- | :--- |
| **基础状态** | `kiln status`、`kiln version`、`kiln whoami` |
| **计划预览** | `kiln plan <名称> [--argv] [--edit <TOML>] [--skip-plugin <插件>]`、`kiln plan --file <文件>` |
| **配置管理** | `kiln vm list\|show\|apply\|edit\|delete`、`kiln vm history list\|show\|revert` |
| **生命周期** | `kiln vm start\|shutdown\|stop\|reset\|pause\|resume\|status` |
| **热调优与运维** | `kiln vm adjust <名称> [--pin …] [--nice …] [--save]`、`kiln vm snapshot list\|create\|revert\|delete`、`kiln vm logs`、`kiln vm vnc` |
| **宿主机与磁盘** | `kiln host [advice\|status\|cpus\|changes\|qemu\|config]`、`kiln disk list\|create` |
| **USB 热插拔** | `kiln usb list <名称>`、`kiln usb attach <名称> <VID:PID>`、`kiln usb detach <名称> <ID>` |
| **监控与基准** | `kiln stats [--all]`、`kiln events`、`kiln log`、`kiln audit`、`kiln bench` |
| **本地插件工具** | `kiln plugin list`、`sudo kiln plugin install <目录>`、`kiln plugin test <目录>`、`kiln plugin input <目录>` |

---

## 检查

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo xtask codegen --check
(cd web && npm run check && npm run check:openapi && npm test && npm run build)
```

修改 API、计划格式或插件协议后，运行 `cargo xtask codegen` 同步更新生成文件。完整测试条件见 [验证说明](docs/PROJECT_SPEC.md#10-验证)。

---

## 目录结构与文档

```text
kiln/
├── api/                 # 自动生成的 OpenAPI 规范与 Plan v2 插件 JSON Schema
├── crates/              # Rust 工作区（kiln-spec、kiln-hostinfo、kiln-plan、kiln-plugin、
│                        # kiln-qmp、kiln-exec、kiln-api、kiln-client、kilnd、kiln-cli、kiln-gateway、xtask）
├── docs/                # 完整设计文档、配置参考与架构图
├── packaging/           # systemd 服务单元、sysusers.d 与 Arch PKGBUILD
├── plugins/             # Rust / Go / jq 插件示例
└── web/                 # 可选 Web 控制台源码
```

从 [文档导航](docs/INDEX.md) 按任务查阅；开发者可先读 [架构说明](docs/ARCHITECTURE.md)，插件作者可从 [插件开发指南](docs/PLUGINS.md#2-快速开始) 入手。

---

## 许可证

本项目采用 [Apache License 2.0](LICENSE) 许可证。
