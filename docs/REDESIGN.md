# Kiln 后端重构设计与实现差异

[文档导航](INDEX.md) · [现行规范](PROJECT_SPEC.md) · [架构](ARCHITECTURE.md) · [剩余工作](ROADMAP.md#3-验收与遗留项)

这是基于 v0.7.0（`ade75d2`）的设计记录。v0.8.0 已实现主要功能，v0.8.1 验证了 Win11 的迁移、接管与还原。开机自启仍待真机验收。第 4 节区分原设计和实际采用的类型，第 6 节列的是验证目标。

## 实施决定
- 内部一律按虚拟机 ID 作键（运行中的虚拟机、占用的核、回滚日志、scope），名称只在 API 和命令行上翻译成 ID。0.7 留下的运行记录按名称反查 ID，回滚日志仍按名称。
- 计划固定带 `-action shutdown=pause,panic=pause`（受保护参数，`-action` 为禁止的选项），kilnd 不在时客户机关机或崩溃的原因也不会丢；新增退出原因 `external_stop`（外部信号），不算崩溃。
- 禁止的选项对 `[qemu] extra_args` 也适用；QEMU 选项是规范化的 `Flag` 类型，`--x` 按 `-x` 处理。
- 资源 ID 最长 48 字节；以 `@{` 开头而不是完整引用的值是错误。
- 日志接口是 `GET /v1/vms/{name}/logs` 和 `GET /v1/vms/{name}/logs/{run}/{process}`；只读实际存在的日志文件。
- `kilnd.service` 还加了 `After=network-online.target`；开机自启失败置为停止，不重试。

## 0. 目标

下表描述重构前的问题。

| # | 根因 | v0.7.0 的表现 |
| :-- | :-- | :-- |
| A | 计划和执行之间没有中间表示 | kilnd 从 QEMU 参数字符串里反推要打开的文件、要建的 tap、运行目录；计划显示的命令和实际执行的不一样 |
| B | 没有「期望状态 + 对账」 | 接管失败会还原仍在运行的虚拟机的宿主机改动；崩溃和关机分不清；没有自启、没有崩溃重启 |
| C | 虚拟机按名字存放 | 删除后同名重建继承旧的 UEFI 变量、TPM 和快照；不能改名、克隆 |
| D | 契约用字符串表达 | 状态码靠匹配中文报错；来源、端口转发是拼起来的字符串；业务逻辑堆在 `api.rs` |

**原设计范围**。串口、USB 回插和导出等功能另行安排，当前状态见[路线图](ROADMAP.md)；前端只做最小适配，保证能编译、能用；客户机零侵入、不做反检测、TSC 只检测等约束不变。

---

## 1. 计划 v2：资源 + 参数（解决 A）

### 1.1 原则

- **计划是完整的**：kilnd 执行时不再改参数，不再从参数里推断意图。计划里写着的就是要执行的。
- **资源交付**。Kiln 管理的宿主机文件、设备、网卡和 socket 都是资源，参数里只用资源引用。kilnd 按资源类型准备好（打开文件、建 tap、授权设备），再把引用换成 fd 号或路径。用户额外参数里自行指定的文件路径需要 QEMU 用户能直接访问。
- **实例的目录布局属于 kilnd**：计划里不出现 `/run/kiln/...`、`/var/lib/kiln/...` 这样的绝对路径，只有资源引用。`PlanContext` 不再需要 `state_dir`、`run_dir`，计划更纯，换个目录也不用重算。

### 1.2 结构

```text
Plan v2
├─ plan_version: 2
├─ vm: 名称，vm_id: 可选的虚拟机 ID
├─ resources: [Resource]          新增：带 ID 的资源清单
├─ qemu: { binary, args: [Arg], env: { TZ? }, qmp, vnc? }
├─ helpers: [Helper]              swtpm 等，args 同样用资源引用
├─ host_changes, placement, identity, plugins, notes, ok   不变
└─ （删除）prepare、qemu.argv、qemu.timezone
```

每个资源有唯一的 `id`。实际采用的八种资源及交付方式见[插件协议的资源表](PLUGINS.md#资源)，字段定义见 [Resource](../crates/kiln-plan/src/resources.rs)。草案中的 `state` 已拆为 `state_file` 和 `state_dir`。

- **引用写法**：选项的值整体为 `@{资源ID}` 时是引用，例如 `filename=@{disk0}`、`fd=@{net0}`。字面上以 `@{` 开头的值写成 `@@{`。引用只能占一个选项的整个值，不能和别的文字拼在一起。Rust 里 `Opt` 的值是 `enum OptValue { Text(String), Resource(ResourceId) }`，字符串写法只在 JSON/命令行这一层解析一次。
- **环境变量**：`qemu.env` 是有限的几个键（现在只有 `TZ`），时区由此表达，不再是专门的字段。
- **qcow2 底层盘链**：宿主机探测（kiln-hostinfo）读出配置里每个 qcow2 镜像的底层盘链。计划给每一层生成一个 `image` 资源和对应的 `-blockdev`。kilnd 启动前核对链有没有变，变了就拒绝，并提示重新生成计划，不再在执行时现补参数。
- **实际执行的命令**：kilnd 将最终 argv 保存在 `runtime.json`。`kiln vm status` 和 `VmStatus` 提供状态、进程、CPU 布局、运行时长和上次退出信息，不返回完整 argv。

### 1.3 kilnd 的执行器

[资源执行器](../crates/kilnd/src/machines/resources/)按类型分模块，由 kilnd 统一交付和释放。

1. 交付全部资源；
2. 把引用换成交付结果，渲染 argv；
3. 启动 helper，再启动 QEMU；
4. 任何一步失败，按相反顺序释放已交付的资源。

### 1.4 插件协议 v2

- 插件拿到并交回 plan v2。可以改 `qemu.args`、`host_changes`；**可以新加 `file` 资源，但路径只能在插件自己的 `assets/` 里**；其他资源种类、`env`、`resources` 里已有的项都不能改。
- 插件新增或修改的参数受[选项白名单和路径检查](PLUGINS.md#12-插件限制与如何修改)约束。实际实现保留了 `PATH_KEYS` 和 `PATH_FLAGS`。插件自己新增的文件引用只能指向本轮追加的 `file` 资源。
- 插件在 `plugin.toml` 里声明 `plan_version = 2`；声明 1 的插件不会运行（现有规则）。仓库里的插件和示例一起迁移。

---

## 2. 实例与对账（解决 B）

### 2.1 概念

- **虚拟机**：配置加上它的存储目录，长期存在。
- **实例**：虚拟机的一次运行，从开始交付资源起，到 QEMU 进程确认结束、资源全部释放为止。
- **期望状态**：每台虚拟机「应该运行」还是「应该停止」，持久保存。
- **对账**：kilnd 启动时核对进程和期望状态，运行中处理退出事件。失联后才定时尝试重新连接 QMP。手工启动、自启和崩溃重启共用启动编排。

### 2.2 规则

1. **资源只在确认进程结束后释放**。判断依据是 pid 加进程启动时间（现在已经记录），不是 QMP 能不能连上。QEMU 还在运行但 QMP 连不上，进入「失联」状态：
   - 宿主机改动、设备授权、占用的核全部保留；
   - 运行中断线和重启接管都每 10 秒重试 QMP，单次握手和状态查询合计限时 5 秒，见 [项目规范 §4](PROJECT_SPEC.md#4-kilnd)。
   - 用户可以强制停止。强制停止按进程身份结束进程，确认结束后才释放资源。
2. **运行记录不会因为读不懂而被删除**。记录分两层：
   - 外层：格式版本、虚拟机 ID、进程身份、helper、已交付的资源。这一层格式稳定，只增加字段。
   - 内层：计划，按原始 JSON 存。新版本的 kilnd 读不懂旧计划时，这台虚拟机进入「降级管理」：能看状态、能关机、能强制停止，停止后能正确释放资源；不能做运行中调整。升级 kilnd 时虚拟机不用停。
3. **期望状态怎么变**：
   - `kiln vm start` → 运行；
   - `kiln vm shutdown` / `stop` → 停止；
   - 客户机自己关机 → 停止（这是客户机里的人的意图）；
   - QEMU 异常退出或客户机崩溃 → 按 `on_crash` 和重启上限决定是否重启。放弃重启或重启失败时改为停止。
4. **宿主机重启后**：kilnd 用 `/proc/sys/kernel/random/boot_id` 识别出这是新的一次开机，这时只有配置了 `autostart` 的虚拟机期望状态为运行，其余一律为停止。
5. **退出原因**：每个实例结束时记下 `ExitInfo`，包括：
   - 时间；
   - 原因：客户机关机、用户停止、强制停止、客户机崩溃、QEMU 异常退出（附退出码或信号）、原因不明；
   - QEMU 日志的最后几行。

   依据是 QMP `SHUTDOWN` 的 `reason`、`GUEST_PANICKED` 事件和进程退出状态。接管来的 QEMU 不是 kilnd 的子进程，拿不到退出码，只能靠 QMP 事件，没收到就记为「不明」。

### 2.3 配置

```toml
[lifecycle]
autostart = false          # 宿主机开机后自动启动
autostart_order = 0        # 小的先启动
autostart_delay = "0s"     # 本台启动成功后等多久再启动下一台
on_crash = "stop"          # stop | restart
restart_limit = "3/10m"    # 10 分钟内最多重启 3 次，超过就停下并报错
```

- 客户机崩溃事件需要计划里带 `pvpanic` 设备，而且客户机系统自带驱动时才有效。Kiln 不往客户机里装驱动。
- `kilnd.service` 加 `Restart=on-failure`，打包时改为 enable `kilnd.service`，不只是 socket，这样开机就会对账。宿主机关机时的 `shutdown_all` 保留。

### 2.4 日志

- 事件日志同时写进 journal（target `kiln::event`）和虚拟机存储目录下的 `events.jsonl`（轮转）。内存里仍保留最近的，供事件流使用。
- 每个实例的 QEMU 日志、swtpm 日志存到虚拟机存储目录 `logs/`，按实例编号保留最近 10 份。
- `kiln vm logs <名称>` 列出运行，`kiln vm logs <名称> latest` 查看最近一次 QEMU 日志。接口见[运行与设备](PROJECT_SPEC.md#运行与设备)。

---

## 3. 存储：虚拟机有自己的 ID（解决 C）

- **ID**：每台虚拟机有一个 Kiln 内部 ID（UUID）。它和给客户机看的 `identity.uuid` 无关：Win11 沿用旧 UUID 不受影响。第一次保存时自动写进配置：`id = "…"`，和 `identity.seed` 的写法一样。
- **布局**：

```text
/etc/kiln/vms/<名称>.toml          文件名必须与配置里的 name 一致
/var/lib/kiln/vms/<ID>/
├─ nvram.fd                         UEFI 变量
├─ tpm/                             TPM 状态
├─ history/                         配置历史
├─ snapshots/                       快照
├─ logs/                            QEMU、swtpm 日志（按实例）
├─ events.jsonl                     事件日志
├─ desired.json                    期望状态
└─ last-exit.json                  上次退出信息
/run/kiln/instances/<ID>/           实例：运行记录、socket、拷给 QEMU 的文件
```

- 删除操作移走配置并保留历史、磁盘和存储目录。同名新建默认使用新 ID。
- 复制配置时移除 `id`，为新虚拟机生成独立身份时也应移除 `identity.seed` 并检查手工设置的 UUID、MAC 和磁盘路径。已知归属的副本会被拒绝，无法确定归属时两份都报错。
- 改名、克隆、导出导入和可选删除整个存储目录都属于原设计的扩展设想，当前没有对应命令。只改文件名会导致配置校验失败。

---

## 4. 契约与错误（解决 D）

**已落地与兼容性取舍**。下文列出原设计目标。为保留现有 TOML、计划 v2、插件和客户端的线格式与旧记录读取能力，以下各项采用内部类型化、线格式兼容的做法：

| 原设计 | 实际实现 |
| :--- | :--- |
| `Vec<ArgSource>` | 内部用 `Sources(Vec<ArgSource>)`（`kiln-plan/src/source.rs`），线格式仍按 `+` 串联 |
| `Vec<PortForward>` | `PortForward` 在反序列化时一次性解析校验，线格式仍为字符串列表 |
| `enum ArgEdit` | 线格式保留原结构体以一次返回全部字段问题；校验后转为 `kiln_spec::checked::ArgEdit`（`Add` / `Change` / `Remove`）进入计划 |
| bench 调度对象 | 内部用 `Scheduling` 枚举（`Normal` / `Fifo { priority }`），线格式仍为 `"normal"` / `"fifo <p>"` |

提示码已拆分为 `plugin.skipped` 与 `plugin.skip_unused`。名称（`VmName`）、USB ID（`UsbId`）、USB 控制器总线（`UsbBus`）及磁盘格式/块设备判断（`Disk::effective_format`、`Disk::is_block_device`）已统一。宿主机运行期读取（`boot_id`、在线 CPU、时钟源、中断、`/proc/stat`、块设备容量、cgroup、进程状态与启动时间、线程列表）已收敛到 `kiln_hostinfo::runtime`（认 `root`，真实 PID 与权限检查传入 `/`）。事件日志改为后台单线程顺序写盘，快照文件操作移入 `spawn_blocking`，同步外部命令（`ip`、`systemctl`）走 `tool::run_sync` 并在超时后终止且回收子进程。保存配置、建盘、保存 `host.toml`、电源操作、运行中调整和 USB 插拔的事件日志与控制编排已迁入各自领域模块。以下各项按原设计目标阅读。


- **错误**：
  - 每个领域一个错误枚举，例如 `StoreError`、`StartError`、`ControlError`、`UsbError`、`DiskError`；
  - 统一实现 `ApiError`，给出状态码、`ErrorCode` 和人读的说明；
  - `ErrorCode` 是 kiln-api 里的一个枚举（snake_case），进 OpenAPI；
  - 说明文字只给人看，代码里不再匹配文字。
- **提示**：级别和 code 在产生时就定好，不再从文案推断。例如 `plugin.skipped` 和 `plugin.skip_unused` 分成两个 code。
- **类型代替字符串**：
  - 参数来源：`Vec<ArgSource>`，`enum ArgSource { Kiln, Config, Once, Plugin(String) }`；
  - 端口转发：`Vec<PortForward>`，TOML 里仍然写字符串，由 serde 解析；
  - 参数改动：`enum ArgEdit { Change, Remove, Add }`；
  - CPU 集合统一用 cpulist 字符串（`"0-3,8"`）；「第几个 vCPU 在哪个核」这种按顺序的映射用数组；
  - bench 的调度方式：`{ policy, priority }`。
- **HTTP 层**：
  - `api.rs` 按资源拆成 `api/{vms,machines,host,snapshots,usb,disks,audit,fs}.rs`，只做参数解析、调用领域代码、映射错误；
  - 可以省略的请求体统一用一个提取器，Content-Type 和错误返回一致；
  - 事件日志的文案放回领域代码，所以不管请求从哪来，都会记日志。
- **宿主机信息**：所有 `/sys`、`/proc` 的读取收进 kiln-hostinfo，并且都认 `host_root`。这包括时钟源、meminfo、在线 CPU、网桥 ACL、VFIO 和 USB 节点、时区数据、镜像的底层盘链。kilnd 不再自己读。
- **async 里不阻塞**：
  - host.toml 按修改时间缓存在 `Daemon` 里；
  - 审计记录交给专门的写入任务；
  - 其余文件操作放进 `spawn_blocking`；
  - 模块级的 `static` 状态（写锁、QEMU 版本缓存）移进 `Daemon`；
  - 版本缓存按 (路径, 修改时间) 做键，失败的结果不缓存。
- **外部命令**：一个 `run_tool(cmd, timeout) -> Result<Output, ToolError>`，`qemu-img`、`qemu --version` 都用它，超时的提示文案由常量生成。

---

## 5. 迁移

- **配置**：`id` 和 `[lifecycle]` 都是可选的新字段，`schema` 仍为 2。`id` 在第一次保存或第一次迁移时自动写入，并保留注释。
- **存储布局**：kilnd 启动时逐台迁移：分配 ID，把 `<state>/vms/<名称>/`、`<state>/history/<名称>/`、`<state>/snapshots/<名称>/` 移到 `<state>/vms/<ID>/` 下。
  - 逐项改名并记录结果，中途失败可以重来；
  - **正在运行的虚拟机不迁移**（swtpm 会按路径重写 TPM 文件，运行中挪目录会出错），等它停止后，在下次启动前或 kilnd 下次启动时再迁移。
- **运行中的虚拟机**：新 kilnd 按第 2.2 节第 2 条，把 v1 的运行记录接成「降级管理」，下次启动才用 v2 的计划。所以升级时 Win11 不用关。
- **插件**：仓库里的插件和示例改成 v2；第三方插件按 PLUGINS.md 的迁移说明改。
- **前端**：只做最小适配。`cargo xtask codegen` 重新生成类型，`npm run check` 报错的地方逐一改好，不加新功能。

---

## 6. 测试目标

- **计划**：快照测试全部改成 v2；资源引用、插件 v2 的规则各有测试。
- **执行器**：每种资源的交付和释放；失败时按相反顺序释放。
- **对账**，用真实 QEMU 做故障注入：
  - kilnd 在启动途中被杀；
  - QMP 被别的程序占住（失联）；
  - 运行记录里的计划读不懂（降级）；
  - QEMU 被 `kill -9`（崩溃重启和次数限制）；
  - 客户机关机；
  - 模拟宿主机重启（换一个 boot_id）后的自启。
- **存储迁移**：旧布局的目录树迁移后内容完整；中途失败后重来；运行中的虚拟机跳过。
- **验收**：第 4 步之后用命令行在 Win11 上实测：
  - 升级 kilnd 时 Win11 不停；
  - 杀掉 kilnd 后自动拉起并接管；
  - 开机自启；
  - 正常关机后宿主机改动全部还原。

---

## 7. 实施顺序

| 步 | 内容 | 依赖 |
| :-- | :-- | :-- |
| 2 | 契约与错误（第 4 节）；宿主机信息收进 kiln-hostinfo | — |
| 3 | 计划 v2、执行器、插件协议 v2（第 1 节） | 2 |
| 4 | 实例与对账、存储与迁移、日志（第 2、3、5 节） | 3 |

之后在新地基上加功能：USB 拔插后重连（同样是对账，对象是设备）、串口直通（一种新资源）、克隆、改名、导出导入、磁盘扩容、换光盘。

---

## 8. 已确定的取舍

原先待确认的四项已经落地。虚拟机 ID 写入配置，宿主机重新启动时按 `autostart` 选择虚拟机，插件文件通过资源引用交付，qcow2 底层盘链在规划时探测并在启动时核对。详见[配置与计划](PROJECT_SPEC.md#8-配置与计划)。
