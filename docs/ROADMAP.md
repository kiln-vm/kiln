# Kiln 项目规划

本文档记录 Kiln 的设计原则、里程碑与待决事项。已经实现的内容以 [PROJECT_SPEC.md](PROJECT_SPEC.md) 为准，系统设计见 [ARCHITECTURE.md](ARCHITECTURE.md)。

---

## 1. 设计原则

- **不用 libvirt**：直接通过 QMP 驱动 qemu-next。
- **客户机零侵入**：所有功能只在宿主机侧完成，不在客户机里安装、下载任何东西。需要客户机配合的功能（SSH 终端、客户机代理、Looking Glass 等）一律可选、默认关闭。
- **权限分离**：只有 `kilnd` 是 root 且不联网；网关和命令行都是普通用户进程。
- **配置 → 计划 → 应用**：
  - 启动前由纯函数把虚拟机配置（TOML）算成执行计划，包括 QEMU 参数和每一项宿主机改动；
  - 计划可以预览，并用快照测试固定下来；
  - 应用时每一项宿主机改动都写入回滚日志，虚拟机退出、启动失败或守护进程重启后，按逆序自动还原。
- **硬件身份即隐私**：每台虚拟机的序列号、UUID、MAC、磁盘 ID 独立随机生成、互不重复，默认不克隆宿主机。
- **扩展点**：生成的计划可以交给隔离的独立进程插件处理（整份计划进、整份计划出），kilnd 比对差异、逐项标注来源，并按默认安全规则检查。插件开发说明见 [PLUGINS.md](PLUGINS.md)。Kiln 本身不内置隐藏虚拟化特征的功能。
- **前后端契约**：前端 TypeScript 类型由 `api/openapi.json` 生成（`cargo xtask codegen`）。

## 2. 里程碑

| 里程碑 | 状态 | 内容 | 验收标准 |
| :--- | :--- | :--- | :--- |
| **M0 骨架** | ✅ v0.0.1 | 守护进程 / 网关 / 命令行、socket 与令牌认证、OpenAPI、CI；依赖统一管理、xtask、格式规范 | — |
| **M1 配置与计划引擎（纯计算）** | ✅ v0.1.0 | TOML 配置结构、字段级校验、版本迁移；只读宿主机探测；计划引擎；硬件身份随机生成（配置里存种子）；计划插件扩展点；`kiln plan <vm>` | 多组配置的快照测试；输出与现有 Win11 虚拟机的实际参数基本一致 |
| **M2 QEMU 生命周期与 QMP** | ✅ v0.2.0 | 异步 QMP；用 `pre_exec` 启动；`-S` 暂停启动并取得 vCPU 线程 ID；swtpm 与 OVMF；状态机；电源操作；USB 热插拔；kilnd 重启后接管；SSE 事件推送；宿主机统一分配 CPU（`host.toml`）；`[clock]` 与 Hyper-V 关闭时的时钟规则；`iothread_cpus` | Linux 虚拟机能完整开关机；kilnd 被杀后重启能接管 |
| **M3 宿主机改动执行与回滚** | ✅ v0.2.1（v0.2.0 含第 1–7 步，v0.2.1 完成真机验收） | VFIO 绑定；cgroup（通过 zbus 调 systemd scope）；中断迁移；调频；`halt_poll_ns`；拒绝高危设备直通；回滚日志放在 `/var/lib/kiln/journal/`，各种退出路径都按倒序还原；多台虚拟机的冲突检测；绑核与优先级；运行中调整（「应用」/「应用并保存」）；内核参数和 BIOS 的检测与建议值 | 直通 RTX 4060 的 Win11 能开机；故障注入测试证明能完全还原 |
| **M4 前端与远程画面** | 计划中 | Svelte 5，按设计稿实现；深浅色自适应；WebSocket 转发 + noVNC；实时监控（vCPU 占用率、steal、VM exit 及提示）；拓扑图与拖动绑核；快照与配置历史 | 可以完全替代旧版 vm-studio |
| **M5 安全加固** | 计划中 | systemd 沙箱；seccomp；QEMU 以非 root 运行；审计日志；PKGBUILD；`kiln bench`（宿主机侧的定时器与中断延迟） | — |

## 3. 目标工程结构

按领域拆分 crate：`kiln-spec`、`kiln-hostinfo`、`kiln-plan` 已在 M1 建立，`kiln-plugin` 在 M1 之后的插件重做中建立，`kiln-qmp`（M2）和 `kiln-exec`（M3）待建，`kilnd` 只负责组装。crate 职责、依赖方向和启动数据流见 [ARCHITECTURE.md](ARCHITECTURE.md)。

**M1 验收结果**：
- **快照测试**：三组配置和宿主机组合的计划快照已固定。
- **与旧版对照**：Win11 计划与旧版 vm-studio 最后一次实际启动参数的对照测试通过。一致的部分：
  - 拓扑 16 vCPU，绑在 CCD0，其余线程放在 CCD1；
  - 内存预分配、固件、NVMe 与缓存模式、显卡直通的多功能布局、SSH 转发、TPM；
  - 宿主机隔离与中断迁移。

  有意不同的部分：
  - **新增 Hyper-V 优化**：旧版因为隐藏 hypervisor 位，实际没有启用 Hyper-V 优化，Kiln 启用了推荐的一组；
  - **不内置的部分**：隐藏虚拟化特征、仿冒厂商型号、伪装设备 ID、假电池 ACPI 表、USB 鼠标输入注入，Kiln 都不内置，需要时可以用插件实现。

**插件机制重做（v0.1.1）**：按确认的设计替换 v0.1.0 的插件协议。
- **协议**：插件交回整份计划，由 kilnd 比对差异、标注来源。
- **打包**：插件是带 `plugin.toml` 清单的目录，可以附带 `assets/` 资源文件。
- **隔离**：以专用用户运行，没有网络。
- **命令**：新增 `kiln plugin install` / `kiln plugin test`。
- **示例与测试**：示例插件 `plugins/asset-tag`，以及 Rust、Go、shell + jq 的最小插件 `plugins/examples/`，都随 CI 测试。
- **开发规范**：`docs/PLUGINS.md` 写成完整的插件开发规范，包括真实的输入输出示例、操作配方、开发流程、约定和常见错误。
- **协议 schema**：由代码生成。
- **真实 QEMU 验证**：生成的参数在 QEMU 11.1.4 和 qemu-next 上能正常启动到暂停状态。含 PCI 直通的计划需要 root，留到 M3 验收。

**M2 设计与分步（已完成）**：

| 步骤 | 内容 | 状态 |
| :--- | :--- | :--- |
| 1 `kiln-qmp` | 异步 QMP 客户端：握手、按 ID 对应请求和回复、事件流、连接断开时所有等待中的请求立即失败；常用命令的类型化封装（状态、vCPU 线程、继续、暂停、关机、重置、退出、设备增删） | ✅ 完成 |
| 2 启动 | 按计划的 `prepare` 建目录和复制 UEFI 变量文件；启动 `helpers`（swtpm）并等到 socket 就绪；用 `pre_exec` 让 QEMU 进入新会话（kilnd 重启或退出时虚拟机不受影响；kilnd 打开的文件都带 close-on-exec，不会传给 QEMU），`-S` 暂停；连上 QMP，取得 vCPU 线程 ID，按 `placement` 绑核，再 `cont` | ✅ 完成 |
| 3 状态机与电源操作 | 状态：已停止、启动中、运行、暂停、关机中、退出中；操作：启动、关机（ACPI，超时后强制）、强制停止、重置、暂停、继续；QEMU 退出后回收它和辅助进程（swtpm 随 QEMU 一起退出），状态变化可订阅 | ✅ 完成（真实 Debian 13 客户机约 20 秒开机，按电源键后约 2.5 秒关机） |
| 4 宿主机统一分配 CPU | `/etc/kiln/host.toml`（`[cpu] reserved = "auto"`）；`pin` 改为 `exclusive`（默认）/ `shared` / `none` / 核列表，配置格式升版本，旧的 `auto` 迁移成 `exclusive`；kilnd 启动时从空闲核里分配，结果只存在运行状态里；手写核列表也检查冲突（§5.4）。已确认：共享 = 在共享池里浮动；独占虚拟机的 QEMU 其他线程放在保留的核上；核不够时拒绝启动 | ✅ 完成 |
| 5 时钟 | `[clock]` 一节；Hyper-V 关闭时的时钟规则和警告（§5.4）；宿主机 TSC 不稳定时 `invtsc` 默认不开 | ✅ 完成 |
| 6 `iothread_cpus` | 磁盘 IO 线程与它们的位置。已确认：每个 virtio 磁盘默认一个 IO 线程（`disk.iothread`）；默认和 QEMU 其他线程在一起，`cpu.iothread_cpus` 可改写 | ✅ 完成 |
| 7 接管 | 每台运行中的虚拟机在运行目录记录 PID、进程启动时间和计划摘要；kilnd 重启后核对进程仍是同一个 QEMU，重新连上 QMP；用 pidfd 等待不是自己子进程的 QEMU 退出；`kilnd.service` 改为 `KillMode=process`，重启 kilnd 不会杀掉虚拟机。已确认：宿主机关机时先正常关客户机，最多等 `host.toml` 的 `[shutdown] timeout`（默认 2 分钟），超时强制关闭 | ✅ 完成 |
| 8 USB 热插拔 | 按宿主机 USB 设备（总线和地址，或厂商和产品 ID）用 `device_add usb-host` 接入，`device_del` 移除。已确认：每台虚拟机默认带 USB 控制器，`[controllers] usb = false` 可去掉（开关的位置按格式规范「按领域分节」定为 `[controllers]`，因为 `[[usb]]` 已是设备列表） | ✅ 完成 |
| 9 API 与命令行 | `POST /v1/vms/{name}/start` 等操作接口；`GET /v1/events` 用 SSE 推送状态变化；`kiln vm start/stop/shutdown/reset/pause/resume/status`、`kiln usb attach/detach`、`kiln events`。按已确认的决定，启动时在那一刻重新分配 CPU，被抢先占用时自动重新生成计划；`shutdown` 不写超时时用 `host.toml` 的 `[shutdown] timeout`，和宿主机关机时的规则一致 | ✅ 完成 |
| 10 验收 | 真实 Linux 虚拟机完整开关机；kilnd 被杀后重启能接管并正常关机 | ✅ 完成（2026-12-17：真实 kilnd 和 `kiln` 命令行启动 Debian 13，约 90 毫秒返回，vCPU 绑在 CPU 4、12，其他线程在 0-1；`kill -9` kilnd 后 QEMU 继续运行，新 kilnd 接管，`kiln vm shutdown` 2 秒内正常关机，运行记录清除。另有自动测试：真实 kilnd 进程被杀后重启接管） |

- **宿主机改动**：M2 开发时不执行宿主机改动，计划里有宿主机改动的虚拟机拒绝启动；M3 第 5 步取消了这条限制。
- **第 4、5 步的决定**（2026-12-17 已确认）：
  - **这台电脑的 CPU 保留**：`host.toml` 写 `reserved = "16-31"`，整个 CCD1 留给宿主机和 QEMU 的其他线程，和旧版 vm-studio 一样；Win11 独占 CCD0。代价：Win11 运行时，其他独占或共享虚拟机没有核可用。M3 在这台电脑上安装时写入（写入前先确认）。
  - **`pin = "auto"`**：按格式规范，显式写 `"auto"` 和不写一样，等同默认的 `exclusive`（2026-12-17 改：原先决定 schema 2 报错）；schema 1 文件读取时仍自动改写成 `exclusive`。
  - **启动冲突**：计划在别的虚拟机启动前算好、分到了同一批核时，kilnd 在启动那一刻按当时的占用重新分配（`exclusive`、`shared`）；手写的 CPU 列表冲突仍然拒绝启动。已在第 9 步实现（`POST /v1/vms/{name}/start` 最多重新生成 3 次计划）。
  - **宿主机 TSC 不稳定时**（这台电脑的 BIOS 开机时让 CPU 0 的 TSC 落后其他核几秒，内核停用 TSC，改用 HPET；已用 tscsync 修好，见 [HOST_TSC.md](HOST_TSC.md)）：`invtsc = "auto"` 时不给客户机开，并在计划里说明；客户机必须用 TSC 计时时（`clock.source = "tsc"`）仍然打开，并给警告。已在第 5 步实现。
**M3 设计与分步（进行中）**：所有宿主机改动先在假的 sysfs 目录树和用户级 systemd 上实现和测试；在这台电脑上真正执行之前先确认。

| 步骤 | 内容 | 状态 |
| :--- | :--- | :--- |
| 1 `kiln-exec` 与回滚日志 | 每项改动先读当前值、写进回滚日志（`/var/lib/kiln/journal/<虚拟机>.json`，先落盘再修改），再修改；还原时逆序，只还原仍是自己设的值（被别人改过就留下并警告）；日志带开机 ID，重启过的宿主机不还原已失效的项。先做 KVM 参数、调频、中断迁移。故障注入测试：在任一步失败或进程中途被杀，之后都能还原到原样 | ✅ 完成（每个写入位置分别注入失败和中途被杀，还原后假目录树逐字节相同） |
| 2 VFIO 与高危设备 | 设备从原驱动换到 vfio-pci（`driver_override`），停止时换回原驱动（原来没有驱动就恢复成没有驱动）；需要时加载 vfio-pci 模块。探测宿主机正在用的设备：正在显示的显卡、已挂载文件系统所在的存储控制器、默认路由所在的网卡；直通它们报错，`[[pci]] force = true` 时改为警告；宿主机进程打开着设备（如显示服务开着显卡）时拒绝解绑 | ✅ 完成（这台电脑探测结果：NVMe、Wi-Fi 网卡、AMD 核显被标出，RTX 4060 没有） |
| 3 cgroup | QEMU 放进 `machine.slice` 下的 `kiln-<虚拟机>.scope`（经 D-Bus 调 systemd）；`isolate_host` 用运行时的 `AllowedCPUs` 限制 `init.scope`、`system.slice`、`user.slice`，停止时还原 | ✅ 完成（用户级 systemd 上实测建 scope、设和取消 `AllowedCPUs`） |
| 4 多台虚拟机 | 全局改动合并：宿主机可用核 = 在线核 − 所有开了隔离的虚拟机占用的核，随启停重新计算；`halt_poll_ns` 这类单值参数值相同就共用，最后一台停止时还原，值不同时后启动的拒绝启动 | ✅ 完成（计划里的 `halt_poll_ns` 改为宿主机已是该值时也列出，好让同时运行的虚拟机共用） |
| 5 接入启动与停止 | 启动前执行、失败或退出时还原；kilnd 重启后接管的虚拟机保留其改动，没在运行的按日志还原；取消 M2「有宿主机改动就拒绝启动」 | ✅ 完成（真实 QEMU + 假宿主机目录树：两台虚拟机共用和冲突、中途重启 kilnd、启动失败全部还原） |
| 6 运行中调整 | 「应用」只对这次运行生效；「应用并保存」同时用 `toml_edit` 写回配置并保留注释 | ✅ 完成（`POST /v1/vms/{name}/adjust`、`kiln vm adjust`；按改动后的配置重新生成计划，其余有不同就拒绝；`exclusive` 保留现在的核；调频改为多台虚拟机共用的改动） |
| 7 内核参数与 BIOS 检测 | 只检测并给建议值，不改启动配置：`isolcpus`、`nohz_full`、`rcu_nocbs`、IOMMU、SMT 等 | ✅ 完成（`GET /v1/host/advice`、`kiln host --advice`；另外检查硬件虚拟化是否打开、TSC 是否稳定；在这台电脑上的结果和实际一致） |
| 8 验收 | 在这台电脑上：写入 `host.toml`；直通 RTX 4060 的 Win11 开机；故障注入证明完全还原（每一项真实改动执行前先确认） | ✅ 2026-12-17 完成（root kilnd，`reserved = "16-31"`，Win11 用原盘上的临时覆盖层）。故障注入：坏磁盘启动失败后宿主机与原始状态一致；Win11 开机，4060 外接屏出画面（笔记本独显需要电池 ACPI 表，为此新增 `[[acpi_table]]`）；运行中调整调频和优先级；`kill -9` kilnd 两次都接管成功、改动保留；正常关机后还原。验收中发现并修复：vfio 附带模块没卸、接管后调整被误判要重启、运行期间新建的中断没还原。遗留的 TSC 问题已在验收后解决（2026-12-18）：这台电脑的 BIOS 开机时让 CPU 0 的 TSC 落后其他核几秒，内核停用 TSC，客户机用不了快速时钟，游戏只有约 100 帧；更新 BIOS 无效，客户机改用 TSC 计时也无效；用 tscsync 在开机时对齐后宿主机保留 TSC，Win11 用默认配置打游戏时退出从每秒约 80 万次降到约 4 万次，帧率 600 以上。过程见 [HOST_TSC.md](HOST_TSC.md) §4。IRQ 104 的亲和性已由 root 改回 `0-31` |

- **配置格式修正**（2026-12-17 已确认，并进 schema 2 的迁移，只升一次版本）：
  - `firmware.secure_boot`、`tpm.enable`、`hyperv.enable` 改为 `"on"`/`"off"`/`"auto"`；
  - 去掉 `[tuning]` 这个总节：`isolate_host`、`migrate_irqs`、`performance`（原 `cpu_performance`）、`vcpu_nice`、`guest_pm`（原 `cpu_pm`）放进 `[cpu]`，`halt_poll_ns` 放进新的 `[kvm]`；
  - 以后的开关一律用 `enable`（不用 `enabled`）。
- **控制台（以后做）**：`[console]` 一节，所有客户机默认关（客户机零侵入）。打开时由用户选 serial 和/或 ssh：serial 给客户机加一个虚拟串口（下次开机生效；Windows 拿掉后会留下一个隐藏的旧设备项）；ssh 只连客户机里本来就在运行的 sshd。
- **拆大文件**（2026-12-17 已确认）：`kiln-plan/src/build.rs` 和 `kilnd/src/machines.rs` 按职责拆成子模块，只搬代码，不改行为，测试不变。✅ 已完成：`build/` 下按配置分节分为 args、checks、identity、machine、firmware、disks、network、devices、host_changes；`machines/` 下分为 machine（电源操作）、launch（启动）、process（进程）、placement（绑核）、recover（接管）、usb。
- **M3 的决定**（2026-12-17 已确认）：
  - **多台虚拟机的全局改动**：合并；单值参数值不同时，后启动的虚拟机拒绝启动。
  - **VFIO**：启动时绑定，停止时还原。
  - **IOMMU 组不完整**：报错并列出缺的设备，不自动多绑。
  - **运行中调整**（第 6 步）：可调 vCPU 绑核位置、`emulator_cpus`、`iothread_cpus`、`vcpu_nice`，以及 `isolate_host`、`migrate_irqs`、`performance`、`halt_poll_ns`；CPU 数、内存、设备要重启，不在内。「应用并保存」改了 vCPU 位置时，配置里的 `pin` 写成这个 CPU 列表。
  - **内核参数建议**（第 7 步）：只建议 `nohz_full` 和 `rcu_nocbs`（作用在宿主机保留核以外的核）；`isolcpus` 会让这些核不再自动均衡负载，`shared` 虚拟机会挤在一个核上，只在说明里提到。
  - **高危设备**（宿主机正在用的显示设备、已挂载文件系统所在的存储控制器、默认路由所在的网卡）：报错；在这条 `[[pci]]` 写 `force = true` 后改为警告并允许直通。

- **运行身份**：M2 中 QEMU 与 kilnd 同一用户运行（正式安装为 root），改为非 root 运行在 M5。
- **串口控制台（以后做网页控制台时）**：连到客户机串口的 socket 必须一直有人读，或者改用丢弃旧输出的缓冲（QEMU 的 `ringbuf`）。实测：串口输出没人读、缓冲写满后，客户机写控制台会卡住，Debian 按电源键后无法完成关机。Kiln 现在的计划不带串口（`-nodefaults`），不受影响。

## 4. 前端设计

- **已决定**（2026-12-18）：采用「运维控制台」风格。第一版设计稿（沿用 vm-studio 单侧栏）和之后试的控制室、清爽卡片、编辑式、Apple 风格都没有采用。
- 风格要点：深色顶栏加左侧对象树（清单：宿主机 → 虚拟机；硬件；系统），树里只放对象；「看什么」放在对象名下面的标签页里（摘要、监控、配置、设备、宿主机改动、日志）；内容是带标题栏的直角面板和带网格线的表格；系统字体，数字用等宽字体；细边框、直角，颜色克制，状态只用绿、黄、红；底部状态栏显示 kilnd 连接和刷新时间。
- 已画三屏：宿主机摘要、虚拟机工作台（win11）、启动计划预览（fail，演示出错时不能启动）。设计稿是 claude.ai 上的「Kiln 控制台设计」画布。
- 还没画：CPU 分配（拖动绑核）、设备与 IOMMU 组、宿主机改动与回滚日志、事件、新建虚拟机、远程画面、监控图表、深色主题。在 M4 落地。

## 5. 性能配置

2026-12-17 确定的方向。
- **M2**：M2 的三项已写进 §3 的 M2 分步，是确定任务。
- **M3 及以后**：各项是规划，到对应阶段仍可调整。

### 5.1 已决定

- **CPU 分配**：采用宿主机统一分配 CPU（§5.4）。
- **档位与调优**：不做性能档位（profile）；不做自动调优，只给提示。
- **存储**：性能配置只存在 TOML 里，不建数据库。
- **宿主机内核启动参数和 BIOS**：
  - Kiln 不自动修改，只检测，并按绑核结果算出建议值。
  - 以后可以加一个单独的命令来修改。这个命令要由用户确认，并先备份引导配置；启动虚拟机时绝不自动执行它。

### 5.2 原则

- **都能手动覆盖**：每个自动决定都能手动覆盖。
- **默认值的写法**：值取决于环境的项默认 `auto`，值固定的项直接写默认值。
- **预览可解释**：预览里显示每一项的实际值、来源和原因。
- **警告与报错**：不合理的组合给警告；一定会出错的组合才报错。
- **还原**：宿主机改动在虚拟机停止时还原，不需要重启宿主机。
- **存储**：只存在 TOML 里。
- **新开关的配套**：每加一个开关，同时配上自动规则、快照测试、`CONFIG.md` 说明和冲突检查。

### 5.3 配置格式规范

完整写法见 [CONFIG.md](CONFIG.md)「格式规范」。
- **分节**：性能项按领域放进 `[cpu]`、`[memory]`、`[clock]` 等节，不建 `[performance]`。
- **宿主机共用的设置**：放在 `/etc/kiln/host.toml`。
- **键名**：用 snake_case。
- **开关**：需要「自动」这一档的开关用 `"on"`/`"off"`/`"auto"`，其他用 bool。
- **值的写法**：容量带单位；CPU 列表写成 `"2-7,18-23"`。
- **未知字段**：拒绝。
- **改变已有字段的含义**：配置格式升版本，并写迁移。

### 5.4 排期

**M2**：
- **宿主机统一分配 CPU**：
  - `host.toml` 加 `[cpu] reserved = "auto"`，auto 表示每个 L3 缓存域给宿主机留一个物理核；
  - 虚拟机的 `pin` 可以是 `exclusive`（默认）、`shared`、`none` 或核列表；
  - kilnd 在启动时从空闲核里分配：整核、同一缓存域、优先性能核；
  - 分配结果只存在运行状态里，不写回 TOML；
  - `pin` 的含义变了，所以配置格式升版本并迁移，旧的 `auto` 迁移成 `exclusive`。
- **`[clock]` 一节**：`source`、`invtsc`、`tsc_frequency`、`hpet`、`rtc_base`、`rtc_driftfix`、`pit_lost_ticks`、`kvmclock`，都默认 `auto`。
- **Hyper-V 关闭时的时钟规则**：
  - 要求 invtsc，宿主机不支持就报错；
  - 固定 `tsc-frequency`；
  - `hpet=off`；
  - `kvm-pit` 的 `lost_tick_policy=discard`；
  - rtc `driftfix=slew`；
  - 没绑核或没固定调频时给警告。
- **`iothread_cpus`**：IO 线程放在哪些核上。

**M3**：
- **宿主机调优的执行和回滚**。
- **运行中调整**：
  - 「应用」：只对这次运行生效，关机后恢复；
  - 「应用并保存」：同时用 `toml_edit` 写回 TOML，保留注释。
- **内核参数和 BIOS 的检测与建议值**：`isolcpus`、`nohz_full`、`rcu_nocbs`、IOMMU、SMT。

**M4**：
- **网页**：拓扑图、拖动绑核、开关。
- **监控指标**：vCPU 占用率、steal 时间、VM exit。
- **提示**：饱和、steal 偏高、时钟异常。

**M5**：`kiln bench`，在宿主机这一侧测量定时器和中断延迟，不碰客户机。

**随里程碑逐个加的开关**：都是向后兼容的新增字段。

| 部分 | 开关 |
| :--- | :--- |
| `cpu` | 特性开关、`sched`、`priority` |
| `memory` | 大页尺寸、`numa_node`、`mlock` |
| `hyperv` | `include` |
| `cpu` | `irq_cpus`（中断放到哪些核） |
| `memory` | THP 和 KSM |
| `kvm` | 其他 KVM 模块参数（如 `nx_huge_pages`） |
| `disk` / `network` | `cache`、`aio`、`iothread`、`queues`、`discard`、vhost 线程位置 |
| VFIO | 设备中断放到哪些核、显卡 ROM 和 Resizable BAR |

`[qemu] extra_args` 保留，作为兜底。

## 6. 暂不做

- 虚拟机内省（memflow）。
- Looking Glass：保留在路线上，延后。

## 7. 待决事项

- ~~宿主机 TSC 不同步时 Kiln 怎么处理~~：**已决定**（2026-12-18），只检测和提示，给出教程 [HOST_TSC.md](HOST_TSC.md)；不打包、不下载、不自动安装 tscsync 之类的修复工具，也不改启动配置。理由：它们改的是开机引导链，永久生效，在 Kiln 的改动记录和回滚之外；自动下载开机阶段运行的代码有供应链风险；只有少数 BIOS 有缺陷的机器需要。

- 项目许可证（vm-studio 使用 GPL-2.0-or-later）。确定后再加入 cargo-deny 的 `deny.toml`。
- ~~CPU 是否改为由宿主机统一分配~~：**已决定**（2026-12-17），采用统一分配，见 §5.1、§5.4。在 M2 中实现。
  - 实现方式：`placement` 改为在 kilnd 启动虚拟机时从空闲核里分配，`pin` 的含义改变，配置格式升版本并迁移。
