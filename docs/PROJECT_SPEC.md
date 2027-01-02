# Kiln 项目规范

[文档导航](INDEX.md) · [架构](ARCHITECTURE.md) · [配置](CONFIG.md) · [插件](PLUGINS.md) · [验收与遗留项](ROADMAP.md#3-验收与遗留项)

本页说明 v0.11.1 的行为。接口字段以[生成的 OpenAPI](../api/openapi.json) 为准，历史版本差异见[更新日志](CHANGELOG.md)。

[守护进程](#4-kilnd) · [失联与重连](#接管与失联) · [网关](#5-kiln-gateway) · [命令行](#6-kiln命令行) · [API](#7-api) · [配置与计划](#8-配置与计划) · [文件位置](#9-文件与路径) · [验证](#10-验证)

## 1. 定位

| 项 | 内容 |
| :--- | :--- |
| 是什么 | 面向工控与工作站场景的 Linux KVM/VFIO 虚拟机管理平台 |
| 执行引擎 | 通过 QMP 直接管理 QEMU。默认程序为 `/usr/bin/qemu-system-x86_64`，可在[配置](CONFIG.md#宿主机配置hosttoml)中指定其他构建 |
| 虚拟机管理 | 启动计划、按 ID 存储、电源操作、接管与重连、USB 热插拔、快照、事件和进程日志 |
| 宿主机管理 | CPU 分配、直通、调优与还原、运行中调整、监控、审计和延迟测试 |
| 访问方式 | 命令行直连守护进程，浏览器经网关访问。各端可用操作不同 |

## 2. 技术栈

| 层 | 选型 |
| :--- | :--- |
| 语言 | Rust 2024 edition，最低版本 1.88 |
| 异步与 HTTP | tokio、axum 0.8、hyper 1 |
| API 描述 | utoipa 6，生成 OpenAPI 3.1（`api/openapi.json`） |
| 系统调用 | nix（用户组、chown、fcntl） |
| 配置 | toml（解析）、toml_edit（保留注释的修改） |
| 硬件身份 | sha2（由种子派生） |
| 快照测试 | insta |
| 网关静态资源 | rust-embed，编译时嵌入 |
| 工程规范 | 依赖版本统一写在根 `Cargo.toml` 的 `[workspace.dependencies]`；`rustfmt.toml`（edition 2024，行宽 100）；`.editorconfig`（Rust 4 空格，其余 2 空格，LF，文件末尾换行） |
| 生成文件 | `cargo xtask codegen` 同步 OpenAPI、TypeScript 类型、插件 v2 Schema 和示例输入输出（`--check` 只检查不写入） |
| CI | GitHub Actions：格式检查、clippy、测试、生成文件是否最新（`cargo xtask codegen` 后 `git diff --exit-code`）、Rust 1.88 编译检查 |

## 3. 组件

| 组件 | 二进制 | 运行身份 | 职责 |
| :--- | :--- | :--- | :--- |
| `crates/kilnd` | `kilnd` | root | 守护进程，只监听 Unix socket |
| `crates/kiln-gateway` | `kiln-gateway` | 普通用户 | Web 网关：网页、登录、把 `/api/*` 转发给 kilnd |
| `crates/kiln-cli` | `kiln` | 普通用户 | 命令行，直连 kilnd 的 socket |
| `crates/kiln-client` | 库 | — | Unix socket 上的 HTTP 客户端，CLI 与网关共用 |
| `crates/kiln-api` | 库 | — | 三方共用的数据类型（含配置、宿主机信息、计划的类型） |
| `crates/kiln-spec` | 库 | — | 虚拟机配置：TOML 结构、字段校验、格式版本迁移、保留注释写入种子 |
| `crates/kiln-hostinfo` | 库 | — | 只读宿主机探测 |
| `crates/kiln-plan` | 库 | — | 计划引擎（纯函数）；插件协议与插件结果的检查规则 |
| `crates/kiln-plugin` | 库 | — | 插件的清单、文件信任检查、沙箱运行、资源路径、安装与测试用例 |
| `crates/kiln-exec` | 库 | — | 宿主机改动的执行与回滚：先读原值、写回滚日志再修改；VFIO 绑定、调频、中断迁移、KVM 参数、systemd 单元的 `AllowedCPUs`、虚拟机的 systemd scope、配置里的宿主机服务 |
| `crates/kiln-qmp` | 库 | — | 异步 QMP 客户端：握手、按 ID 对应回复、事件流、连接断开时等待中的命令立即失败；状态、vCPU 线程、继续、暂停、关机、重置、退出、设备增删的封装；kilnd 用它启动和控制虚拟机 |
| `plugins/asset-tag` | 示例插件 | — | 把资产标签写进 SMBIOS（Python，只用标准库） |
| `plugins/examples/oem-strings-{rust,go,jq}` | 示例插件 | — | 同一个最小插件的 Rust、Go、shell + jq 版本：把配置里的字符串写进 SMBIOS OEM 字符串；Rust 版是工作区成员 |
| `crates/xtask` | `cargo xtask` | — | 项目任务（`codegen`） |

```text
浏览器 ──HTTP 127.0.0.1:8730──▶ kiln-gateway（普通用户）
                                  │ 令牌登录 / 会话 Cookie / Host 与 Origin 校验
                                  ▼
kiln（普通用户）──Unix socket──▶ kilnd（root）
               /run/kiln/kilnd.sock  0660 root:kiln，按 SO_PEERCRED 二次校验
```

## 4. kilnd

- **socket 来源**：优先使用 systemd socket 激活（读取后立即清除 `LISTEN_*` 环境变量，描述符设为 close-on-exec）；否则自己绑定 `--socket`（默认 `/run/kiln/kilnd.sock`），权限 `--socket-mode`（默认 660），属组 `--socket-group`（默认 `kiln`，组不存在时给出警告并跳过）。
- **socket 属组设不上**：kilnd 不是 root、又不在 `--socket-group` 那个组里时，警告后照常运行，socket 保留自己的组（同组不存在时）。
- **旧 socket 文件处理**：已有进程在监听时报错退出；确认失效的 socket 会被替换；不是 socket 的文件一律不删。自己绑定的 socket 在退出时删除。
- **调用者校验**：每个连接在接受时读取对端 uid、gid、pid，并从 `/proc/<pid>/status` 读取附加组。放行以下调用者：
  - root；
  - 与守护进程相同的用户；
  - `--allow-uid` 列出的用户；
  - socket 属组成员。

  其他调用者的所有请求都返回 403。
- **启动**。先为可迁移的配置建立 ID 索引，再接管上一个 kilnd 留下的虚拟机（见[接管与失联](#接管与失联)），再把旧布局的存储搬到按 ID 的目录（见「存储与迁移」），然后按期望状态开机自启或处理 kilnd 不在时停掉的虚拟机（见「生命周期」），同时开始服务 API。
- **退出**：收到 SIGTERM 或 SIGINT 后优雅退出。
  - 只是 kilnd 停止（升级、重启、崩溃）：虚拟机继续运行，下一个 kilnd 接管；`kilnd.service` 用 `KillMode=process`，systemd 只结束 kilnd 本身。
  - 整台宿主机关机（`systemctl is-system-running` 为 `stopping`）：对已接管且 QMP 可用的虚拟机按电源键，最多等 `host.toml` 的 `[shutdown] timeout`（默认 2 分钟），然后强制停止仍未响应的虚拟机。失联实例无法通过 QMP 请求关机；`TimeoutStopSec=10min`。

### USB 热插拔

手工热插拔只对本次运行生效。持久配置见 [USB 设备](CONFIG.md#usb-设备)。

- 接入：`device_add usb-host`，按总线和地址（`hostbus`/`hostaddr`，ID `kiln-usb-<总线>-<地址>`）或厂商和产品 ID（`vendorid`/`productid`，ID `kiln-usb-<厂商>-<产品>`），挂在 `kiln-xhci.0` 上；已接入的拒绝；没有控制器时说明原因。
- 移除：只移除 `usb-host` 设备；`device_del` 后等 `DEVICE_DELETED` 事件，最多 10 秒。
- 列出：`qom-list /machine/peripheral` 里的 `usb-host` 设备及其总线、地址、厂商和产品 ID，包括配置里的。
- 拔掉再插回：kilnd 监听内核的 uevent（netlink，只收内核发的），USB 设备（`DEVTYPE=usb_device`）插入时等 udev 写出 `/run/udev/data/c<主>:<次>`（最多 2 秒），然后每台运行中或暂停的虚拟机（正在关机的跳过）根据 QEMU 里以厂商和产品 ID 接入的 `usb-host` 设备，把匹配的新设备文件交给 QEMU 的用户（QEMU 每 2 秒找一次，连续 3 次打不开就等到设备拔掉）；拔出时丢掉已不存在的文件的记录。kilnd 开始监听时（启动时、出错重开后）和事件溢出时全部重新核对一遍；读取出错时在事件记录里警告，30 秒后重开。按总线和地址接入的不会自动连回。
- 哪个宿主机设备交给 QEMU，接入（API）、启动时的 `[[usb]]`、插回时都按同一条规则：按厂商和产品 ID 匹配到多个设备时一个都不交（API 返回 409 `usb_ambiguous`，启动和插回时记警告），免得宿主机自己在用的同型号设备也被拿走。
- 运行记录 `runtime.json` 只有一个写入口：kilnd 在内存里持有每台虚拟机的记录，运行中调整的计划和交出去的设备文件都在同一把锁里改、整份写回；运行结束时删掉文件，之后不再写，也不再交出设备文件。

### 运行身份与资源交付

- **QEMU 的运行身份**（kilnd 为 root 时）：
  - QEMU 和 swtpm 以 `--qemu-user`（默认 `kiln-qemu`，在 `kvm` 组）运行：启动前切换用户和组，锁内存上限设为不限（直通设备要锁住全部客户机内存）。kilnd 不是 root 时以 kilnd 自己的用户运行。
  - QEMU 带 seccomp 沙箱（计划里的 `-sandbox on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny`）：不能改自己的身份、不能启动别的程序、不能改自己的调度和绑核（这些由 kilnd 从外面做）。`host.toml` 的 `[qemu] sandbox = false` 关掉；插件和 `[[qemu.arg]]` 动不了它。
  - Kiln 管理的镜像、文件、设备和通信通道都列为**资源**（§8「计划格式」），kilnd 按种类交付，再把参数里的 `@{id}` 换成交付的结果、渲染出 argv；任何一步失败，已交付的按相反顺序释放。
  - `image`（磁盘镜像、ISO、固件、qcow2 的每一层底层盘）：kilnd 打开后交给 QEMU（`-add-fd`，引用换成 `/dev/fdset/<n>`），文件本身的所有者和权限不变。读写的盘交读写和只读两种，各带和不带 O_DIRECT（文件系统不支持 O_DIRECT 时不带），因为 QEMU 按这两项挑；只读的只交只读的。底层盘链由宿主机探测在生成计划时读出，每层一个资源和一对 `-blockdev`；启动时核对链没变，变了返回 409 `plan_stale`，要求重新生成计划。
  - `tap`：kilnd 自己建 tap（`kiln<n>`，带 vnet 头）、接到网桥上并启用，把打开的 tap 交给 QEMU（引用换成 fd 号）；QEMU 退出时 tap 自动消失。仍按 `/etc/qemu/bridge.conf` 判断允不允许，不允许时启动失败并说明。`tap` 模式的现有 tap 由 kilnd 打开后交给 QEMU。
  - `file`（ACPI 表和选项 ROM）：复制到运行目录的 `files/<资源 ID>`（ID 里的 `:` 换成 `+`，因为 `-acpitable file=` 把 `:` 当成多个文件的分隔符），归 QEMU 的用户，只读。
  - `socket`：运行目录 `qemu/<资源 ID>.sock`（路径超过 107 字节时启动失败并说明）。
  - `state_file`、`state_dir`（UEFI 变量 `nvram.fd`、TPM 状态 `tpm/`）：在虚拟机的存储目录里，第一次从模板复制。
  - 交给 QEMU 的目录（`qemu/`、`tpm/`）里已有的东西（例如以前 QEMU 还以 root 运行时写的 TPM 状态，或手工拷进来的）也一并交给 QEMU 的用户：只改普通文件和目录，不跟随符号链接，有多个硬链接的文件不动，免得 QEMU 的用户放一个链接让 kilnd 把别的文件交出去。
  - 直通的 PCI 设备（`vfio_group` 资源，每个 IOMMU 组一个，`/dev/vfio/<组>`）和 USB 设备（`/dev/bus/usb/<总线>/<地址>`）：启动或热插时交给 QEMU 的用户（0600），虚拟机停止或拔出时还原原来的所有者和权限（期间被别人改过的不动）；记录在 `runtime.json` 里（运行中插拔时随之更新），kilnd 重启后也能还原。
  - 已知限制：所有虚拟机共用一个用户；`extra_args` 或 `[[qemu.arg]]` 里写的其他文件路径要 QEMU 的用户能读。

### 接管与失联

- 虚拟机启动成功后，kilnd 在它的运行目录 `<run_dir>/instances/<ID>/` 写 `runtime.json`（权限 0600，`version` 2）。外层格式稳定、只增加字段：虚拟机名称和 ID、QEMU 和辅助进程的 PID 与进程启动时间（`/proc/<pid>/stat` 第 22 项）、渲染后的 argv、QMP 和 VNC socket、交给 QEMU 用户的设备、QEMU 日志的位置；内层是计划和配置，按原样 JSON 存。不认识的外层字段原样保留。虚拟机停止时删除。
- kilnd 启动时读取 `<run_dir>/instances/*/runtime.json` 和 0.7 留下的 `<run_dir>/vms/*/runtime.json`（v1），只认 kilnd 自己的用户拥有、所在目录也只有它能写的记录（QEMU 的用户不能伪造）：进程仍在且启动时间相同才算同一个进程（PID 可能被重用；已退出等待回收的进程算已退出）；重新连上 QMP，查询运行还是暂停，用 pidfd 等待这些已不是自己子进程的进程退出。
- 记录里的计划读不懂（v1 记录、以后格式变了）时**降级管理**：能看状态、关机、强制停止，停止后正确释放；运行中调整返回 409 `vm_degraded`。下次启动用新计划。
- **失联**（`lost`）。重启接管时 QMP 连不上，或运行中 QMP 断开后等了 250 毫秒仍未确认进程退出，就保留本次运行的 CPU、宿主机改动、设备授权和运行记录。启动同一台返回 409 `vm_lost`。
- **定时重连**。已确认进程身份的失联实例从进入失联起每 10 秒尝试一次，第一次在 10 秒后。每次连接、握手和 `query-status` 合计最多 5 秒。跳过错过的周期，不并发重试，不限次数。重连成功按查询结果恢复运行或暂停状态，补查失联期间可能错过的 USB 插拔事件。已关机或崩溃的按退出原因处理。
- **退出和强停**。无论重试多少次，连接超时都不会触发强停。明确请求 `stop` 时按进程身份强制结束，只有确认进程退出才释放资源。
- 运行记录无法解析或身份对不上时也显示失联，保留记录。没有可信进程身份时不自动连接，也不按猜测的 PID 强停。确认 QEMU 已退出后，结束它留下的辅助进程并删除记录。
- 接管时有计划不明的降级或失联虚拟机，共用的宿主机改动只增加、不改不撤；最后一台这样的虚拟机停下后再统一重新计算。

### 宿主机改动与还原

`kiln-exec`，在启动 QEMU 之前执行。

- 每一项先读当前值，写进回滚日志 `<state_dir>/journal/<虚拟机 ID>.json`（权限 0600，先落盘再修改），再修改；还原时逆序，只还原仍是 Kiln 设的值，被别的程序改过的保留并警告。日志带开机 ID，宿主机重启过的日志直接作废。
- 虚拟机自己的改动（VFIO 绑定）记在以虚拟机 ID 命名的日志里，停止时还原。
- 计划里的 `performance` 调频和 `halt_poll_ns` 即使宿主机已经是这个值也会列出，这样共用的虚拟机都停止后才还原，运行中调整也不会把它们漏掉。
- 其余改动在同时运行的虚拟机之间合并，各有一份日志：`_governor`（所有虚拟机的核的并集设为 `performance`）、`_isolate`（宿主机单元只能用所有开了隔离的虚拟机都不占用的核）、`_irqs`（中断同理）、`_kvm-<参数>`（值相同就共用，最后一台停止时还原；值不同时后启动的返回 409 `host_change_clash`）。虚拟机启停时重新计算。
- VFIO：设备经 `driver_override` 换到 vfio-pci，需要时加载 vfio-pci 模块；停止时换回原驱动（原来没有驱动就恢复成没有驱动），模块由 Kiln 加载且没有设备在用时卸载，随它加载的 `vfio`、`vfio_pci_core`、`vfio_iommu_type1`（原来没加载、现在没人用的）一并卸载。换驱动前再查一次宿主机是否在用这个设备（`force = true` 时不查），还在用就不启动；宿主机进程打开着设备（`/dev/dri/*`、`/dev/nvidia*`）时拒绝解绑，并列出进程；kilnd 没有权限看其他用户的进程时（缺 `CAP_SYS_PTRACE`）记一条警告，不拦。
- 服务（`[lifecycle] services`）：经 D-Bus 打开，排在其他改动之前；其他改动全部还原后，按相反顺序关掉。每个服务一份日志 `_service-<名称>`（不带 `.service`），几台虚拟机共用时最后一台停止才关；本来就开着的不动。没装或打不开的跳过，记一条警告写明原因，虚拟机照常启动；之后有别的改动做不成时，错误信息里附上这个原因。只在启动虚拟机时打开，运行中调整和 kilnd 重启时不补开。打开和关闭都等 systemd 的任务结束，最多 3 分钟，失败原因取服务的 `StatusText`。只接受 `kiln-<名称>.service`。宿主机关机时 kilnd 不关服务，由 systemd 按单元里的顺序关。
- 中断：能移动的都移到宿主机的核上，直通设备的中断不动；每 CPU 中断和由内核管理的中断移不动，跳过；新中断的默认位置（`default_smp_affinity`）同样设置；还原时，运行期间新出现、仍在 Kiln 设的核上的中断改回原来的默认位置。
- 隔离：经 D-Bus 给 `init.scope`、`system.slice`、`user.slice` 设运行时的 `AllowedCPUs`。QEMU 和辅助进程启动后放进 `machine.slice` 下的 `kiln-<虚拟机 ID>.scope`，不受这个限制；计划里有隔离而放不进 scope 时启动失败，没有隔离时失败只记日志。
- 改动、QEMU、QMP 任何一步失败，都会还原已做的改动；还原不完全时，原因附在错误信息后面。kilnd 重启后：仍在运行的虚拟机保留其改动，其余日志全部还原，共享改动按正在运行的虚拟机重新计算。kilnd 只是退出时不还原（虚拟机还在运行）。
- 关机和强制停止的等待上限只算到 QEMU 退出，之后还原宿主机改动的时间不计入。
- kilnd 不是 root 时改动会因权限失败，启动随之失败并说明原因。

### 审计与服务隔离

- **审计日志**：
  - 记录：所有会改东西的请求（GET、HEAD、OPTIONS 以外），所有远程画面连接（`/vnc`，含 `?control=true`），以及被拒绝的调用者的所有请求。
  - 每条（`AuditEntry`）：时间、调用者 uid（来自 socket，不来自请求）、用户名、pid、调用者自称的身份（`kiln-client` 请求头，原样照抄、不核实；网关写 `gateway <浏览器地址>`）、是否放行、方法、路径和查询参数、路径里的虚拟机、返回码、耗时、出错时的错误码和说明、请求体大小，请求体是 JSON 且不超过 4 KiB 时连同内容。
  - 写到 `--audit-log`（默认 `/var/log/kiln/audit.log`，0600，一行一个 JSON），同时写进 kilnd 自己的日志（systemd 下即 journal，target `kiln::audit`）。文件超过 8 MiB 时轮转，保留 4 个旧文件（`audit.log.1` … `.4`）。写不进文件时只记错误，kilnd 照常服务。`--audit-log ''` 只写 kilnd 自己的日志。
  - 要被记录的请求，kilnd 先读完请求体（上限 4 MiB，超过 413 `body_too_large`）。
- **systemd 沙箱**（`kilnd.service`）：
  - 能力只留 `CAP_CHOWN`、`CAP_DAC_OVERRIDE`、`CAP_DAC_READ_SEARCH`、`CAP_FOWNER`、`CAP_KILL`、`CAP_SETUID`、`CAP_SETGID`、`CAP_NET_ADMIN`、`CAP_SYS_ADMIN`（只用来让插件在没有网络的命名空间里运行）、`CAP_SYS_MODULE`、`CAP_SYS_NICE`、`CAP_SYS_PTRACE`（只用来看哪些程序打开着要直通的设备）、`CAP_SYS_RESOURCE`、`CAP_IPC_LOCK`；`NoNewPrivileges`。
  - `ProtectSystem=full`（`/usr`、`/boot`、`/efi`、`/etc` 只读，`/etc/kiln` 除外）、`ProtectHostname`、`ProtectKernelLogs`、`ProtectControlGroups`、`RestrictNamespaces=net`（只许建网络命名空间）、`RestrictSUIDSGID`、`LockPersonality`；套接字只能用 `AF_UNIX`、`AF_NETLINK`、`AF_INET`、`AF_INET6`；系统调用只许本机架构，`@clock`、`@cpu-emulation`、`@mount`、`@obsolete`、`@reboot`、`@swap` 返回 EPERM。
  - 这些限制 QEMU、swtpm 和插件也继承（它们是 kilnd 的子进程）。所以文件系统保持可见可写（磁盘镜像可以在任何地方），会让虚拟机出问题的选项不开：`ProtectHome`、`PrivateTmp`、`PrivateDevices`、`ProtectKernelTunables`、`ProtectKernelModules`、`ProtectClock`、`MemoryDenyWriteExecute`、`RestrictRealtime`，单元文件里逐项写了原因。按机器调整用 drop-in（`systemctl edit kilnd`）。

### 守护进程参数

- **子命令**：`kilnd openapi` 打印 OpenAPI 文档。
- **路径与程序参数**：

  | 参数 | 默认值 | 用途 |
  | :--- | :--- | :--- |
  | `--config-dir`（`KILN_CONFIG_DIR`） | `/etc/kiln` | 下有 `vms/` |
  | `--plugins-dir`（`KILN_PLUGINS_DIR`） | `/usr/lib/kiln/plugins` | 已安装的插件，每个一个目录 |
  | `--state-dir` | `/var/lib/kiln` | 每台虚拟机的存储目录（`vms/<ID>/`）、回滚日志、新磁盘的默认目录 |
  | `--run-dir` | `/run/kiln` | 每次运行的目录（`instances/<ID>/`） |
  | `--qemu`（`KILN_QEMU`） | `/usr/bin/qemu-system-x86_64` | QEMU 程序；虚拟机配置和 `host.toml` 都没写 `[qemu] binary` 时才用它 |
  | `--swtpm` | `/usr/bin/swtpm` | 软件 TPM 程序 |
  | `--qemu-img` | `/usr/bin/qemu-img` | 建磁盘镜像用 |
  | `--plugin-user` | `kiln-plugin` | 插件以这个专用用户运行（kilnd 为 root 时）；用户不存在时插件不运行 |
  | `--qemu-user` | `kiln-qemu` | QEMU 和 swtpm 以这个专用用户运行（kilnd 为 root 时）；用户不存在时虚拟机不能启动（422 `not_startable`，说明怎么建）；写 `root` 才以 root 运行 |
  | `--audit-log` | `/var/log/kiln/audit.log` | 审计日志；空值表示只写 kilnd 自己的日志 |

### 存储与迁移

- 每台虚拟机的存储目录是 `<state_dir>/vms/<ID>/`：`nvram.fd`（UEFI 变量）、`tpm/`、`history/`、`identities.json`、`snapshots/`、`logs/`、`events.jsonl`、`desired.json`、`last-exit.json`。
- 0.7 的布局按名称存放（`vms/<名称>/OVMF_VARS.fd`、`history/<名称>/`、`snapshots/<名称>/`）。kilnd 启动时把没在运行的虚拟机搬到 ID 目录下，`OVMF_VARS.fd` 改名为 `nvram.fd`（快照里的也改）；正在运行的等它下次启动前再搬（swtpm 按路径写 TPM 文件，运行中不能挪）。搬的时候这台虚拟机不能启动；中途断了下次接着搬，不覆盖任何已有的东西，新旧两边都有同一项时报错并保留两边。

### 生命周期

配置方式见 [lifecycle](CONFIG.md#lifecycle)。

- 每台虚拟机有期望状态（应该运行 / 应该停止），和这次开机的 ID（`/proc/sys/kernel/random/boot_id`）一起存在 `desired.json`。`start` → 运行；`shutdown`、`stop`、客户机自己关机 → 停止；宿主机关机时 kilnd 关掉的虚拟机不变。
- `vms` 统一解析名称和 ID。运行实例、CPU 占用、退出事件、期望状态、虚拟机日志和回滚日志都按 ID 关联。同名重建后，旧实例退出不会更新新实例的状态。0.7 启动的虚拟机仍使用 `journal/<名称>.json` 还原。
- kilnd 启动时，开机 ID 变了（宿主机重启过）或没有记录：期望状态 = `autostart`（正在运行的算运行）；`autostart` 的虚拟机按 `autostart_order`（小的先）、同序按名称依次启动，每台启动成功后等 `autostart_delay`。自启失败写入停止，不再按崩溃重试。开机 ID 没变：应该运行却没在运行的，是 kilnd 不在时停掉的，按崩溃处理。
- 每次运行结束记下**退出原因**（`ExitInfo`，存 `last-exit.json`，`VmStatus.last_exit` 可查）：`guest_shutdown`（QMP `SHUTDOWN` 的 `reason` 是 `guest-shutdown`）、`user_shutdown`、`forced`（按请求关机或停止；停止优先）、`external_stop`（有人从外面给 QEMU 发了 SIGTERM 之类，`reason` 是 `host-signal`）、`guest_crashed`（`GUEST_PANICKED` 或 `guest-panic`，需要 pvpanic 设备和客户机里自带的驱动）、`qemu_failed`（kilnd 启动的 QEMU 以错误码或信号退出，附退出状态）、`unknown`（接管来的 QEMU 不是 kilnd 的子进程，拿不到退出状态，又没收到事件）；带 QEMU 日志最后 10 行。
- 客户机关机或崩溃时 QEMU 只暂停（`-action`），所以 kilnd 不在时发生的也能在接管时从 `query-status`（`shutdown`、`guest-panicked`）读出来，再让 QEMU 退出。kilnd 不在时 QEMU 进程消失，只能是被杀或异常退出。
- `guest_shutdown`、`external_stop` 把期望状态改为停止。`guest_crashed`、`qemu_failed`、`unknown` 算崩溃：应该运行时，`on_crash = "restart"` 在 `restart_limit` 的时间窗内次数没满就重新启动，满了或 `on_crash = "stop"` 时期望状态改为停止并记一条事件；重新启动失败也改为停止。

### 日志

- 事件日志每条同时写进 kilnd 自己的日志（journal，target `kiln::event`），有虚拟机的还追加到它存储目录的 `events.jsonl`（超过 1 MiB 轮转为 `events.1.jsonl`）；内存里保留最新 1000 条给事件流。
- 每次运行的 QEMU 和辅助进程日志写在存储目录 `logs/<启动毫秒时间>-<进程>.log`，保留最近 10 次运行。

### 配置存储

- 写入时先写临时文件再改名，权限 644。
- 缺少身份种子时写入 `[identity]`，其余文本和注释不变：这台虚拟机已有保存的配置且其中有种子时沿用它（恢复加种子之前的旧版本不会改变序列号、UUID 和 MAC），否则用 getrandom 生成。
- **虚拟机 ID**：每份配置有 `id`（小写 UUID v4，和给客户机看的 `identity.uuid` 无关），保存、启动虚拟机或 kilnd 启动迁移时补写缺少的 ID，只读查询不写文件，注释和排版不变。保存时不能改 `id`（422）；另一份配置已用这个 ID 时拒绝（422，提示删掉 `id` 让它重新生成）。手工复制导致重复时，以运行实例、已有索引的归属为准。无法确定时两份配置都报错。
- 每次保存，内容有变化时把被替换的旧文件存进 `<state_dir>/vms/<ID>/history/<毫秒时间>.toml`，每台虚拟机保留最新 50 份；删除虚拟机时配置文件也存进去，磁盘镜像、UEFI 变量和 TPM 状态不动。保存和删除依次进行。删除后同名重建是新 ID，不继承任何东西。
- **身份**：`<state_dir>/vms/<ID>/identities.json` 记着这台虚拟机用过的每个 `[identity]`：序号、开始使用的时间和内容。序号从 1 开始，不变，也不删除（配置历史只留 50 份，所以单独存）。
  - 保存配置和启动虚拟机时把没有记过的加进去，手工改过的文件因此不会漏。还没有这个文件时先从配置历史导入：一个版本的开始时间是上一个版本被替换的时间，最早那个版本用它自己被替换的时间。
  - 内容逐项相同才算同一个。没有种子的不记，它的编号只是临时的。
  - 这个文件读不了或写不了时只在事件日志里警告，不影响保存和启动。
- 每份配置有 `revision`（内容 SHA-256 的前 16 位十六进制）；保存时带上它，文件在此期间被改过就拒绝（409 `config_changed`），网页的「应用并保存」和另一个窗口的保存都不会被悄悄覆盖。
- 按字段改配置（`POST /v1/edit`）用 `toml_edit` 改原文：只改指定的键，其余内容、注释和排版不变；改普通值时保留它上面和旁边的注释；删除后变空的段落一起删掉；新加的段落里键按字母顺序写出。
- 旧格式版本的文件迁移后再保存。
- 文件名与 `name` 不一致的文件按无效处理。

### 插件运行

细节见 [PLUGINS.md](PLUGINS.md) §8。

- 安装目录及插件目录里的所有文件必须属于 root（或守护进程自己的用户），不能被组或其他用户写入，不能有符号链接；入口程序必须可执行。
- kilnd 为 root 时：切换到插件用户（清空附加组），进入新的网络命名空间（没有网络）。
- 普通用户运行时：以当前用户运行，通过用户命名空间断网；系统不允许时照常运行并给出警告（`plugin.sandbox`）。
- 所有情况：设置 `no_new_privs`，独立进程组，清空环境变量（只留 `PATH`、`LANG`、`KILN_PLUGIN_DIR`），工作目录为插件目录。
- 按清单里的 `timeout_ms` 超时（默认 10 秒，最多 60 秒），stdout 上限 1 MiB，stderr 保留 16 KiB 用于报错；插件退出或超时后整个进程组被杀掉。
- 插件失败时计划带上错误（`plugin.failed`），后面的插件不再运行。

## 5. kiln-gateway

- **监听**：默认 `127.0.0.1:8730`，用 `--listen`（`KILN_GATEWAY_LISTEN`）改。非回环地址需要 `--allow-remote`，以 root 运行需要 `--allow-root`，否则拒绝启动。
- **令牌**：32 字节随机数（URL 安全的 base64），存于 `$XDG_CONFIG_HOME/kiln/gateway-token`（默认 `~/.config/kiln/gateway-token`，用 `--token-file` 或 `KILN_GATEWAY_TOKEN_FILE` 改），文件权限 600。文件对其他用户可读时拒绝启动。令牌比较采用常量时间。
- **子命令**：
  - `serve`：默认子命令，提供网页和 API；
  - `login-url`：打印 `http://<地址>/#token=<令牌>` 形式的登录链接；
  - `rotate-token`：更换令牌。
- **登录**：
  - `POST /auth/login` 校验令牌，成功后发放会话 Cookie（`kiln_session`，`HttpOnly; SameSite=Strict`，有效 12 小时，存在内存中，最多 64 个）；失败时延迟 400 ms 再返回 401。
  - `POST /auth/logout` 注销会话，`GET /auth/session` 查询登录状态。
  - 脚本可以直接带 `Authorization: Bearer <令牌>` 访问 API。
  - `--no-login`（环境变量 `KILN_GATEWAY_NO_LOGIN`）：不用登录，所有请求都放行。只在监听回环地址且没有 `--allow-host` 时可用，否则拒绝启动。下面的请求检查照常生效，所以别的网站碰不到它；但这台电脑上的任何程序和用户都能通过它管理虚拟机。
- **请求检查**（对所有请求生效）：
  - `Host` 必须是网关自己的名字：监听地址本身，回环时另加 `127.0.0.1` / `localhost` / `[::1]`，以及 `--allow-host` 指定的名字。
  - 会改状态（非 GET/HEAD/OPTIONS）或要求协议升级、并且依赖 Cookie 认证的请求，必须带同源 `Origin`。
  - 带 `Sec-Fetch-Site: cross-site` 的 `/api/`、`/auth/` 请求一律拒绝。
- **远程画面**：`/api/v1/vms/{name}/vnc`（`?control=true` 接管键鼠）是 WebSocket（子协议 `binary`）。网关先向 kilnd 的同名接口发起 `Upgrade: kiln-vnc`，kilnd 拒绝时把它的错误原样返回；成功后只在两边搬字节，过滤全在 kilnd。
- **转发**：`/api/<路径>` 转发为 kilnd 的 `/<路径>`，kilnd 的 socket 用 `--daemon-socket`（`KILN_SOCKET`）指定。转发时去掉逐跳头以及 `Cookie`、`Authorization`，`Host` 改为 `kilnd`，`kiln-client` 设为 `gateway <浏览器的地址和端口>`（浏览器自己带的被替换，远程画面也一样），请求体上限 1 MiB。kilnd 不可达时返回 502（`daemon_unavailable`）。
- **网页**：
  - 编译时嵌入 `web/dist`；该目录不存在时，使用自带的临时页面（`builtin/`），可以登录并查看守护进程状态。
  - 没有扩展名的路径回退到 `index.html`。
- **安全响应头**：所有响应都带 CSP（`default-src 'self'`，`frame-ancestors 'none'` 等）、`X-Frame-Options: DENY`、`X-Content-Type-Options: nosniff`、`Referrer-Policy: no-referrer`；`/api/`、`/auth/` 的响应另加 `Cache-Control: no-store`。

## 6. kiln（命令行）

- 源码在 `crates/kiln-cli`，生成的可执行文件名为 `kiln`，命令行输出统一为英文。
- 子命令：
  - `status`（健康状态 + 版本 + 调用者身份）、`version`、`whoami`；
  - `host`：宿主机信息摘要（CPU 与 L3 域、内存、KVM、IOMMU、PCI、USB、固件）；`host --advice` / `host advice`：内核参数和 BIOS 的检查与建议值；`host status`：主机名、机型、BIOS、系统、运行时间、负载、可用内存与 QEMU 版本；`host cpus`：宿主机保留核与运行中虚拟机的 CPU 分配；`host changes`：正在生效的宿主机改动（回滚日志）；`host qemu [<路径>]`：检查默认或指定 QEMU 可执行文件；`host config show|apply|edit`：查看、应用或通过 `$VISUAL`/`$EDITOR` 编辑 `host.toml`；
  - `vm list`（带运行状态）、`vm show <名称>`、`vm apply <文件>`（名称取自文件）、`vm edit <名称>`（通过 `$VISUAL`/`$EDITOR` 编辑并按 `revision` 校验保存）、`vm delete <名称>`（删除已停止虚拟机的配置，保留历史，不动磁盘与固件状态）；
  - `vm history list|show|revert <名称> [<id>]`：查看或回滚历史配置版本；
  - `vm identity list|show|create|use <名称> [<序号>] [--brand 品牌]`：列出、查看、新建和换回客户机看到的整套身份；新建和换回改的是配置，下次启动生效，见[身份](CONFIG.md#身份)；
  - `vm start <名称> [--with 参数组] [--edit TOML] [--skip-plugin 名称]`：选项只对这一次启动生效，都可重复；`--with` 带上配置里的一个参数组（`[[qemu.arg]]` 的 `with`）；
  - `vm shutdown <名称> [--timeout 秒]`、`vm stop <名称>`、`vm reset|pause|resume <名称>`、`vm status [<名称>]`（含运行时长与上次退出信息）、`vm adjust <名称> [--pin …] [--emulator-cpus …] [--iothread-cpus …] [--nice …] [--isolate-host on|off] [--migrate-irqs on|off] [--performance on|off] [--halt-poll-ns …] [--save]`；
  - `vm vnc <名称> [--control] [--listen 地址] [--once]`：通过 `Upgrade: kiln-vnc`（审计标识 `kiln-client: cli`）把运行中虚拟机的远程画面桥接到本地 TCP 端口；
  - `vm snapshot list|create|revert|delete <名称> [<id>] [--label 名称]`：关机状态的快照；
  - `vm logs <名称>`：列出保留日志的运行；`vm logs <名称> <运行>|latest [--process qemu]`：一个进程这次运行的日志（最后 256 KiB）；
  - `disk list|ls [<目录>]`：查看默认磁盘目录、剩余空间和文件列表（或列出指定目录）；`disk create <名称|绝对路径> --size <大小>`：通过 kilnd 创建空 qcow2 镜像（纯文件名自动放默认目录并补 `.qcow2`）；
  - `usb list <虚拟机>`、`usb attach <虚拟机> <厂商:产品>` 或 `usb attach <虚拟机> --bus <总线> --addr <地址>`、`usb detach <虚拟机> <设备 ID>`：只对这次运行生效；
  - `events`：持续输出所有虚拟机的状态变化，直到被中断；
  - `log [--vm 名称] [--limit 条数]`：kilnd 事件日志，默认最近 50 条；
  - `stats [--all]`：宿主机 CPU 与运行中虚拟机 vCPU / VM-exit 监控采样（默认最新一条，`--all` 显示内存保留的全部历史）；
  - `audit [--vm 名称] [--limit 条数]`：审计日志，默认最近 50 条，按时间顺序输出；
  - `bench [--cpus 列表] [--seconds 秒] [--interval-us 微秒] [--priority 0-99]`：在宿主机这一侧测定时器唤醒延迟，输出每个核的最小、平均、p99、p99.9、最大延迟、超过 100 µs 的次数、每秒中断数和最多的三个中断源；
  - `plan <名称>` / `plan --file <文件>`：显示启动计划，`--argv` 只输出 QEMU 命令行；`plan <名称>` 接受和 `vm start` 一样的 `--with`、`--edit`、`--skip-plugin`；插件新增或修改的参数和宿主机改动单独标出；计划有错误时退出码为 2；
  - `plugin list` / `plugin install <目录>` / `plugin test <目录> [--fixture <用例>] [--bless]` / `plugin input <目录> --fixture <用例>`：直接操作插件目录，不经过 kilnd；默认安装位置需要 root；`test` 把每个用例运行两次，结果不同即失败；`input` 打印插件在该用例下读到的完整输入。
- 通用参数：`--socket`（或环境变量 `KILN_SOCKET`）、`--json`。
- 读输出的命令提前退出时（`kiln … | head`），`kiln` 安静结束，退出码 141；输出写不出去时报一行原因，退出码 1。
- 连接失败时给出原因提示：socket 不存在、没有权限（需要加入 `kiln` 组）、socket 已失效。

## 7. API

直连 kilnd 时使用表内路径，经网关时在路径前加 `/api`。例如 `/v1/health` 对应 `/api/v1/health`。完整请求和返回类型见 [OpenAPI](../api/openapi.json)。

[服务与宿主机](#服务与宿主机) · [配置与快照](#配置与快照) · [路径与计划](#路径与计划) · [运行与设备](#运行与设备) · [监控与事件](#监控与事件) · [错误返回](#错误返回)

### 服务与宿主机

| 方法与路径 | 返回 |
| :--- | :--- |
| `GET /v1/health` | `{"status":"ok"}` |
| `GET /v1/version` | `{"name":"kilnd","version":…,"api_version":"v1"}` |
| `GET /v1/whoami` | `{"uid","gid","pid","authorized_by"}`，其中 `authorized_by` 取 `root` / `daemon_user` / `allowed_user` / `group` |
| `GET /v1/host` | 宿主机信息（`HostInfo`） |
| `GET /v1/host/cpus` | 现在的 CPU 分配（`CpuAllocation`）：宿主机保留的 CPU，以及每台运行中虚拟机的 `cpu.threads` 和线程位置 |
| `GET /v1/host/advice` | 内核参数和 BIOS 的检查（`HostAdvice`），只给建议，什么也不改：硬件虚拟化（SVM / VT-x）和 `/dev/kvm`；IOMMU（没开时给 BIOS 选项，Intel 还建议 `intel_iommu=on`；开了而没有 `iommu` 参数时建议 `iommu=pt`）；`nohz_full` 和 `rcu_nocbs` 的建议值为宿主机保留核以外的在线 CPU（按 `host.toml` 的 `cpu.reserved`，内核不支持 `nohz_full` 时只建议 `rcu_nocbs`）；`isolcpus` 只说明不建议，已设置时警告；SMT 状态；TSC 不稳定时警告，并指向 [HOST_TSC.md](HOST_TSC.md)。`cmdline` 列出要加或要改的内核参数，重启后生效。`host.toml` 有错误时 422 `host_config_invalid` |
| `GET /v1/host/status` | 宿主机现在的状态（`HostStatus`）：主机名、DMI 厂商和型号（`product_version` 像型号名时用它，否则用 `product_name`；跳过 `To Be Filled By O.E.M.` 这类占位值）、BIOS 版本、os-release 的 `PRETTY_NAME`、运行时间、负载、内存总量和可用量、QEMU 版本（虚拟机默认用的那个 QEMU 的 `--version` 第一行，每个可执行文件只问一次）。随时会变，计划不用它 |
| `GET /v1/host/changes` | 正在生效的宿主机改动，来自回滚日志，按所有者分组（`HostChangeGroup`）：虚拟机自己的（VFIO）在前，共用的（`_isolate`、`_irqs`、`_governor`、`_kvm-<参数>`、`_service-<名称>`）在后，各带需要它的虚拟机和每一步的对象、原值、现值 |
| `GET /v1/log?vm=<名称>&limit=<条数>` | kilnd 的事件记录（`LogEntry`：序号、时间、虚拟机、级别、内容），旧的在前，默认最多 200 条：状态变化、宿主机改动完成或还原时的警告、启动失败、关机和强制停止、运行怎么结束的、开机自启和崩溃重启、复位、运行中调整、USB 接入和拔出、kilnd 重启后的接管。按当前名称解析出的 ID 筛选，名称不存在时返回空列表。这个接口给的是内存里的最新 1000 条，kilnd 重启后清空；每台虚拟机的另存在它的 `events.jsonl` |
| `GET /v1/audit?vm=<名称>&limit=<条数>` | 审计日志（`AuditEntry`），新的在前，默认 200 条、最多 5000 条；读当前文件和轮转下来的旧文件。读不了时 500 `audit_unreadable`；没设审计文件时为空 |
| `POST /v1/host/bench` | 请求体 `BenchRequest`（各项都可省）：`cpus`（默认所有在线、且没有运行中虚拟机的 vCPU 可能用到的核）、`seconds`（1–300，默认 10）、`interval_us`（100–100000，默认 1000）、`priority`（SCHED_FIFO 优先级 1–99，0 为普通调度，默认 80）。每个核一个线程，绑在这个核上，用 `clock_nanosleep`（`CLOCK_MONOTONIC`，绝对时间）每隔 `interval_us` 醒一次，记下比预定时刻晚了多久（与 cyclictest 同法）；同时对比前后的 `/proc/interrupts`。返回 `BenchResult`：每个核的延迟统计（1 µs 精度直方图算分位数）、每秒中断数和最多的三个中断源，实际的调度方式（拿不到 SCHED_FIFO 时退回普通调度并说明），时钟源，没测的核和原因（不在线；虚拟机的 vCPU 可能用到：`exclusive` 和核列表看 vCPU 的核，`shared` 看共享池，`none` 看全部在线核；kilnd 不能在这个核上运行），提示（测量本身每秒带来的 LOC 中断数；时钟源不是 tsc）。测完才返回；同时只能有一个测量，否则 409 `bench_running`；参数不对或没有可测的核 422 `invalid_bench` |

### 配置与快照

| 方法与路径 | 返回 |
| :--- | :--- |
| `GET /v1/vms` | 配置列表：名称、描述、是否有效、客户机系统（`guest.os`，配置无效时没有）、运行状态 |
| `GET /v1/vms/{name}` | 配置原文、`revision`、解析结果、问题列表；不存在时 404 `vm_not_found` |
| `PUT /v1/vms/{name}?create=<bool>&revision=<版本>` | 请求体为 TOML。校验通过后保存并返回；不通过时返回 422 `invalid_config`，不保存。`create=true` 时只新建，同名已存在 409 `vm_exists`；带 `revision` 时只在文件仍是这个版本时保存，否则 409 `config_changed`。被替换的旧版本存进历史 |
| `DELETE /v1/vms/{name}` | 删除已停止的虚拟机的配置，返回 204；配置文件存进历史。没停止 409 `vm_running`，不存在 404 |
| `GET /v1/vms/{name}/history` | 配置历史（`ConfigVersion`：`id`、被替换的时间、大小），新的在前。删除后历史留在原 ID 目录，同名新建的虚拟机不能按名称访问旧历史 |
| `GET /v1/vms/{name}/identities` | 用过的所有身份，旧的在前，和插件提供的品牌（`VmIdentities`）。每个身份（`VmIdentity`）带序号、开始使用的时间、是不是配置里的（`current`）、是不是正在运行的（`running`），以及客户机看到的品牌、型号和编号（`guest`）；后者按这个身份生成一次计划得到，插件失败时没有，原因在 `problem`。只读，不写文件 |
| `POST /v1/vms/{name}/identities` | 生成新身份并写进配置，请求体 `{"brand": "…"}`（可省略，品牌不变）。先按它生成计划：没有这个品牌 422 `invalid_config`，插件失败 422 `not_startable`，都不保存；计划的其他错误不影响。期间配置被改过 409 `config_changed`。成功 201，返回 `IdentityChange`：新身份、原来的序号、插件新给出的警告、没有变的编号 |
| `POST /v1/vms/{name}/identities/{number}/use` | 把这个序号的身份写回配置，检查和返回同上；没有这个序号 404 `identity_not_found`，已经在用时什么也不改 |
| `GET /v1/vms/{name}/snapshots` | 快照（`Snapshot`：`id`、`label`、拍摄时间、涵盖的磁盘、`missing` 已经没有这个快照的磁盘），新的在前 |
| `POST /v1/vms/{name}/snapshots` | 拍快照，请求体 `{"label": "…"}`（可省略，最长 80 字）。只能在关机时拍：每块可写的 qcow2 磁盘用 `qemu-img snapshot -c kiln-<id>` 拍内部快照，再复制存储目录里的 `nvram.fd` 和 `tpm/`。有不是 qcow2 的可写磁盘（raw、块设备）时 422 `snapshot_unsupported`，什么也不做；中途失败时删掉已拍的。拍的时候虚拟机不能启动（启动返回 409 `vm_busy`）。成功 201 |
| `POST /v1/vms/{name}/snapshots/{id}/revert` | 回滚：先确认每块磁盘都还有这个快照，再逐块 `qemu-img snapshot -a`，然后换回保存的固件状态；之后写入的内容丢失，快照保留。虚拟机不在关机状态时 409 `vm_busy` |
| `DELETE /v1/vms/{name}/snapshots/{id}` | 从磁盘里删掉快照（`qemu-img snapshot -d`）和它的记录；成功 204 |
| `GET /v1/vms/{name}/history/{id}` | 一份历史版本的原文（`ConfigVersionText`）；没有 404 |
| `GET /v1/host/config` | `host.toml` 的原文、`revision`、解析结果（`HostConfigDocument`），以及 kilnd 的 `--qemu`；文件不存在时 `exists` 为 false，原文是 `schema = 1` |
| `PUT /v1/host/config?revision=<修订号>` | 请求体是 TOML 原文，检查通过后原样保存（注释保留，原子写入，权限 644）；有错时 422，不保存；文件在 `revision` 之后被改过时 409 `config_changed`。运行中的虚拟机不受影响，之后生成的计划按新设置 |
| `POST /v1/host/config/edit` | 和 `POST /v1/edit` 一样按键路径改 `host.toml` 原文、保留注释，返回 `{"text","config","issues"}`；不保存 |

### 路径与计划

| 方法与路径 | 返回 |
| :--- | :--- |
| `GET /v1/qemu?binary=<路径>` | 检查一个路径能不能当 QEMU 用：完整路径、是可执行文件、`--version` 5 秒内输出 `QEMU emulator version`；返回 `{"binary","version","problem"}`。不写 `binary` 时检查虚拟机默认用的 QEMU（`host.toml` 的，再没有就是 `--qemu`） |
| `GET /v1/qemu/locks` | 参数改动不能碰的东西，和约束插件的是同一份清单：`args` 是 Kiln 必须用、不能改也不能去掉的参数 ID，`flags` 是不能新加的参数（如 `-monitor`），每项带原因 `{"name","why"}`。网页的启动计划页用它标出锁定的参数 |
| `GET /v1/fs?path=<目录>` | 列出宿主机上一个目录，给网页选磁盘镜像和 ISO 用：返回解析过符号链接和 `..` 的路径、上一级目录，以及每一项的名称、类型（目录、文件、块设备、坏链接、其他；符号链接按它指向的东西算）、大小（文件的字节数，块设备的容量）和链接目标；目录在前，最多 5000 项，多了 `truncated` 为 true。任何目录都能列（能调 kilnd 的用户本来就能把磁盘指向任何路径），只读名称、类型和大小，不读内容。不写 `path` 时列新磁盘镜像的默认目录（不存在时列 `/`）。相对路径或不是目录 422 `not_a_directory`，不存在 404 `not_found` |
| `GET /v1/disks` | 新磁盘镜像的默认目录（`<state_dir>/disks`）和它所在文件系统的剩余空间（`DiskStorage`） |
| `POST /v1/disks` | 请求体 `{"path", "size"}`：用 `qemu-img create -f qcow2` 建一个空镜像，返回 `{"path", "size_mib"}`，文件权限 600。路径必须是绝对路径、以 `.qcow2` 结尾、不含 `..`；大小 1M 到 64T（`128G`、`1T` 这样写）。路径上已有任何东西（包括符号链接）时 409 `disk_exists`，不覆盖；默认目录不存在时自动建，其他目录必须已存在，否则 422 `bad_disk`；qemu-img 失败或 60 秒没完成时 500 `disk_create_failed`，并删掉没建完的文件 |
| `POST /v1/edit` | 请求体 `{"text", "edits": [{"path": ["cpu", "cores"], "value": 4}, …]}`：在原文上按字段改，保留注释，并解析结果。`path` 由键和位置组成（`["disk", 0, "path"]`，位置等于长度时追加），`value` 为空或 `null` 时删除；对象写成段落，对象数组写成 `[[…]]`，`[[…]]` 里的对象写成行内表（`set = { base = "utc" }`）；只为放 `[[qemu.arg]]` 新建的上一级段落不单独写出 `[qemu]`。返回 `{"text", "spec", "issues"}`，什么也不保存。原文不是 TOML 或路径对不上时 422 |
| `GET /v1/vms/{name}/plan` | 已保存配置的启动计划（插件已执行） |
| `POST /v1/vms/{name}/plan` | 请求体 `StartOptions`（`{"with": [...], "args": [...], "skip_plugins": [...]}`，`with` 是配置里参数组的名称，`args` 的每一项和配置里的 `[[qemu.arg]]` 同样写法）：带这些只用这一次启动的改动时的计划，用来启动前预览。改动写法不对 422 `invalid_start_options`，带 `issues`（路径如 `with[0]`、`args[0]`） |
| `POST /v1/plan` | 请求体为 TOML，返回未保存配置的计划，用于预览修改 |

### 运行与设备

| 方法与路径 | 返回 |
| :--- | :--- |
| `GET /v1/vms/{name}/status` | 运行状态（`stopped`、`starting`、`running`、`paused`、`shutting_down`、`stopping`、`lost`）；运行时另有 QEMU 进程号、CPU 位置和运行时长；上次运行结束过的有 `last_exit`（`VmStatus`）；配置不存在时 404 |
| `GET /v1/vms/{name}/logs` | 保留日志的运行（`LogRun`：`run` 是启动的毫秒时间，`processes` 是记了日志的进程），新的在前，最多 10 次 |
| `GET /v1/vms/{name}/logs/{run}/{process}` | 一个进程这次运行的日志（`LogText`），最多最后 256 KiB，截断时 `truncated` 为 true 并从整行开始；没有 404 |
| `POST /v1/vms/{name}/start` | 请求体可省略，或是 `StartOptions`：只用这一次启动的参数组、参数改动和不跑的插件，不写进配置，启动成功后在事件日志里记一笔；写法不对 422 `invalid_start_options`。在这一刻按其他虚拟机的占用生成计划并启动，客户机运行后返回 `VmStatus`。计划分到的 CPU 在启动前被别的虚拟机占走时，重新生成计划再试，最多 3 次。已在运行 409 `already_running`；CPU 一直被占 409 `cpu_clash`；计划有错误，或计划含宿主机改动而 kilnd 不是以 root 运行（启动前就拒绝，宿主机不动）422 `not_startable`；正在拍快照或回滚 409 `vm_busy`；QEMU 或辅助进程启动失败 500 `start_failed` |
| `POST /v1/vms/{name}/shutdown?timeout=<秒>` | 按电源键，等客户机自己关机，超时后强制停止；不写 `timeout` 时用 `host.toml` 的 `[shutdown] timeout`。返回 `{"vm","how"}`，`how` 为 `graceful` 或 `forced` |
| `POST /v1/vms/{name}/stop` | 立即停止 QEMU，返回同上；失联的虚拟机按进程身份结束，确认结束后释放资源 |
| `POST /v1/vms/{name}/reset` | 复位，返回 `VmStatus` |
| `POST /v1/vms/{name}/pause` | 暂停，确认目标状态后返回 `VmStatus`。等待命令回复和状态确认合计超过 5 秒时返回 504 `state_timeout` |
| `POST /v1/vms/{name}/resume` | 继续，确认目标状态后返回 `VmStatus`。超时规则同暂停 |
| `POST /v1/vms/{name}/adjust` | 运行中调整：请求体 `{"changes": {…}, "save": bool}`，`changes` 可含 `pin`、`emulator_cpus`、`iothread_cpus`、`vcpu_nice`、`isolate_host`、`migrate_irqs`、`performance`、`halt_poll_ns`（可选项写 `null` 恢复默认）。按虚拟机运行时的配置加上改动重新生成计划（`exclusive` 保留现在的核）；QEMU 参数、辅助进程、准备的文件或直通设备有不同时 409 `restart_needed`，什么也不改。然后更新宿主机改动、移动线程、更新 `runtime.json`；失败时恢复原来的设置（500 `adjust_failed`）。`save` 时先确认配置文件能写入改动（否则 422），生效后用 `toml_edit` 写回并保留注释。返回新的位置、宿主机上做了什么、新计划的警告 |
| `GET /v1/vms/{name}/usb` | 已接入的 USB 设备 |
| `POST /v1/vms/{name}/usb` | JSON 请求体：`{"bus","addr"}` 或 `{"vendor","product"}`，二选一，否则 400 `bad_usb_request`。宿主机上没有该设备 404 `usb_not_found`；同一 ID 有多个设备 409 `usb_ambiguous`（列出各自的总线和地址）；已接入 409 `usb_attached`。返回接入的设备 |
| `DELETE /v1/vms/{name}/usb/{id}` | 移除并等设备消失，返回剩下的设备；没有这个 ID 404 `usb_not_found` |
| `GET /v1/vms/{name}/vnc?control=<bool>` | 远程画面：带 `Connection: upgrade`、`Upgrade: kiln-vnc` 请求，`101` 之后这条连接就是这台虚拟机的 VNC（RFB）。QEMU 发来的原样转给看的人；看的人发来的逐条解析：画面相关的放行，键盘、鼠标、剪贴板、改分辨率只在 `control=true` 时放行，`control` 要求保存的配置里 `display.input = true`（否则 403 `input_disabled`）；xvp 电源消息一律丢掉；不认识的消息直接断开。没有运行 409 `vm_not_running`，`display.type = "none"` 时 409 `no_display`，不是升级请求 400 `upgrade_required`。接管和结束记进事件 |

### 监控与事件

| 方法与路径 | 返回 |
| :--- | :--- |
| `GET /v1/stats` | 内存里保留的监控采样（`StatsHistory`，最近 10 分钟、300 个，旧的在前）。每 2 秒一个 `StatsSample`：宿主机每个在线 CPU 的忙碌比例（`/proc/stat`）、当前时钟源；每台运行中的虚拟机每个 vCPU 的忙碌比例和等待比例（vCPU 线程的 `schedstat`：在 CPU 上的时间、准备好却等 CPU 的时间，即宿主机侧的 steal）、最后跑在哪个 CPU（`stat` 第 39 项）、每秒 VM exit 次数（QMP `query-stats` 的 KVM 计数：全部、HLT、端口 IO、MMIO、宿主机中断），QEMU 其他线程的 CPU 时间。全部从宿主机这边读，不碰客户机。提示按过去 30 秒（至少 10 秒）判断：vCPU 平均忙碌 ≥ 90%（`vcpu.saturated`）、某个 vCPU 平均等待 ≥ 5%（`vcpu.waiting`）、VM exit 平均每秒 ≥ 20 万次（`vm.exits_high`，说出最多的原因）、宿主机时钟源不是 tsc（`host.clocksource`） |
| `GET /v1/events` | Server-Sent Events：先为每台没停止的虚拟机发一条，然后每次状态变化发一条，事件名 `state`，数据 `{"vm","state"}`；事件记录的新条目以事件名 `log` 发送，数据是 `LogEntry`；监控采样每 2 秒以事件名 `stats` 发送，数据是 `StatsSample`（只关心状态的客户端跳过后两种，`kiln-client` 就是这样）；kilnd 退出时结束 |

### 错误返回

- 未知路径返回 404 `{"code":"not_found","message":…}`。
- 对没有在运行的虚拟机做电源操作或 USB 操作时返回 409 `vm_not_running`。

所有错误的格式都是 `{"code","message"}`，配置校验失败时另有 `issues: [{"path","message"}]`。路径、查询参数或请求体读不出来、Content-Type 不对、方法不对时，也按这个格式返回（`bad_request` 400、`unsupported_media_type` 415、`method_not_allowed` 405），不会出现纯文本错误。`api/openapi.json` 由 `cargo xtask codegen` 从代码生成；它与代码不一致时，测试和 CI 都会失败。文档里每个接口都列出错误返回（至少 403；有参数或请求体的另有 400，有请求体的另有 415），并声明认证方式 `gateway_session`（经网关时用登录 cookie `kiln_session`；直接连 kilnd 的 socket 时按连接方的 uid 判断）。CI 用 `@readme/openapi-parser` 按 OpenAPI 3.1 规范校验这份文档（`web/` 下 `npm run check:openapi`）。

## 8. 配置与计划

### 配置（kiln-spec）

- **写法**：见 [CONFIG.md](CONFIG.md)。
- **解析流程**：读取 `schema` → 逐级迁移 → 反序列化（拒绝未知字段）→ 字段校验（一次报出所有问题，带字段路径）。
- **格式版本**：当前为 2。迁移用 `toml_edit` 直接改文件内容，注释和排版保留；保存旧版本文件时存为升级后的内容。
  - 1 → 2：`cpu.pin = "auto"` 改为 `"exclusive"`。
- **宿主机配置 `host.toml`**：`<config_dir>/host.toml`，可以不存在；`schema = 1`，`[cpu] reserved = "auto"` 或 CPU 列表，`[qemu] binary` 是虚拟机默认用的 QEMU（完整路径）；拒绝未知字段；kilnd 按文件元数据缓存解析结果，变更后重新读取，有错误时计划报 `host.invalid_config`。关机等待与沙箱选项见[宿主机配置](CONFIG.md#宿主机配置hosttoml)。
- **只检查字段本身**，与宿主机有关的检查由计划引擎负责。字段校验包括：
  - 名称、ID、序列号、MAC、PCI 地址、USB ID、端口转发、分辨率的格式；
  - vCPU 上限 255、内存下限 128M；
  - 绑核数量与 vCPU 数一致；
  - 设备 ID 唯一，且不能以 `kiln-` 开头；
  - 选项之间的冲突，如 BIOS 不能开安全启动、`aio = "native"` 需要 `cache = "none"`。

### 宿主机探测（kiln-hostinfo）

- **读取来源**：`/proc`、`/sys`、`/dev/kvm`、QEMU 固件描述文件（`/usr/share/qemu/firmware`，可被 `/etc/qemu/firmware` 同名文件覆盖，空文件表示屏蔽）和 `/etc/qemu/bridge.conf`（`allow`、`deny`、`include` 都读，`include` 的文件只读一次）。
- **读取内容**：
  - CPU：厂商、型号、关键标志、SMT 开关状态、每个逻辑 CPU 的核、SMT 兄弟、L3 域、首选核排名、调频策略；
  - 时钟源：当前使用的和内核可用的时钟源（TSC 被判定不稳定时不在可用列表里）；
  - 内存与 2M 大页；
  - KVM 模块参数；
  - IOMMU 组；
  - PCI 设备（类别、驱动、IOMMU 组、是否为启动显卡、宿主机正在怎样使用它：亮着的显示器、挂载的分区或交换区、默认路由的网卡；装了 pci.ids 数据库（hwdata）时另有厂商和设备名称，只用于显示）；
  - USB 设备；
  - 网桥：`/sys/class/net/` 下带 `bridge/` 的接口，是否启用、接了哪些接口，以及 bridge.conf 是否允许虚拟机接上去（`deny` 优先于 `allow`，和 qemu-bridge-helper 的判断一致）；
  - 内核版本和少数相关的内核启动参数；`nohz_full` 和 `isolcpus` 实际生效的 CPU（内核不支持 `nohz_full` 时为空）。
- **不记录的内容**：USB 序列号；内核启动参数里与虚拟机无关的项（如根分区）。
- **读不到的项留空**，原因记在 `problems` 里，探测本身不会失败。可以指定根目录，测试用假目录树。

### 计划引擎（kiln-plan）

- **纯函数**：配置 + 宿主机信息 + 计划上下文（程序路径、宿主机设置、CPU 占用和当前布局） → 计划。不读文件、不取时间、不用随机数。
- **计划内容**：
  - 资源（QEMU 和辅助进程要的宿主机上的东西，见下面「计划格式」）；
  - QEMU 参数（结构化，每个参数有唯一 ID 和来源，Kiln 生成的资源引用在交付时解析，用户额外参数中的路径由用户负责）和环境变量（只有 `TZ`）；
  - 辅助进程（swtpm），可带 `ready`：它就绪后创建的 socket 资源，kilnd 等它出现再启动 QEMU；
  - 宿主机改动（带规划时看到的当前值）；
  - 绑核（模式、每个 vCPU 的 CPU、其他线程的 CPU、共享池、运行期间占用的 CPU、宿主机保留的 CPU）；
  - 解析后的身份；
  - 待运行的插件；
  - 提示（info / warn / error，带稳定代码）。
- **可启动条件**：有 error 级提示时 `ok = false`。预览不会预留 CPU 或设备，实际启动时重新规划并校验资源。
- **主要规则**：
  - **QEMU 启动方式**：始终 `-S` 暂停启动、`-nodefaults`、`-display none`、`-action shutdown=pause,panic=pause`（客户机关机或崩溃时 QEMU 只暂停，kilnd 读出原因再让它退出），QMP 和 VNC 都走 socket 资源（`socket:qmp`、`socket:vnc`）。
  - **设备布局**：每个 PCIe 设备独占一个 root port（从 0x02 槽起，每槽 8 个功能），另留 2 个空端口供热插拔；同一物理槽的直通功能合成一个多功能设备。
  - **固件**：按固件描述文件挑选：要安全启动时选带 `secure-boot` 的；模板未预置密钥时给出警告；需要 SMM 时开启 `smm=on`。
  - **Hyper-V**：使用 QEMU 推荐的 Windows 优化项；宿主机开启 AVIC/APICv 时加 `hv-avic`；排除某一项时，依赖它的项一并排除。
  - **CPU 分配**（宿主机统一分配）：
    - 保留：`reserved = "auto"` 时每个 L3 缓存域留编号最小的物理核（含超线程兄弟）；
    - `exclusive`（默认）：从既不保留、也没被其他运行中虚拟机占用的物理核里整核分配，优先同一个 L3 域、优先排名高的核；客户机每核线程数为 1 或等于宿主机的；核不够、读不到拓扑或线程数对不齐时报错，提示里列出谁占用了哪些核；
    - `shared`：vCPU 不绑定，所有 QEMU 线程在共享池（在线 CPU 减去保留和占用的）里浮动；共享池为空时报错；
    - `none`：不绑核；
    - CPU 列表：和其他虚拟机占用的 CPU 冲突时报错，用到保留的 CPU 时警告；
    - QEMU 其他线程：`exclusive` 和 CPU 列表默认放在保留的核上，优先和 vCPU 同一个 L3 域；
    - 隔离宿主机和中断迁移让开这台虚拟机占用的全部 CPU（包括没用上的超线程兄弟）；
    - 其他虚拟机占用的 CPU 由 kilnd 通过 `PlanContext.held` 传入，计划引擎仍是纯函数；提示里说明分配结果和原因。
  - **USB 控制器**：每台虚拟机默认有一个 `qemu-xhci`（ID `kiln-xhci`），`[controllers] usb = false` 去掉；去掉时不能配置 `[[usb]]` 或 VNC 触控板（字段校验报错）。
  - **磁盘 IO 线程**：每个 virtio 磁盘默认一个 `-object iothread`（ID `kiln-io-<磁盘 ID>`），`virtio-blk-pci` 用 `iothread=` 关联；其他总线写 `iothread = "on"` 报错；没有 `cpu.iothread_cpus` 时 IO 线程和 QEMU 其他线程在一起，写了则由 kilnd 通过 `query-iothreads` 找到线程并绑过去。
  - **时钟**（`[clock]`，每项默认 `auto`）：
    - 计时来源：Windows 有 Hyper-V 时钟时用 `hv-time`，没有时用 TSC，其他系统用 kvmclock；
    - 用 TSC 计时时：开 `invtsc`（宿主机没有恒定 TSC 报错）、关 HPET 和 kvmclock、`kvm-pit` 丢弃丢失的节拍、RTC `driftfix=slew`、不开 `hv-time`；没绑核或没固定调频时警告；
    - `invtsc` 在宿主机内核判定 TSC 不稳定（时钟源列表里没有 `tsc`）时默认不开，并说明原因；
    - `tsc_frequency` 默认不指定，由 KVM 取宿主机的值；指定时以 Hz 传给 QEMU；
    - `rtc_timezone`（tz 数据库名称，如 `Asia/Shanghai`）：RTC 从 `localtime` 开始时，QEMU 以这个 `TZ` 运行（记在计划的 `qemu.env.TZ`，插件不能改），客户机的 RTC 就按这个时区而不是宿主机的；RTC 从 `utc` 开始时警告没用上（`clock.timezone_unused`），宿主机没有这个时区时报错（`clock.timezone_unknown`）；
    - 矛盾的组合报错；`clock.summary` 提示列出实际取值。
  - **CPU 选项**：`host` 型号加 `migratable=off`；`invtsc` 仅在宿主机有恒定 TSC 时开启；AMD 且客户机有超线程时开启 `topoext`。
  - **ACPI 表**：每个 `[[acpi_table]]` 生成一个 `-acpitable file=…`（ID `acpitable<序号>`）。
  - **直通检查**：设备不存在、IOMMU 未开启、同组设备没有全部列出、桥设备，都报错；启动显卡给出警告；宿主机正在用的设备报错（`pci.host_in_use`），写了 `force = true` 或 `[lifecycle] services` 时改为警告；驱动不是 vfio-pci 的设备列为 `vfio_bind` 改动。
  - **宿主机服务**：`[lifecycle] services` 的每一项列为 `service` 改动，排在最前；宿主机上没有这个单元时警告（`service.not_found`，由 kilnd 检查），启动时跳过它。
  - **参数组**：带 `with` 的 `[[qemu.arg]]` 只在启动时要求了这一组才进计划（`qemu.arg_sets`），没带的提示一句（`qemu.arg_sets_left_out`）。
  - **宿主机调优**：即使 `halt_poll_ns` 或调频策略已经是目标值，计划仍列出这些需求，便于多台虚拟机共享改动并在最后一台退出后还原。
  - **身份**：每个值由 SHA-256(种子 ‖ `kiln-identity-v1:` ‖ 标签) 派生，配置里写明的值优先。计划的 `identity` 是 Kiln 算出的这些值和配置要的品牌；客户机实际看到的从最终的 QEMU 参数里读（`Plan::guest_identity()`），`kiln plan` 显示的是后者。
  - **品牌**：`identity.brand` 必须是这台虚拟机的某个插件在清单的 `brands` 里列出的，否则计划报错（`identity.brand_unknown`），插件都不运行。有插件这次被跳过，或有插件打不开时不检查。
- **计划格式**：带 `plan_version`（当前为 2），已分配 ID 时带 `vm_id`。每个 QEMU 参数和每项宿主机改动都有唯一 ID 和来源；所有计划类型拒绝未知字段。
  - **资源**（`resources`，种类见 [PLUGINS.md](PLUGINS.md) §5）：`image`（带 `backing` 指向下一层）、`file`、`tap`、`vfio_group`（每个 IOMMU 组一个）、`usb_device`、`socket`、`state_file`、`state_dir`。资源 ID 是字母、数字和 `.` `_` `-` `:`，不以 `.` 开头，最长 48 字节。
  - **引用**：选项的值整体为 `@{资源ID}` 时是引用；`@@{` 表示文字 `@{`；其他以 `@{` 开头的值是错误（`qemu.arg_bad_value`、`qemu.extra_args`）。引用不存在的资源、或引用 `vfio_group`、`usb_device` 时计划报错。
  - 计划里没有 kilnd 自己的路径：实例目录、存储目录由 kilnd 决定。
- **插件协议**（详见 [PLUGINS.md](PLUGINS.md)）：
  - 插件从 stdin 读入 `{plan_version, plugin, config, host, plan, assets_dir}`，向 stdout 写出 `{plan, warnings}`，即修改后的完整计划。
  - kilnd 比对前后差异，自动标注来源（`plugin:<名称>`、`kiln+plugin:<名称>`），插件删除的项记为提示。
  - 插件可在规则内修改 QEMU 参数和已知种类的宿主机改动，也可追加来自自身 `assets/` 的 `file` 资源。已有资源、虚拟机 ID 和控制通道都受保护。
  - 默认安全规则：受保护参数（`name`、`S`、`nodefaults`、`no-user-config`、`action`、`qmp`、`vnc`、`sandbox`）、禁止的选项（`-qmp`、`-monitor`、`-daemonize`、`-set`、`-action` 等）、插件新增或修改的选项还须在 [白名单](PLUGINS.md#12-插件限制与如何修改) 内，值不能用 JSON，新文件引用只能指向本插件本次追加的 `file` 资源。
  - 违反任何一条，这个插件的结果整体被拒绝。
  - 协议的 JSON Schema 由 `cargo xtask codegen` 生成：`api/plugin-input.v2.schema.json`、`api/plugin-output.v2.schema.json`。
  - 文档用的接口示例 `docs/plugin-examples/input.json`、`output.json` 也由 `cargo xtask codegen` 生成：用示例配置和宿主机生成计划，再实际运行 asset-tag 插件（需要 python3）。

## 9. 文件与路径

| 路径 | 说明 |
| :--- | :--- |
| `/run/kiln/kilnd.sock` | 守护进程 socket（0660 root:kiln） |
| `/etc/kiln/host.toml` | 可选的宿主机配置，格式版本为 1 |
| `/var/lib/kiln/journal/` | 宿主机改动的回滚日志 |
| `/etc/kiln/vms/<名称>.toml` | 虚拟机配置 |
| `/usr/lib/kiln/plugins/<名称>/` | 已安装的计划插件（`plugin.toml`、入口程序、`assets/`） |
| `/var/lib/kiln/vms/<ID>/` | 每台虚拟机的存储目录（0711）：`nvram.fd`（UEFI 变量）、`tpm/`（归 QEMU 的用户）、`history/`、`identities.json`、`snapshots/`、`logs/`（0700）、`events.jsonl`、`desired.json`、`last-exit.json` |
| `/var/lib/kiln/vms/<ID>/snapshots/<id>/` | 快照记录：`meta.json` 和拍快照时的固件状态副本（`state/`：`nvram.fd`、`tpm/`）；磁盘数据在镜像自己的内部快照里 |
| `/run/kiln/instances/<ID>/` | 这次运行的 kilnd 文件：`runtime.json`、`files/`（复制给 QEMU 的 ACPI 表和 ROM）；0711 |
| `/run/kiln/instances/<ID>/qemu/` | QMP、VNC、swtpm socket（`<资源 ID>.sock`）；0700，归 QEMU 的用户，是它在运行目录里唯一能写的地方 |
| `/var/log/kiln/audit.log` | 审计日志（0600，目录 0700），轮转后的 `audit.log.1` … `.4` |
| `~/.config/kiln/gateway-token` | 网关令牌（600） |
| `packaging/systemd/kilnd.socket` / `kilnd.service` | 系统单元，由 socket 激活，启用 `kilnd.service` 后开机即启动（开机自启要它，在 `network-online.target` 之后）；`Restart=on-failure`；`KillMode=process`、`TimeoutStopSec=10min`；建 `/etc/kiln`（`ConfigurationDirectory`）、`/var/lib/kiln`（0711）、`/var/log/kiln`（0700）；带 systemd 沙箱（§4） |
| `packaging/systemd/kiln-gateway.service` | 用户单元 |
| `packaging/gpu-handoff/` | 显卡切换脚本 `kiln-gpu-handoff`（装到 `/usr/bin`）和它的服务 `kiln-gpu-handoff.service`，虚拟机配置里写了才会运行，见 [GPU_HANDOFF.md](GPU_HANDOFF.md) |
| `packaging/sysusers.d/kiln.conf` | 创建 `kiln` 组、插件专用用户 `kiln-plugin`、QEMU 专用用户 `kiln-qemu`（加入 `kvm` 组） |
| `packaging/arch/PKGBUILD` | Arch Linux 包：从发布标签取源码，先构建网页（`npm ci --ignore-scripts`，关掉 Carbon 的遥测）再构建三个程序，`check()` 跑全部测试；装 `kilnd`、`kiln`、`kiln-gateway`、显卡切换脚本、系统和用户单元、sysusers 文件、空的插件目录 `/usr/lib/kiln/plugins` 和文档。依赖 `qemu-system-x86`、`qemu-img`、`swtpm`、`iproute2`、`kmod`、`systemd`，可选 `edk2-ovmf`。采用 `Apache-2.0` 许可证 |

## 10. 验证

常用命令见 [README 检查](../README.zh-CN.md#检查)，CI 的实际步骤见 [ci.yml](../.github/workflows/ci.yml)。从仓库根目录运行 Rust 测试。前端检查前需要安装 `web` 的依赖。

| 验证内容 | 运行条件 |
| :--- | :--- |
| 生成文件 | `cargo xtask codegen --check` 会实际运行 Python 示例插件 |
| 插件示例 | 准备 Python 3、jq 和 Go。`KILN_REQUIRE_EXAMPLES=1` 要求示例依赖齐全 |
| QMP 与进程接管 | 使用 QEMU 和 swtpm，需要能创建本地 Unix socket。`KILN_REQUIRE_QEMU=1` 要求安装相关程序 |
| KVM API 测试 | `KILN_REQUIRE_KVM=1` 要求可访问 `/dev/kvm` |
| 真实 Linux 客户机 | `KILN_TEST_IMAGE` 指向符合 [guest.rs](../crates/kilnd/tests/guest.rs) 要求的镜像，测试用临时覆盖层。未设置时跳过 |
| 计划快照 | 先看差异，确认预期变化后才用 `INSTA_UPDATE=always cargo test -p kiln-plan` 更新快照 |

### 测试覆盖

- **虚拟机与宿主机测试**
  - 配置：解析、默认值、未知字段、逐字段校验、格式迁移、保留注释写入种子；
  - 宿主机探测：在假目录树上验证 CPU 拓扑、KVM、IOMMU、PCI、USB、固件描述文件的读取与覆盖规则；
  - 计划：Win11、最小 Linux 两份配置在本机宿主机快照上的计划快照，Win11 在小型 Intel 宿主机上的错误清单，Win11 基准启动参数对照，计划可重复性；
  - 插件规则：按差异标注来源、受保护参数、禁止的选项、`-set`、JSON 形式、资源路径越界、不可修改的计划部分、未知的宿主机改动种类；
  - 插件运行：清单校验、文件信任检查（可写、符号链接）、环境变量、断网（只剩回环接口）、失败与超时、输出超限、残留子进程被清理、资源路径规范化（`..`、符号链接）；自带的 `kilnd.service` 放行插件的隔离；
  - 仓库内插件：`plugins/` 下每个插件的全部测试用例，以及安装后按 kilnd 的方式运行；
  - 示例插件：Rust 版由自己的测试运行，Go 版在测试中现场构建，jq 版直接运行，三者结果一致；CI 中设置 `KILN_REQUIRE_EXAMPLES=1`，缺少 python3、jq 或 go 时失败而不是跳过；不确定的插件会被测试识别；`docs/PLUGINS.md` 附录里的代码与仓库文件逐字一致，§8.1 维护索引里的文件和符号都存在；
  - QMP 客户端：假服务端上的乱序回复、错误回复、事件、断开连接、非 QMP 对端；真实 QEMU（`-S` 启动）上的状态、vCPU 线程、继续、暂停、重置、命令被拒、退出，以及第一个客户端离开后新客户端能接管；CI 安装 QEMU 和 swtpm 并设置 `KILN_REQUIRE_QEMU=1`，缺少时失败而不是跳过；
  - API 端到端（真实 KVM，无 KVM 时跳过）：保存配置、启动、事件流（含新订阅者先收到当前状态）、重复启动 409、暂停继续重置、USB 请求的各种错误、无客户机系统时关机超时转强制、再次启动、kilnd 停止时事件流结束；
  - 接管验收（真实 KVM，无 KVM 时跳过）：启动真实的 `kilnd` 程序并开机，`SIGKILL` 杀掉 kilnd 后 QEMU 继续运行；新 kilnd 接管同一个 QEMU 进程，关机后运行记录清除；
  - USB 热插拔：按 ID 接入不存在的设备、列出、重复接入被拒绝、移除并等到事件、不能移除非 USB 设备、没有控制器时的提示；`[controllers] usb` 开关与冲突；
  - 接管：放手后新的 `Machines` 接管同一个 QEMU 和 swtpm，事件、暂停继续、停止都正常，停止后记录删除、swtpm 退出；QEMU 已退出的记录被清理；QMP 客户端 `close()` 后下一个客户端能连上、客户机继续运行；
  - 磁盘 IO 线程：virtio 默认有、可关、SATA 没有、其他总线强开报错、`iothread_cpus`；真实 QEMU 上 IO 线程绑到指定 CPU；真实 Debian 带 IO 线程正常开关机；
  - 时钟：Windows 有无 Hyper-V、显式 TSC 频率、用 TSC 时去掉 hv-time、矛盾报错、宿主机 TSC 不稳定、调频和绑核警告、Linux 默认；`[clock]` 的解析与频率写法；
  - CPU 分配：默认保留（两个 L3 域各留一个核）、独占虚拟机整核分配且互不重叠、共享池、核不够时报错并列出占用者、CPU 列表冲突与用到保留核、手动保留；旧版本文件迁移时保留注释；
  - 启动与电源操作（无客户机系统的 QEMU）：按 `placement` 把每个 vCPU 线程绑到指定 CPU、其他线程绑到 emulator CPU；两台虚拟机的计划分到同一批 CPU 时后启动的被拒绝；独占虚拟机启动、停止时共享虚拟机被挪到新的共享池；暂停、继续、重置；强制停止后进程被回收、可以再次启动；没有系统响应电源键时超时后强制停止；拒绝有错误的计划；QEMU 拒绝参数时报出它自己的错误信息且不留下进程；swtpm 先就绪、随 QEMU 一起退出；
  - 真实客户机（需设置 `KILN_TEST_IMAGE`，CI 不运行）：用 Debian 13 官方云镜像，按配置生成计划、启动、等到登录提示、按电源键，客户机自行关机；带 `-no-shutdown` 时（客户机关机后 QEMU 只暂停、不退出），kilnd 收到 QMP 的 `SHUTDOWN` 事件后让 QEMU 退出，仍算正常关机；
  - 宿主机改动（`kiln-exec`，假的 sysfs 目录树 + 假内核 + 假 systemd）：执行和还原；每个写入位置分别注入失败和中途被杀，之后还原到逐字节相同；别人改过的值保留并警告；宿主机重启后的日志作废；VFIO 换驱动和换回、设备被宿主机进程打开时拒绝；中断移不动时跳过；单元的 `AllowedCPUs`；换驱动前发现宿主机还在用设备；看不到其他用户的进程时警告；服务的打开、关闭、失败和中途被杀；用户级 systemd 上真实建 scope、真实启停服务；
  - 显卡切换脚本（假的显卡和命令）：放开再还给桌面、动手前拒绝、中途失败时还原并说出最初的原因；
  - 高危设备：探测正在显示的显卡、挂载和交换区所在的存储、默认路由的网卡（这台电脑上与实际一致）；直通它们报错，`force = true` 时警告；
  - 多台虚拟机（真实 QEMU + 假宿主机）：共享改动合并、KVM 参数冲突被拒、一台停止后保留另一台需要的、kilnd 重启后保留、全部停止后还原；启动失败（改动做不成、QEMU 出错）时全部还原；服务先开后关、打不开时照常启动、多台共用、kilnd 重启后不重开、关得慢时不误报没关机；
  - 运行中调整（真实 QEMU + 假宿主机）：移动 vCPU、改优先级、开关宿主机调优、运行记录随之更新、要重启的改动被拒、占用别的虚拟机的核被拒；API 上的 `restart_needed`、保存后配置保留其余内容、非法值 422；`Tune` 写回配置时保留注释；独占虚拟机调整时保留现在的核；
  - 内核参数与 BIOS 建议：`nohz_full`、`rcu_nocbs`、`iommu=pt`、Intel 的 `intel_iommu=on`、已设置时不再建议、`isolcpus` 只说明或警告、内核不支持 `nohz_full`、没开硬件虚拟化；
  - 配置格式 schema 2：拆分 `[tuning]`、开关写成 on/off、`pin = "auto"` 等于默认；
  - 守护进程：真实 socket 上的配置保存、校验失败 422、计划与预览、宿主机信息。
  - 审计日志：改东西的请求和被拒绝的调用者都有记录、读请求和查审计本身不记、按虚拟机筛选、新的在前跨轮转文件、文件权限 0600、超过上限轮转、命令行可以留空；
  - `kiln` 的输出：没人读时安静结束，写不出去时说明原因；
  - 计划 v2：资源 ID 和引用的写法、`@@{` 转义、设备资源不能写进参数、每个 IOMMU 组一个资源、底层盘链、插件只能加 `file` 资源；QEMU 选项规范化（`--qmp` 即 `-qmp`）、`extra_args` 和插件里的禁止选项；
  - 资源执行器：每种资源的交付和释放，失败时按相反顺序释放，socket 路径长度，运行目录被占用时拒绝；
  - 存储与生命周期：ID 自动写入、保留、不能改、不能重复；旧布局迁移（中途中断后接着搬、新旧两边都有时报错）；快照只回滚客户机状态；事件写进 `events.jsonl`；每次运行的日志保留最近 10 次、按实际文件查找；新开机只自启 `autostart` 的并按顺序；同一次开机里发现停掉的；崩溃重启次数上限；
  - 身份：序号不变、配置历史被清理后仍在、从历史导入时的顺序和时间、手工改过的文件、记录文件读不了时保存照常；真实 socket 上新建、换回、没有的品牌、插件失败；运行中更换后，正在用的和下次用的分开显示；
  - 接管（真实 QEMU 或替身进程）：0.7 的 v1 记录、管不了的记录进入失联、失联的按进程身份强制停止并释放、读不懂的计划降级管理且停止后还原宿主机改动、失联的旧虚拟机的配置删掉后同名新建互不影响；退出原因（强制停止、QEMU 被 SIGKILL）写进 `last-exit.json`；
  - 共享 CPU 池按测试进程可用的核验证让出和归还。运行中断开真实 QEMU 的 QMP 连接，验证资源保留、同一进程重连、再次失联时强停。暂停和继续分别检查超时。
  - `kiln bench`：`/proc/interrupts` 解析与差值、请求校验（被虚拟机占用和不在线的核跳过、没有可测的核时报错、参数范围），在一个核上实测 1 秒。
- **基础服务测试**：
  - 调用者校验规则；
  - 真实 Unix socket 上的健康 / 版本 / 身份查询、403 和 404；
  - socket 文件替换规则与权限；
  - 令牌文件的创建、权限与轮换；
  - 会话过期与数量上限；
  - Host / Origin 规则；
  - 网关对接真实 kilnd 的完整登录与转发流程；
  - OpenAPI 一致性。

### 真机验收

[M1 至 M5 的历史记录](MILESTONES.md)列出测试环境和结果。v0.8.1 已在 Win11 上验证升级和崩溃后接管、迁移、关机还原。模拟 boot ID 的自动化测试不覆盖宿主机实际重启，**开机自启仍待真机验收**。

## 11. 已知限制

网页的路径选择控件尚未完成。改名、克隆、导入导出和运行中更换光盘仍在规划中。详见[项目进度](ROADMAP.md)。
