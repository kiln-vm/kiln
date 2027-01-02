<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/banner-zh-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/banner-zh-light.svg">
  <img alt="kiln：面向专用工作站的 KVM/VFIO 编排，直连 QMP 管理 QEMU" src="docs/images/banner-zh-light.svg" width="100%">
</picture>

<p>
  <a href="https://github.com/kiln-vm/kiln/releases"><img alt="Release" src="https://img.shields.io/github/v/release/kiln-vm/kiln?style=flat-square&color=c2410c"></a>
  <a href="LICENSE"><img alt="License" src="https://img.shields.io/github/license/kiln-vm/kiln?style=flat-square"></a>
  <img alt="Rust 1.88+" src="https://img.shields.io/badge/rust-1.88%2B-c2410c?style=flat-square">
  <img alt="Platform: Linux x86_64 with KVM" src="https://img.shields.io/badge/platform-Linux%20x86__64%20%2B%20KVM-555?style=flat-square">
  <img alt="QEMU over QMP, no libvirt" src="https://img.shields.io/badge/QEMU-QMP%2C%20no%20libvirt-555?style=flat-square">
</p>

<p><a href="README.md">English</a> · <b>简体中文</b></p>

<p>
  <a href="#概览">概览</a> ·
  <a href="#功能特性">功能特性</a> ·
  <a href="#架构">架构</a> ·
  <a href="#工作原理">工作原理</a> ·
  <a href="#安装">安装</a> ·
  <a href="#快速开始">快速开始</a> ·
  <a href="#命令参考">命令参考</a>
</p>

</div>

Kiln 用来在一台专门跑虚拟机的 Linux 宿主机上运行 KVM 虚拟机：工控机、实验室机器、直通了显卡的工作站。
以 root 运行的守护进程 `kilnd` 不经过 libvirt，直接通过 QMP 管理 QEMU。动宿主机之前，它先算出一份完整、
可读的启动计划：确切的 QEMU 命令、每个 vCPU 分到哪个宿主机 CPU、要改哪些宿主机设置；它做的每一项宿主机
改动都先记进回滚日志，虚拟机停止时再还原。

> [!TIP]
> **推荐搭配：完整的 kiln-vm 组件。** 用 [Kiln](https://github.com/kiln-vm/kiln) 管理虚拟机，用 [kiln-qemu](https://github.com/kiln-vm/kiln-qemu) 作为 QEMU、[kiln-ovmf](https://github.com/kiln-vm/kiln-ovmf) 作为 UEFI 固件，加上 [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile) 生成一致的 OEM 硬件身份，最后在 Windows 里用 [kiln-vm-check](https://github.com/kiln-vm/kiln-vm-check) 核对。各组件也能单独搭配原版 QEMU 和 OVMF 使用，但只有整套配合，同一份身份才能贯穿 SMBIOS、ACPI、PCI 和固件：kiln-qemu 的 0002 补丁提供 kiln-hardware-profile 写入的 QEMU 参数，kiln-ovmf 把身份写进固件自己生成的表。

## 概览

Kiln 面向把一台机器交给一两台虚拟机、并且在意每个线程跑在哪里的人：带 VFIO 直通、对延迟敏感的 Windows
客户机，工控机上的控制和上位机软件，以及绑在旁边的编译、测试虚拟机。它用「每台虚拟机一个声明式 TOML 文件
+ 可以预演的计划引擎 + 会自己收拾现场的守护进程」，取代手写的 QEMU 脚本、`virsh` XML 和零散的 `sysfs` 调整。

| 一览 | |
| :--- | :--- |
| 版本 | v0.11.1（[更新日志](docs/CHANGELOG.md)） |
| 组成 | `kilnd`（root 守护进程）、`kiln`（命令行）；Unix socket 上的 HTTP + JSON API v1 |
| 虚拟化 | QEMU + KVM，通过 QMP 控制；推荐 [kiln-qemu](https://github.com/kiln-vm/kiln-qemu)，也可按宿主机或按虚拟机指定其他构建 |
| 语言 | Rust 2024 edition，最低 Rust 1.88 |
| 平台 | 带 KVM 和 systemd 的 Linux x86_64；PCI 直通需要 IOMMU |
| 配置 | 每台虚拟机一个 TOML 文件（`/etc/kiln/vms/<名称>.toml`），外加可选的 `/etc/kiln/host.toml` |
| 许可证 | [Apache-2.0](LICENSE) |
| 相关仓库 | [kiln-qemu](https://github.com/kiln-vm/kiln-qemu) · [kiln-ovmf](https://github.com/kiln-vm/kiln-ovmf) · [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile) · [kiln-vm-check](https://github.com/kiln-vm/kiln-vm-check) |

详细设计文档在 [`docs/`](docs/INDEX.md)。命令行输出为英文，部分计划提示和宿主机建议仍是中文。

## 功能特性

### 启动前先看计划

- **预演启动计划。** `kiln plan <虚拟机>` 算出一次启动要做的全部事情：QEMU 命令、CPU 分配、交给 QEMU 的
  文件和设备、宿主机改动、固件、时钟选择、身份值和提示，全程不碰宿主机。`kiln plan --file <toml>` 对还没
  保存的文件做同样的事。
- **参数结构化，带 ID 和来源。** 计划里每个 QEMU 参数都有稳定的 ID（`cpu`、`rtc`、`net0`、
  `blockdev:disk0-file` 等）和来源：`kiln`、`config`、`once`、`plugin:<名称>`，或 `kiln+plugin:<名称>`
  这样的组合。文本输出单独列出插件新增和修改的参数；`--json` 给出完整结构，`--argv` 只打印渲染后的命令行。
- **改参数不用改生成器。** 虚拟机文件里的 `[[qemu.arg]]` 按 ID 修改参数（`set`、`unset`、`value`、
  `remove`），也可以新加参数。偶尔才用的几条写上 `with = "<参数组>"`，平时不生效，启动时用
  `kiln vm start <虚拟机> --with <参数组>` 带上。只想临时改一次时，用 `--edit '{ id = "cpu", unset = ["invtsc"] }'`
  和 `--skip-plugin <名称>`，不改文件；`kiln plan` 接受同样的选项，可先预览。
- **有错误就不启动。** 每条提示带级别（`info`、`warn`、`error`）和稳定代码，如 `placement.pin_taken`、
  `pci.group_incomplete`。有错误的计划不能启动，`kiln plan` 以退出码 `2` 结束。预览不预留任何资源，真正启动时
  按当时的宿主机状态重新生成计划。
- **用资源代替路径。** 磁盘镜像、固件、ACPI 表、socket、tap 和直通设备都列为带类型的资源，参数里以 `@{id}`
  引用。镜像由 kilnd 自己打开、以文件描述符（`-add-fd`）交给 QEMU，镜像文件的所有者和权限不用改。qcow2 底层盘链
  在预览和启动之间变了，启动会被拒绝（`plan_stale`）。

### 直连 QMP 控制

- **不用 libvirt。** kilnd 以 `-S`（暂停）、`-nodefaults`、QMP socket 和 seccomp 沙箱启动 QEMU，再经 QMP 读出
  vCPU 线程（`query-cpus-fast`）和 IO 线程（`query-iothreads`），逐个设置绑核和 nice 值，最后才发送 `cont`。
- **退出原因不丢。** 每份计划都带 `-action shutdown=pause,panic=pause`：客户机关机或崩溃时 QEMU 只暂停，kilnd
  读出原因后再让它退出。原因（`guest_shutdown`、`user_shutdown`、`forced`、`external_stop`、`guest_crashed`、
  `qemu_failed`、`unknown`）和 QEMU 日志最后 10 行记为 `last_exit`。
- **QEMU 自己选。** 可以按虚拟机（`[qemu] binary`）、按宿主机（`host.toml`）或用 `kilnd --qemu` 指定程序；
  `kiln host qemu [<路径>]` 检查一个路径能不能当 QEMU 用。

### CPU 分配

- **四种方式。** `cpu.pin` 取 `exclusive`（默认）、`shared`、`none`，或宿主机 CPU 列表如 `"0-7,16-23"`。
  用列表且客户机开超线程时，客户机的核按物理核及其超线程兄弟配对，与宿主机怎么给兄弟线程编号无关。
- **整核分配，感知 L3。** `exclusive` 分配其他运行中虚拟机没占用的整个物理核（含超线程兄弟）：某个 L3 域放得下
  就只用这一个域，否则按速度从快到慢依次填充各域；同一域内优先固件标出的高排名核。核不够时报错，并说明谁占了
  哪些核。见 [CPU 分配图](#cpu-placement-map)。
- **给宿主机留核。** `host.toml` 的 `cpu.reserved = "auto"` 在每个 L3 域留下编号最小的物理核（16 核、两个缓存域
  的 Ryzen 9 7945HX 上是 CPU 0-1 和 16-17），写 CPU 列表可改。保留的核永远不分给 vCPU。
- **QEMU 其他线程和 IO 线程。** `exclusive` 和 CPU 列表时，QEMU 其他线程跑在保留的核上，优先选和 vCPU 同一 L3
  域的；`cpu.emulator_cpus`、`cpu.iothread_cpus` 可改写。`shared` 虚拟机在「未保留、未被占用」的共享池里浮动，
  独占虚拟机启停时自动挪到新的共享池。
- **缓存拓扑。** `cpu.cache = "auto"` 只在 `model = "host"` 且所有 vCPU 位于同一 L3 域时，把宿主机的缓存信息交给
  客户机。

### 带回滚日志的宿主机调优

- **按虚拟机开关。** `cpu.isolate_host` 经 D-Bus 把 `init.scope`、`system.slice`、`user.slice` 限制在虚拟机没占用
  的 CPU 上（systemd `AllowedCPUs`）；`cpu.migrate_irqs` 把能移动的宿主机中断移走（VFIO 中断不动）；
  `cpu.performance` 把 vCPU 所在核的调频策略切到 `performance`；`cpu.vcpu_nice` 设置 vCPU 线程的 nice 值；
  `cpu.guest_pm` 加上 `-overcommit cpu-pm=on`；`[kvm] halt_poll_ns` 在虚拟机运行期间设置 KVM 模块参数。
  前三项需要绑核。
- **先记日志，再修改。** 每一项先读当前值，写进 `/var/lib/kiln/journal/<虚拟机 ID>.json`（权限 0600，落盘），
  再写新值。虚拟机停止，或启动过程中任何一步失败时，按相反顺序还原。
- **只还原 Kiln 设的值。** 期间被别人改过的值保留并给出警告；上一次开机留下的日志作废。多台运行中虚拟机共用的
  改动（`_isolate`、`_irqs`、`_governor`、`_kvm-<参数>`）合并管理，保留到最后一台需要它们的虚拟机停止；
  `halt_poll_ns` 取值冲突时后启动的被拒绝（`host_change_clash`）。
- **查看与建议。** `kiln host changes` 按所有者列出正在生效的改动及原值、现值。`kiln host advice` 检查硬件虚拟化、
  IOMMU、SMT 和 TSC，建议内核参数（`iommu=pt`、`nohz_full`、`rcu_nocbs`），什么也不改。Kiln 不改引导程序和 BIOS。

### 进程监管、崩溃接管与生命周期

- **kilnd 重启不影响虚拟机。** QEMU 和 swtpm 在各自的会话和 `kiln-<虚拟机 ID>.scope` 里运行，`kilnd.service` 用
  `KillMode=process`。新的 kilnd 读取 `/run/kiln/instances/<ID>/runtime.json`，只有 PID 和进程启动时间都对得上才认
  这个进程，重新连上 QMP 并接管。
- **失联状态 `lost`。** QMP 连不上而进程可能还在时，虚拟机进入 `lost`：占用的 CPU、宿主机改动和设备授权都保留，
  kilnd 每 10 秒重试一次、不限次数；`kiln vm stop` 按核实过的进程身份结束它，确认退出后才释放资源。运行记录里的
  计划读不懂时降级管理（能看状态、关机、强停，不能运行中调整）。
- **生命周期策略。** `[lifecycle]` 设置 `autostart`、`autostart_order`、`autostart_delay`、
  `on_crash = "stop" | "restart"` 和 `restart_limit = "3/10m"`。每台虚拟机的期望状态连同开机 ID 一起保存，kilnd
  据此区分宿主机重启和自己重启。开机自启已有模拟开机 ID 的自动化测试，宿主机真实重启下的验收仍待完成
  （见[路线图](docs/ROADMAP.md)）。
- **宿主机关机。** 整台宿主机关机时，kilnd 给所有虚拟机按电源键，最多等 `host.toml` 的 `[shutdown] timeout`
  （默认 2 分钟，最多 9 分钟），之后强制关掉剩下的。
- **宿主机服务。** `[lifecycle] services` 列出虚拟机运行期间要打开的 systemd 服务（只限 `kiln-<名称>.service`），
  用来做自己的准备和收尾。服务在其他宿主机改动之前打开，全部还原后才关；打不开时给出警告，写明原因，照常启动。
- **不注销桌面切换显卡。** 自带的 `kiln-gpu-handoff.service` 在启动虚拟机前让 KDE 桌面放开 NVIDIA 显卡，关机后再还给桌面。
  虚拟机配置里写了才会运行，见 [docs/GPU_HANDOFF.md](docs/GPU_HANDOFF.md)。

### 设备

- **带防护的 VFIO 直通。** `[[pci]]` 在生成计划时检查：设备要存在，IOMMU 要开启，同一 IOMMU 组的设备必须全部
  列出，桥设备拒绝，启动显卡给警告。宿主机正在用的设备（亮着的显示器、有已挂载分区或交换区的存储、默认路由的
  网卡）直接报错，`force = true` 或配置了宿主机服务时改为警告，换驱动前会再查一次。启动时设备经 `driver_override` 换到 `vfio-pci`，停止时换回原驱动；
  宿主机进程开着 `/dev/dri/*`、`/dev/nvidia*` 时拒绝解绑显卡，并列出这些进程。
- **PCIe 布局。** 每个 PCIe 设备独占一个 root port，同一物理槽的功能合成一个多功能设备，另留 2 个空端口供热插拔。
- **USB 热插拔与回插。** `[[usb]]` 按厂商和产品 ID 匹配（`optional = true` 时没插也照常启动）。运行中用
  `kiln usb attach <虚拟机> <厂商:产品>` 或 `--bus/--addr` 接入，只对这次运行生效。kilnd 监听内核 uevent：按 ID 接入
  的设备拔掉再插回后，把新的设备文件交给 QEMU 的用户，QEMU 自己重新连上。宿主机上有两个相同 ID 的设备时一个都不交
  （`usb_ambiguous`），宿主机自己用的同型号键盘不会被拿走。
- **网络。** `[[network]]` 支持 `user`（可配 `forward` 端口转发）、`bridge`、`tap` 三种方式，网卡型号 `virtio`、
  `e1000e`、`igb`。网桥模式下 kilnd 自己建 tap、按 `/etc/qemu/bridge.conf` 检查是否允许，再把打开的 tap 交给 QEMU。
- **磁盘。** 总线 `nvme`、`virtio`、`sata`；`qcow2`、`raw` 文件或块设备；`cache = "none"`（默认）、
  `aio = "io_uring"`（默认）/ `native` / `threads`；`discard` 默认开；每个 virtio 磁盘默认一个 IO 线程；光驱固定
  接 SATA、只读。`kiln disk create <名称> --size 128G` 经 kilnd 创建 qcow2 镜像，从不覆盖已有文件。

### 固件、TPM、Hyper-V 与时钟

- **按描述文件选固件。** UEFI 固件从 QEMU 固件描述文件里挑（`/usr/share/qemu/firmware`，可被
  `/etc/qemu/firmware` 覆盖）；`secure_boot = "auto"` 时 Windows 选带安全启动的固件、需要时开启 SMM，变量模板
  没有预置密钥时给警告。每台虚拟机的 UEFI 变量存在 `nvram.fd`。
- **TPM 2.0。** `[tpm] enable = "auto"`（Windows 默认开）以辅助进程运行 swtpm，状态存在每台虚拟机的 `tpm/`；
  swtpm 的 socket 就绪后才启动 QEMU。
- **Hyper-V 优化。** Windows 默认开启，使用 QEMU 推荐的一组；宿主机开着 AVIC/APICv 时加 `hv-avic`；用
  `exclude` 排除某一项时，依赖它的项一并排除。
- **时钟策略。** `[clock]` 的 `auto` 按客户机和宿主机决定：有 Hyper-V 的 Windows 用 `hv-time`，没有的用 TSC，
  其他系统用 kvmclock；只有宿主机 TSC 恒定且被内核信任时才开 `invtsc`。`rtc_timezone` 让客户机 RTC 按另一个
  时区运行。计划里的 `clock.summary` 提示列出所有实际取值。Kiln 能发现宿主机 TSC 不稳定并指向
  [docs/HOST_TSC.md](docs/HOST_TSC.md)，但不安装任何修复工具。

### 身份、历史与运维

- **确定性身份。** 每台虚拟机有一个 `[identity] seed`，首次保存时写入。UUID、系统/主板/机箱序列号、磁盘序列号和
  MAC 地址（本地管理的单播地址）由 SHA-256(种子 ‖ `kiln-identity-v1:` ‖ 标签) 派生：每次启动相同，不同虚拟机
  之间互不相关，也不复制宿主机的值。手写的值优先。完整的 OEM 身份由
  [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile) 插件负责。
- **更换整套身份。** `kiln vm identity list|show|create|use` 查看客户机看到的是哪台电脑、
  生成一套新的（`create --brand dell`，品牌由虚拟机的插件提供）、换回以前的任何一套。每套身份的序号一直不变。
  先检查再保存，下次启动生效，磁盘和 TPM 状态不动。
- **配置历史与安全编辑。** 每次保存都留下被替换的旧文件（每台保留最新 50 份），用
  `kiln vm history list|show|revert` 查看和回滚。保存时带 `revision`，文件在此期间被改过就以 `config_changed`
  拒绝。修改经 `toml_edit` 完成，注释和排版不变。
- **快照。** `kiln vm snapshot create|list|revert|delete` 拍关机快照：每块可写磁盘的 qcow2 内部快照，加上
  `nvram.fd` 和 `tpm/` 的副本。
- **运行中调整。** `kiln vm adjust <虚拟机>` 在运行中移动 vCPU、QEMU 其他线程和 IO 线程，改 nice 值和调优开关；
  会改变 QEMU 命令的改动一律拒绝，并列出需要重启才能生效的参数。加 `--save` 写回配置文件。
- **可观测性。** `kiln stats`（宿主机 CPU 负载、由 `schedstat` 得到的每个 vCPU 忙碌和等待比例、QMP `query-stats`
  给出的每秒 VM exit 次数，每 2 秒采样）、`kiln events`、`kiln log`、每次运行的 QEMU/swtpm 日志（`kiln vm logs`，
  保留最近 10 次），以及 `kiln bench`：在没有虚拟机使用的宿主机核上，按 cyclictest 的方法测定时器延迟。
- **远程画面。** VNC 只走 Unix socket，不开 TCP 端口。`kiln vm vnc <虚拟机>` 把它桥接到 `127.0.0.1:5900` 给 VNC
  客户端用；键鼠控制需要 `--control` 和 `display.input = true`。

### 计划插件

- **任何语言，一份 JSON 进、一份 JSON 出。** 插件从 stdin 读 `{plan_version, plugin, config, host, plan, assets_dir}`，
  向 stdout 写出修改后的计划。按虚拟机里 `[[plugin]]` 的顺序执行，预览、启动和运行中调整时都会运行。
- **沙箱运行、严格检查。** 插件以 `kiln-plugin` 用户运行，没有网络，环境变量清空，设置 `no_new_privs`，有超时
  （默认 10 秒，最多 60 秒）和 1 MiB 输出上限。结果要通过[五道关卡](#plugin-gates)才被采纳：可新增或修改的选项
  白名单、受保护参数（`name`、`S`、`qmp`、`vnc`、`sandbox` 等）、禁止选项（`-monitor`、`-daemonize`、`-set` 等），
  以及不能写文件路径，只能用 `@{id}` 引用插件自己 `assets/` 里的文件。
- **可测试。** `kiln plugin test <目录>` 在同一个沙箱里把每个用例运行两次，结果不同即失败；`kiln plugin input`
  打印某个用例下插件读到的完整输入。仓库自带 [`plugins/asset-tag`](plugins/asset-tag)（Python），以及
  [`plugins/examples`](plugins/examples) 下同一个最小插件的 Rust、Go、shell + jq 版本。开发指南见
  [docs/PLUGINS.md](docs/PLUGINS.md)。

### 安全模型

- **只有一个特权进程。** 只有 `kilnd` 以 root 运行，而且不监听任何网络端口：`/run/kiln/kilnd.sock` 权限为
  `0660 root:kiln`，每个连接还要用 `SO_PEERCRED` 和调用者的附加组再核对一次，即使 socket 权限被改松，陌生用户
  也进不来。
- **`kiln` 组等同于 root。** 组成员可以让虚拟机使用任意磁盘、直通任意设备。只把可信的管理员加进来；安装插件需要 root。
- **QEMU 没有特权。** QEMU 和 swtpm 以 `kiln-qemu` 运行，并开启 QEMU 的 seccomp 沙箱
  （`-sandbox on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny`）。磁盘和 tap 由 kilnd 打开后
  交给它们，VFIO 组和 USB 设备节点只在虚拟机运行期间授权，之后恢复原来的所有者和权限。
- **守护进程自己也在沙箱里。** `kilnd.service` 只保留必要的能力，开启 `NoNewPrivileges`、`ProtectSystem=full` 和
  系统调用过滤；没有开启的选项，单元文件里逐项写了原因。
- **审计记录。** 每个会改东西的请求、每次远程画面连接、每个被拒绝的调用者，都以内核报告的 uid 记进
  `/var/log/kiln/audit.log`（一行一个 JSON，权限 0600，8 MiB 轮转）和 journal；用 `kiln audit` 查看。

## 架构

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/architecture-zh-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/architecture-zh-light.svg">
  <img alt="Kiln 架构：调用者、以 root 运行的 kilnd 及其各 crate、低权限的 QEMU 与插件用户、磁盘上的状态" src="docs/images/architecture-zh-light.svg" width="100%">
</picture>

`kiln` 组里的调用者只能经 Unix socket 访问 `kilnd`。kilnd 内部的工作从左到右经过一组不依赖守护进程的库 crate：

| crate | 职责 |
| :--- | :--- |
| `kiln-spec` | 虚拟机和宿主机 TOML：结构、校验（一次报出所有问题并带字段路径）、格式迁移、保留注释的修改 |
| `kiln-hostinfo` | 只读宿主机探测：CPU 拓扑、L3 域、核排名、IOMMU 组、PCI/USB、KVM、固件描述文件、网桥 |
| `kiln-plan` | 纯函数计划引擎：配置 + 宿主机信息 → 计划 v2。不读文件、不取时间、不用随机数，用快照测试；插件规则也在这里 |
| `kiln-plugin` | 插件清单、文件信任检查、沙箱运行、安装和测试用例；kilnd 与 `kiln plugin` 共用 |
| `kiln-exec` | 宿主机改动及回滚日志：VFIO 绑定、调频、中断、KVM 参数、systemd `AllowedCPUs`、scope 和宿主机服务 |
| `kiln-qmp` | 异步 QMP 客户端：按 ID 对应回复、事件流、vCPU 和 IO 线程、`cont`、`device_add`/`device_del` |
| `kiln-api` · `kiln-client` | 线上数据类型（OpenAPI 3.1，见 [`api/openapi.json`](api/openapi.json)）和走 Unix socket 的 HTTP 客户端 |
| `kilnd` · `kiln-cli` | 守护进程（API、虚拟机索引、启动编排、进程监管、生命周期、审计）和 `kiln` 可执行文件 |

`kiln-spec`、`kiln-hostinfo`、`kiln-plan` 不用异步运行时、不需要 root，所以计划引擎能在无特权的 CI 里完整测试。
详见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

## 工作原理

### 启动流水线

```mermaid
flowchart LR
    A["vms/NAME.toml<br/>+ host.toml"] --> B["kiln-hostinfo<br/>探测宿主机"]
    B --> C["kiln-plan<br/>生成计划 v2"]
    C --> D["插件<br/>沙箱运行并检查"]
    D --> E{"有错误？"}
    E -- "有：退出码 2" --> X["拒绝启动<br/>宿主机不动"]
    E -- "没有" --> F["kiln-exec<br/>先记日志再修改"]
    F --> G["交付资源<br/>启动 swtpm"]
    G --> H["QEMU -S<br/>kiln-qemu + seccomp"]
    H --> I["QMP 读线程号<br/>绑核、设 nice"]
    I --> J["cont<br/>客户机运行"]
```

`kiln plan` 做到检查这一步为止。真正启动时，按那一刻其他虚拟机占用的 CPU 重新生成计划（中途 CPU 被抢走时最多
重试三次）。之后任何一步失败，已交付的资源都会释放，宿主机改动按相反顺序还原。

<a id="cpu-placement-map"></a>

### CPU 分配

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/cpu-placement-zh-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/cpu-placement-zh-light.svg">
  <img alt="CPU 分配图：两个 L3 缓存域里的保留核、独占的 Windows 虚拟机、手动绑核的 Linux 虚拟机和空闲核" src="docs/images/cpu-placement-zh-light.svg" width="100%">
</picture>

这张图是 `debian-dev` 绑在 CPU 4-7 上运行时，在双 L3 宿主机上执行 `kiln plan win11` 的真实结果（输出见
[下文](#placement-and-host-changes)）。

### 宿主机改动与回滚

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/host-journal-zh-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/host-journal-zh-light.svg">
  <img alt="宿主机改动先写进回滚日志再执行，还原时逆序" src="docs/images/host-journal-zh-light.svg" width="100%">
</picture>

### 虚拟机状态

```mermaid
stateDiagram-v2
    [*] --> stopped
    stopped --> starting : vm start / 开机自启
    starting --> running : 绑核完成并 cont
    starting --> stopped : 失败，还原改动
    running --> paused : vm pause
    paused --> running : vm resume
    running --> shutting_down : vm shutdown（按电源键）
    shutting_down --> stopped : 客户机自行关机
    shutting_down --> stopping : 超时，强制停止
    running --> stopping : vm stop
    stopping --> stopped : 进程结束，还原改动
    running --> lost : QMP 断开，进程可能还在
    lost --> running : QMP 恢复（每 10 秒重试）
    lost --> stopped : 确认退出，释放资源
```

<a id="plugin-gates"></a>

### 插件关卡

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/plugin-gates-zh-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/plugin-gates-zh-light.svg">
  <img alt="计划插件要通过的五道关卡：可信、隔离、格式、审核、来源" src="docs/images/plugin-gates-zh-light.svg" width="100%">
</picture>

## 运行效果

以下是 `kiln` 对一个演示守护进程的真实输出，预演、身份和插件三张来自 0.11.0，其余来自 0.9.3。
宿主机是一台 Ryzen 9 7945HX 笔记本，上面有三台虚拟机：
`debian-dev`（运行中，绑在 CPU 4-7）、`win11`（已停止，启用 [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile)
插件）和 `ci-runner`（已停止，无磁盘）。标 `…` 处有删减；临时路径换成了正式安装后的路径。

**守护进程、虚拟机和 CPU 占用**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-status-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-status-light.svg">
  <img alt="终端：kiln status、kiln vm list、kiln vm status 和 kiln host cpus" src="docs/images/term-status-light.svg">
</picture>

**kilnd 掌握的宿主机信息**：L3 域和核排名、IOMMU 组、启动显卡、固件描述文件，以及建议的内核参数。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-host-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-host-light.svg">
  <img alt="终端：kiln host 和 kiln host advice" src="docs/images/term-host-light.svg">
</picture>

**一次预演**：暂停启动、seccomp 沙箱、`@{id}` 资源、CPU 分配和身份。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-plan-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-plan-light.svg">
  <img alt="终端：kiln plan debian-dev" src="docs/images/term-plan-light.svg">
</picture>

<a id="placement-and-host-changes"></a>

**独占 Windows 虚拟机的 CPU 分配和宿主机改动**，以及 TPM 状态和插件。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-plan-win11-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-plan-win11-light.svg">
  <img alt="终端：kiln plan win11 中的 CPU 分配和宿主机改动" src="docs/images/term-plan-win11-light.svg">
</picture>

**来源标注**：每个参数都有 ID 和来源；只用这一次的 `--edit` 显示为 `once`。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-provenance-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-provenance-light.svg">
  <img alt="终端：计划参数的 ID 和来源" src="docs/images/term-provenance-light.svg">
</picture>

**有错误时在动宿主机之前就停下**：要的 CPU 被另一台虚拟机占着，显卡的音频功能也没有随同一 IOMMU 组列出。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-plan-errors-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-plan-errors-light.svg">
  <img alt="终端：有错误的计划以退出码 2 结束" src="docs/images/term-plan-errors-light.svg">
</picture>

**给客户机换一台电脑**：每套身份都有固定的序号，一条命令就能换回去。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-identity-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-identity-light.svg">
  <img alt="终端：kiln vm identity create、list、show 和 use" src="docs/images/term-identity-light.svg">
</picture>

**从宿主机侧监控**与**插件**：

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-stats-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-stats-light.svg">
  <img alt="终端：kiln stats" src="docs/images/term-stats-light.svg">
</picture>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/term-plugins-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/term-plugins-light.svg">
  <img alt="终端：kiln plugin list 和 kiln plugin test" src="docs/images/term-plugins-light.svg">
</picture>

## 环境要求

| 要求 | 说明 |
| :--- | :--- |
| 带 KVM 的 Linux x86_64 | `/dev/kvm`；开启硬件虚拟化（SVM / VT-x），`kiln host advice` 会检查 |
| systemd | socket 激活、`AllowedCPUs`、虚拟机 scope、`systemd-sysusers` |
| QEMU | 推荐 [kiln-qemu](https://github.com/kiln-vm/kiln-qemu)，装在 `/opt/kiln-qemu/bin/qemu-system-x86_64`；其他 `qemu-system-x86_64` 也能用（默认 `/usr/bin/qemu-system-x86_64`）；磁盘需要 `qemu-img` |
| swtpm | TPM 2.0 用（Windows 客户机默认开启） |
| UEFI 固件 | 推荐 [kiln-ovmf](https://github.com/kiln-vm/kiln-ovmf)；带 QEMU 固件描述文件的 OVMF/edk2 包（如 `edk2-ovmf`）也能用；`type = "bios"` 时不需要 |
| `iproute2`、`kmod` | 网桥 tap；加载 `vfio-pci` |
| IOMMU | 仅 PCI 直通需要（`kiln host advice` 给出 BIOS 选项和内核参数） |
| Rust 1.88+ | 仅从源码构建时需要 |

Debian/Ubuntu 上 CI 安装的是 `qemu-system-x86 qemu-utils swtpm`。Arch Linux 包依赖
`qemu-system-x86 qemu-img swtpm iproute2 kmod systemd`，`edk2-ovmf` 为可选依赖。

<a id="安装systemd"></a>

## 安装

### 预编译版本

每个 [发布版本](https://github.com/kiln-vm/kiln/releases) 都附有 Linux x86_64 压缩包（含 `kiln`、`kilnd` 和安装服务用的
`packaging/`）和 `SHA256SUMS.txt`：

```bash
curl -LO https://github.com/kiln-vm/kiln/releases/download/v0.11.1/kiln-v0.11.1-linux-x86_64.tar.gz
curl -LO https://github.com/kiln-vm/kiln/releases/download/v0.11.1/SHA256SUMS.txt
sha256sum -c SHA256SUMS.txt
tar -xzf kiln-v0.11.1-linux-x86_64.tar.gz
cd kiln-v0.11.1-linux-x86_64
sudo install -Dm755 -t /usr/bin kilnd kiln
```

然后在同一个目录里[设置系统服务](#设置系统服务)。

### Arch Linux

[`packaging/arch/PKGBUILD`](packaging/arch/PKGBUILD) 从发布标签构建，在 `check()` 里跑全部测试，并安装可执行文件、
systemd 单元、显卡切换脚本、sysusers 配置和 `/usr/lib/kiln/plugins`：

```bash
cd packaging/arch && makepkg -si
```

### 从源码构建

```bash
git clone --branch v0.11.1 https://github.com/kiln-vm/kiln.git
cd kiln
cargo build --release --locked -p kilnd -p kiln-cli
sudo install -Dm755 -t /usr/bin target/release/kilnd target/release/kiln
```

### 设置系统服务

在解压出的目录或源码目录里执行：

```bash
sudo install -Dm644 packaging/sysusers.d/kiln.conf /usr/lib/sysusers.d/kiln.conf
sudo systemd-sysusers /usr/lib/sysusers.d/kiln.conf      # 组 kiln，用户 kiln-qemu 和 kiln-plugin
sudo install -Dm644 -t /usr/lib/systemd/system packaging/systemd/kilnd.socket packaging/systemd/kilnd.service
sudo install -Dm755 -t /usr/bin packaging/gpu-handoff/kiln-gpu-handoff                          # 可选：显卡切换
sudo install -Dm644 -t /usr/lib/systemd/system packaging/gpu-handoff/kiln-gpu-handoff.service   # 可选：显卡切换
sudo install -dm755 /usr/lib/kiln/plugins
sudo systemctl daemon-reload
```

选择 kilnd 的启动方式：

| 方式 | 命令 |
| :--- | :--- |
| 开机启动（`autostart` 需要它） | `sudo systemctl enable --now kilnd.service` |
| 收到第一个请求时才启动 | `sudo systemctl enable --now kilnd.socket`（不启用 `kilnd.service`） |

只把可信的管理员加入 `kiln` 组（该组等同于 root），重新登录后检查连接：

```bash
sudo usermod -aG kiln "$USER"
kiln status
```

### 推荐配套组件

在 Kiln 旁边装上 kiln-vm 的 QEMU 和固件，再让 `host.toml` 指向这个 QEMU：

1. [kiln-qemu](https://github.com/kiln-vm/kiln-qemu/blob/main/README.zh-CN.md#安装)：把发行版的二进制装到 `/opt/kiln-qemu/bin/qemu-system-x86_64`。
2. [kiln-ovmf](https://github.com/kiln-vm/kiln-ovmf/blob/main/README.zh-CN.md#安装)：`sudo ./scripts/install.sh` 把固件和 QEMU 固件描述文件装到 `/etc/qemu/`，Kiln 通过描述文件自动选用。
3. 在 `/etc/kiln/host.toml` 里为所有虚拟机指定 QEMU：

   ```toml
   schema = 1

   [qemu]
   binary = "/opt/kiln-qemu/bin/qemu-system-x86_64"
   ```

4. 需要一致的 OEM 身份时，安装 [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile/blob/main/README.zh-CN.md#安装)，并在虚拟机配置里启用。

之后用 `kiln host qemu` 检查这个默认 QEMU 是否可用。

## 快速开始

<a id="开发运行无需-root"></a>

### 无需 root 的开发守护进程

不安装任何东西也能试计划引擎。开发用的 kilnd 以当前用户运行，使用自己的目录，不会接管系统服务的虚拟机。
宿主机改动（VFIO、中断、调频、隔离）需要 root，这里不可用。

```bash
cargo build --locked -p kilnd -p kiln-cli

dev_dir=$(mktemp -d /tmp/kiln-dev.XXXXXXXX)
./target/debug/kilnd --socket "$dev_dir/kilnd.sock" --socket-mode 600 \
  --config-dir "$dev_dir/etc" --state-dir "$dev_dir/state" \
  --run-dir "$dev_dir/run" --audit-log "$dev_dir/audit.log" \
  --plugins-dir "$dev_dir/plugins"
```

在第二个终端保存一台无磁盘虚拟机并预览计划（`KILN_SOCKET` 换成上面的路径）：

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

在支持 KVM 的机器上会看到 `stored demo` 和 `plan for demo: ok`，不会启动客户机。

### 在已安装的宿主机上建第一台虚拟机

```bash
kiln disk create debian --size 32G        # /var/lib/kiln/disks/debian.qcow2
$EDITOR debian.toml                        # 写法见下文「配置」
kiln vm apply debian.toml                  # 校验，补写 id 和身份种子
kiln plan debian                           # 启动前先看计划
kiln vm start debian
kiln vm vnc debian                         # VNC 客户端连 127.0.0.1:5900
kiln vm shutdown debian
```

## 使用

| 任务 | 命令 |
| :--- | :--- |
| 查看宿主机 | `kiln host`、`kiln host status`、`kiln host advice`、`kiln host cpus`、`kiln host changes` |
| 预览改动 | `kiln plan <虚拟机> --edit '<行内 [[qemu.arg]]>'`、`kiln plan --file new.toml`、`kiln plan <虚拟机> --argv` |
| 带参数启动 | `kiln vm start <虚拟机> --with <参数组>`：带上配置里 `with` 相同的几条 `[[qemu.arg]]` |
| 安全编辑 | `kiln vm edit <虚拟机>`（在 `$VISUAL`/`$EDITOR` 中编辑，按 revision 校验）、`kiln vm history list <虚拟机>`、`kiln vm history revert <虚拟机> <id>` |
| 换客户机的电脑品牌和序列号 | `kiln vm identity list <虚拟机>`、`kiln vm identity create <虚拟机> --brand <品牌>`、`kiln vm identity use <虚拟机> <序号>` |
| 运行中调优 | `kiln vm adjust <虚拟机> --pin 8-15 --nice -10 --performance on`，加 `--save` 保留 |
| 插拔 USB | `kiln usb attach <虚拟机> 258a:01b6`、`kiln usb attach <虚拟机> --bus 3 --addr 4`、`kiln usb list <虚拟机>`、`kiln usb detach <虚拟机> <id>` |
| 快照 | `kiln vm snapshot create <虚拟机> --label before-update`、`kiln vm snapshot revert <虚拟机> <id>` |
| 排查问题 | `kiln vm status <虚拟机>`（含 `last_exit`）、`kiln vm logs <虚拟机> latest`、`kiln log --vm <虚拟机>`、`kiln audit`、`kiln stats --all`、`kiln events` |
| 测延迟 | `kiln bench --cpus 4-7 --seconds 30` |
| 直接调 API | `curl --unix-socket /run/kiln/kilnd.sock http://kilnd/v1/health`（接口定义见 [`api/openapi.json`](api/openapi.json)） |

## 配置

一个虚拟机文件，关键处写出了默认值：

```toml
schema = 2
name = "win11"                  # 也是文件名：/etc/kiln/vms/win11.toml

[guest]
os = "windows"                  # windows | linux | other：决定总线、网卡、显卡、TPM、Hyper-V 的默认值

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

[[pci]]                         # 同一 IOMMU 组的功能全部列出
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

| 节 | 主要字段（默认值） |
| :--- | :--- |
| `[lifecycle]` | `autostart`（false）、`autostart_order`（0）、`autostart_delay`（"0s"）、`on_crash`（"stop"）、`restart_limit`（"3/10m"）、`services` |
| `[guest]` | `os`（"other"） |
| `[cpu]` | `cores`、`threads`（1）、`sockets`（1）、`model`（"host"）、`pin`（"exclusive"）、`emulator_cpus`、`iothread_cpus`、`cache`（"auto"）、`isolate_host`、`migrate_irqs`、`performance`、`vcpu_nice`、`guest_pm` |
| `[memory]` | `size`、`prealloc`（false）、`hugepages`（false，2M 大页） |
| `[firmware]` | `type`（"uefi"）、`secure_boot`（"auto"）、`code`、`vars_template` |
| `[tpm]` · `[hyperv]` | `enable`（"auto"：Windows 开）；`[hyperv] exclude` |
| `[clock]` | `source`、`invtsc`、`tsc_frequency`、`hpet`、`rtc_base`、`rtc_timezone`、`rtc_driftfix`、`pit_lost_ticks`、`kvmclock`（都默认 "auto"） |
| `[[disk]]` | `path`、`format`、`bus`、`cache`（"none"）、`aio`（"io_uring"）、`discard`（true）、`iothread`（"auto"）、`media`、`boot`、`serial`、`readonly` |
| `[[network]]` | `mode`（user · bridge · tap）、`model`、`forward`、`bridge`、`mac`、`enable` |
| `[[pci]]` · `[[usb]]` | `address`、`rom`、`force`；`vendor`、`product`、`port`、`optional` |
| `[display]` · `[controllers]` | `type`（"vnc"，走 Unix socket · "none"）、`vga`、`resolution`、`tablet`（true）、`input`（false）；`usb`（true） |
| `[kvm]` | `halt_poll_ns` |
| `[identity]` | `seed`（保存时写入）、`uuid`、`serial`、`board_serial`、`brand`（由插件提供） |
| `[[plugin]]` · `[qemu]` · `[[qemu.arg]]` | 插件 `name` + `config`；`binary`、`machine`、`extra_args`；按 ID 修改参数，`with` 归入参数组 |
| `[[acpi_table]]` | `file`：额外的已编译 ACPI 表 |

`/etc/kiln/host.toml`（可选，文件变化后自动重新读取）：

| 键 | 默认值 | 含义 |
| :--- | :--- | :--- |
| `cpu.reserved` | `"auto"` | 永远不分给 vCPU 的宿主机 CPU；`auto` = 每个 L3 域编号最小的核 |
| `shutdown.timeout` | `"2m"` | 宿主机关机时等客户机自己关机的时间（最多 9 分钟） |
| `qemu.binary` | kilnd 的 `--qemu` | 没有自己指定 QEMU 的虚拟机用哪个 |
| `qemu.sandbox` | `true` | QEMU 的 seccomp 沙箱；只在需要启动其他程序的功能时关闭 |

未知字段一律报错，不会被忽略。旧的格式版本在读取时自动迁移，注释保留。所有字段、默认值和规则的完整说明见
[docs/CONFIG.md](docs/CONFIG.md)。

## 命令参考

所有命令都接受 `--socket <路径>`（环境变量 `KILN_SOCKET`，默认 `/run/kiln/kilnd.sock`）和 `--json`。

| 命令 | 作用 |
| :--- | :--- |
| `kiln status` · `version` · `whoami` | 守护进程状态和版本，以及守护进程按什么放行你 |
| `kiln plan <虚拟机>` · `--file <toml>` | 启动计划；`--argv`、`--with <参数组>`（可重复）、`--edit <toml>`（可重复）、`--skip-plugin <名称>`（可重复）；有错误时退出码为 2 |
| `kiln host` | 探测到的宿主机：CPU、L3 域、KVM、IOMMU、PCI、USB、网桥、固件 |
| `kiln host advice` · `status` · `cpus` · `changes` | 内核与 BIOS 建议、实时状态、CPU 占用、生效中的宿主机改动（回滚日志） |
| `kiln host qemu [<程序>]` · `host config show\|apply\|edit` | 检查 QEMU 程序；查看或修改 `host.toml` |
| `kiln vm list` · `show` · `apply <文件>` · `edit` · `delete` | 已保存的配置；`delete` 保留历史、磁盘和固件状态 |
| `kiln vm history list\|show\|revert <虚拟机> [<id>]` | 配置的历史版本 |
| `kiln vm identity list\|show\|create\|use <虚拟机> [<序号>] [--brand <品牌>]` | 客户机看到的是哪台电脑：列出用过的、新建、换回 |
| `kiln vm start <虚拟机>` | 生成计划并启动；`--with <参数组>`、`--edit`、`--skip-plugin` 只对这次启动生效 |
| `kiln vm shutdown <虚拟机> [--timeout <秒>]` · `stop` · `reset` · `pause` · `resume` | 电源操作（`shutdown` 按电源键，超时后强制停止） |
| `kiln vm status [<虚拟机>]` | 状态、PID、运行时长、CPU、上次退出原因 |
| `kiln vm adjust <虚拟机>` | `--pin`、`--emulator-cpus`、`--iothread-cpus`、`--nice`、`--isolate-host`、`--migrate-irqs`、`--performance`、`--halt-poll-ns`、`--save` |
| `kiln vm snapshot list\|create\|revert\|delete <虚拟机> [<id>] [--label <名称>]` | 磁盘和固件状态的关机快照 |
| `kiln vm logs <虚拟机> [<运行>\|latest] [--process <进程>]` | 最近十次运行的 QEMU 和辅助进程日志 |
| `kiln vm vnc <虚拟机> [--control] [--listen <地址>] [--once]` | 把远程画面桥接到本地 TCP 端口（默认 `127.0.0.1:5900`） |
| `kiln disk list [<路径>]` · `disk create <名称\|路径> --size <大小>` | 默认磁盘目录和剩余空间；新建 qcow2 镜像 |
| `kiln usb list\|attach\|detach <虚拟机> …` | 运行中虚拟机的 USB 设备，只对这次运行生效 |
| `kiln events` · `log [--vm] [--limit]` · `audit [--vm] [--limit]` · `stats [--all]` | 状态变化、事件日志、审计日志、监控采样 |
| `kiln bench [--cpus] [--seconds] [--interval-us] [--priority]` | 每个宿主机核的定时器延迟（默认：空闲核、10 秒、1000 µs、SCHED_FIFO 80） |
| `kiln plugin list` · `install <目录>` · `test <目录> [--fixture] [--bless]` · `input <目录> --fixture <用例>` | 直接操作插件目录，不经过 kilnd；`--plugins-dir`（环境变量 `KILN_PLUGINS_DIR`） |

`kilnd` 的选项（systemd 服务下都有默认值）：

| 选项 | 默认值 |
| :--- | :--- |
| `--socket`（`KILN_SOCKET`）· `--socket-group` · `--socket-mode` · `--allow-uid` | `/run/kiln/kilnd.sock` · `kiln` · `660` · 无 |
| `--config-dir`（`KILN_CONFIG_DIR`）· `--plugins-dir`（`KILN_PLUGINS_DIR`） | `/etc/kiln` · `/usr/lib/kiln/plugins` |
| `--state-dir` · `--run-dir` · `--audit-log` | `/var/lib/kiln` · `/run/kiln` · `/var/log/kiln/audit.log`（留空：只写 journal） |
| `--qemu`（`KILN_QEMU`）· `--swtpm` · `--qemu-img` | `/usr/bin/qemu-system-x86_64` · `/usr/bin/swtpm` · `/usr/bin/qemu-img` |
| `--qemu-user` · `--plugin-user` | `kiln-qemu` · `kiln-plugin` |
| `kilnd openapi` | 打印 OpenAPI 文档后退出 |

HTTP API（路径以及 `vm_lost`、`cpu_clash`、`restart_needed` 等错误码）见 [docs/PROJECT_SPEC.md](docs/PROJECT_SPEC.md#7-api)
和 [`api/openapi.json`](api/openapi.json)。

## 生态

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/ecosystem-zh-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/ecosystem-zh-light.svg">
  <img alt="Kiln 生态：kiln-hardware-profile、kiln、kiln-qemu、kiln-ovmf 与 kiln-vm-check" src="docs/images/ecosystem-zh-light.svg" width="100%">
</picture>

| 仓库 | 作用 | 最新版本 | 语言 |
| :--- | :--- | :--- | :--- |
| [kiln](https://github.com/kiln-vm/kiln) | 编排器：`kilnd` 守护进程 + `kiln` 命令行 | v0.11.1 | Rust |
| [kiln-qemu](https://github.com/kiln-vm/kiln-qemu) | QEMU 11.1.4 + 按类别划分的补丁 | v1.2.2 | C |
| [kiln-ovmf](https://github.com/kiln-vm/kiln-ovmf) | 动态 OEM UEFI 固件（edk2-stable202611） | v1.1.1 | EDK II / Python |
| [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile) | 计划 v2 插件：一致的 OEM 硬件身份 | v1.5.0 | Python |
| [kiln-vm-check](https://github.com/kiln-vm/kiln-vm-check) | Windows 客户机身份与一致性检查工具 | v1.2.0 | Go |

推荐让 Kiln 搭配 kiln-qemu 和 kiln-ovmf 使用；客户机需要一致的 OEM 身份时再加上 kiln-hardware-profile（见[推荐配套组件](#推荐配套组件)）。Kiln 也能用原版 QEMU 和 OVMF 运行。

## 文档

| 文档 | 内容 |
| :--- | :--- |
| [docs/INDEX.md](docs/INDEX.md) | 按任务查找的导航和问题排查入口 |
| [docs/CONFIG.md](docs/CONFIG.md) | 虚拟机和宿主机的所有字段、默认值、CPU 方式、时钟、USB、btrfs 注意事项 |
| [docs/PROJECT_SPEC.md](docs/PROJECT_SPEC.md) | kilnd、命令行和 API 的现行行为；文件位置；测试 |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 进程、信任边界、crate 依赖、启动数据流 |
| [docs/PLUGINS.md](docs/PLUGINS.md) | 插件协议 v2、沙箱、规则、测试、完整示例源码 |
| [docs/GPU_HANDOFF.md](docs/GPU_HANDOFF.md) | 不注销桌面，把显卡交给虚拟机 |
| [docs/HOST_TSC.md](docs/HOST_TSC.md) | 排查宿主机 TSC 不同步 |
| [docs/ROADMAP.md](docs/ROADMAP.md) · [docs/CHANGELOG.md](docs/CHANGELOG.md) | 当前进度、待验收项、版本历史 |
| [docs/REDESIGN.md](docs/REDESIGN.md) · [docs/MILESTONES.md](docs/MILESTONES.md) | 设计取舍和历史测试记录 |

## 开发

### 检查

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo xtask codegen --check
```

修改 API 类型、计划格式或插件协议后，运行 `cargo xtask codegen` 重新生成 `api/openapi.json`、插件 v2 JSON Schema
和示例插件的输入输出；生成文件过期时 CI 会失败。CI 还会用 Rust 1.88 检查能否编译。

| 环境变量 | 作用 |
| :--- | :--- |
| `KILN_REQUIRE_EXAMPLES=1` | 缺少示例插件需要的 python3、jq 或 go 时失败而不是跳过 |
| `KILN_REQUIRE_QEMU=1` · `KILN_REQUIRE_KVM=1` | 没有 QEMU/swtpm 或 `/dev/kvm` 时失败而不是跳过 |
| `KILN_TEST_IMAGE=<qcow2>` | 在测试中启动真实的 Linux 客户机（[要求](crates/kilnd/tests/guest.rs)） |
| `INSTA_UPDATE=always` | 看过差异后接受变化的计划快照（`cargo test -p kiln-plan`） |

## 目录结构

```text
kiln/
├── crates/
│   ├── kilnd/           # 守护进程：API、启动编排、进程监管、生命周期、审计
│   ├── kiln-cli/        # `kiln` 可执行文件
│   ├── kiln-client/     # 走 Unix socket 的 HTTP 客户端
│   ├── kiln-api/        # 线上数据类型、OpenAPI
│   ├── kiln-spec/       # TOML 配置、校验、迁移
│   ├── kiln-hostinfo/   # 只读宿主机探测
│   ├── kiln-plan/       # 纯函数计划引擎和插件规则
│   ├── kiln-plugin/     # 插件沙箱、安装、测试用例
│   ├── kiln-exec/       # 宿主机改动和回滚日志
│   ├── kiln-qmp/        # QMP 客户端
│   ├── kiln-gateway/    # HTTP 网关
│   └── xtask/           # cargo xtask codegen
├── api/                 # 生成的 OpenAPI 和插件 v2 Schema
├── plugins/             # asset-tag 及示例插件（Rust、Go、jq）
├── packaging/           # systemd 单元、sysusers.d、显卡切换服务、Arch PKGBUILD
├── docs/                # 文档和 README 图片
└── web/                 # 网页界面
```

## 许可证

Kiln 采用 [Apache License 2.0](LICENSE) 许可证。
