# Kiln 后端重构设计（草案）

状态：**第 2–4 步已实现（v0.8.0）**；v0.8.1 在 Win11 上验收了接管与还原、数据迁移、升级和崩溃时虚拟机不停、关机后还原；开机自启待验收（2026-12-20）。基于 v0.7.0（`ade75d2`）。实现后的行为以 [PROJECT_SPEC.md](PROJECT_SPEC.md) 为准；全部验收后并入 [ARCHITECTURE.md](ARCHITECTURE.md)，本文档删除。

实现时与下文不同或更具体的地方（监督评审定的）：
- 内部一律按虚拟机 ID 作键（运行中的虚拟机、占用的核、回滚日志、scope），名称只在 API 和命令行上翻译成 ID。0.7 留下的运行记录按名称反查 ID，回滚日志仍按名称。
- 计划固定带 `-action shutdown=pause,panic=pause`（受保护参数，`-action` 为禁止的选项），kilnd 不在时客户机关机或崩溃的原因也不会丢；新增退出原因 `external_stop`（外部信号），不算崩溃。
- 禁止的选项对 `[qemu] extra_args` 也适用；QEMU 选项是规范化的 `Flag` 类型，`--x` 按 `-x` 处理。
- 资源 ID 最长 48 字节；以 `@{` 开头而不是完整引用的值是错误。
- 日志接口是 `GET /v1/vms/{name}/logs` 和 `GET /v1/vms/{name}/logs/{run}/{process}`；只读实际存在的日志文件。
- `kilnd.service` 还加了 `After=network-online.target`；开机自启失败置为停止，不重试。

## 0. 目标

从根上解决四个问题，而不是逐条修补：

| # | 根因 | 现在的症状（举例） |
| :-- | :-- | :-- |
| A | 计划和执行之间没有中间表示 | kilnd 从 QEMU 参数字符串里反推要打开的文件、要建的 tap、运行目录；计划显示的命令和实际执行的不一样 |
| B | 没有「期望状态 + 对账」 | 接管失败会还原仍在运行的虚拟机的宿主机改动；崩溃和关机分不清；没有自启、没有崩溃重启 |
| C | 虚拟机按名字存放 | 删除后同名重建继承旧的 UEFI 变量、TPM 和快照；不能改名、克隆 |
| D | 契约用字符串表达 | 状态码靠匹配中文报错；来源、端口转发是拼起来的字符串；业务逻辑堆在 `api.rs` |

**不做**：新功能（串口、USB 重连、导出等）在新地基上另做；前端只做最小适配，保证能编译、能用；客户机零侵入、不做反检测、TSC 只检测等约束不变。

---

## 1. 计划 v2：资源 + 参数（解决 A）

### 1.1 原则

- **计划是完整的**：kilnd 执行时不再改参数，不再从参数里推断意图。计划里写着的就是要执行的。
- **QEMU 不从参数里拿路径**：QEMU 需要的每个宿主机文件、设备、网卡、socket 都是一个**资源**，参数里只用资源引用。kilnd 按资源类型准备好（打开文件、建 tap、授权设备），再把引用换成 fd 号或路径。
- **实例的目录布局属于 kilnd**：计划里不出现 `/run/kiln/...`、`/var/lib/kiln/...` 这样的绝对路径，只有资源引用。`PlanContext` 不再需要 `state_dir`、`run_dir`，计划更纯，换个目录也不用重算。

### 1.2 结构

```text
Plan v2
├─ plan_version: 2
├─ vm: { id, name }
├─ resources: [Resource]          新增：带 ID 的资源清单
├─ qemu: { binary, args: [Arg], env: { TZ? } }
├─ helpers: [Helper]              swtpm 等，argv 同样用资源引用
├─ host_changes, placement, identity, plugins, notes, ok   不变
└─ （删除）prepare、qemu.argv、qemu.timezone
```

`Resource`（每个带唯一 `id`）：

| kind | 字段 | kilnd 怎么交付 | 例子 |
| :-- | :-- | :-- | :-- |
| `image` | `path`、`writable`、`format` | 打开后放进 fd set，引用换成 `/dev/fdset/N` | 磁盘、ISO，以及 qcow2 的每一层底层盘 |
| `file` | `path`、`deliver: fd \| copy` | `fd`：同上；`copy`：拷到实例目录、交给 QEMU 的用户，引用换成副本路径 | ROM、ACPI 表、`-kernel` |
| `tap` | `bridge?`、`ifname?` | 建 tap（接网桥），引用换成 fd 号 | 网桥网卡、tap 网卡 |
| `vfio_group` | `address` | 运行期间把 `/dev/vfio/<组>` 交给 QEMU 的用户 | 直通显卡 |
| `usb_device` | `vendor`、`product`、`port?` | 运行期间把设备节点交给 QEMU 的用户 | 直通键盘接收器 |
| `socket` | `name` | 实例目录下的 socket 路径 | QMP、swtpm 控制、VNC |
| `state` | `name`、`kind: file \| dir`、`template?` | 虚拟机存储目录下的文件或目录，没有时从模板创建，交给 QEMU 的用户 | UEFI 变量、TPM 状态 |

- **引用写法**：选项的值整体为 `@{资源ID}` 时是引用，例如 `filename=@{disk0}`、`fd=@{net0}`。字面上以 `@{` 开头的值写成 `@@{`。引用只能占一个选项的整个值，不能和别的文字拼在一起。Rust 里 `Opt` 的值是 `enum OptValue { Text(String), Resource(ResourceId) }`，字符串写法只在 JSON/命令行这一层解析一次。
- **环境变量**：`qemu.env` 是有限的几个键（现在只有 `TZ`），时区由此表达，不再是专门的字段。
- **qcow2 底层盘链**：宿主机探测（kiln-hostinfo）读出配置里每个 qcow2 镜像的底层盘链。计划给每一层生成一个 `image` 资源和对应的 `-blockdev`。kilnd 启动前核对链有没有变，变了就拒绝，并提示重新生成计划，不再在执行时现补参数。
- **实际执行的命令**：kilnd 交付资源后把最终 argv 写进实例记录，`kiln vm status` 和 API 能看到。

### 1.3 kilnd 的执行器

按资源类型拆成独立的模块：`resources/{image,file,tap,device,socket,state}.rs`。每一种有 `deliver(&Resource) -> Delivered` 和 `release(Delivered)`。`access.rs` 里那个 180 行的 `rewrite` 和 `run_dir_of`、`trim_end_matches("/qemu")` 这类约定一起删除。执行顺序：

1. 交付全部资源；
2. 把引用换成交付结果，渲染 argv；
3. 启动 helper，再启动 QEMU；
4. 任何一步失败，按相反顺序释放已交付的资源。

### 1.4 插件协议 v2

- 插件拿到并交回 plan v2。可以改 `qemu.args`、`host_changes`；**可以新加 `file` 资源，但路径只能在插件自己的 `assets/` 里**；其他资源种类、`env`、`resources` 里已有的项都不能改。
- **参数里一律不许出现绝对路径**：要文件就声明资源。这一条规则代替现在的 `PATH_KEYS` / `PATH_FLAGS` 猜测。`FORBIDDEN_FLAGS`、`PROTECTED_ARGS` 保留。
- 插件在 `plugin.toml` 里声明 `plan_version = 2`；声明 1 的插件不会运行（现有规则）。仓库里的插件和示例一起迁移。

---

## 2. 实例与对账（解决 B）

### 2.1 概念

- **虚拟机**：配置加上它的存储目录，长期存在。
- **实例**：虚拟机的一次运行，从开始交付资源起，到 QEMU 进程确认结束、资源全部释放为止。
- **期望状态**：每台虚拟机「应该运行」还是「应该停止」，持久保存。
- **对账**：kilnd 不断比较期望状态和实际状态，并采取行动。启动、停止、接管、崩溃重启、开机自启，都是对账的结果，不再各写一套流程。

### 2.2 规则

1. **资源只在确认进程结束后释放**。判断依据是 pid 加进程启动时间（现在已经记录），不是 QMP 能不能连上。QEMU 还在运行但 QMP 连不上，进入「失联」状态：
   - 宿主机改动、设备授权、占用的核全部保留；
   - 定时重试连接 QMP；
   - 用户可以强制停止。强制停止按进程身份结束进程，确认结束后才释放资源。
2. **运行记录不会因为读不懂而被删除**。记录分两层：
   - 外层：格式版本、虚拟机 ID、进程身份、helper、已交付的资源。这一层格式稳定，只增加字段。
   - 内层：计划，按原始 JSON 存。新版本的 kilnd 读不懂旧计划时，这台虚拟机进入「降级管理」：能看状态、能关机、能强制停止，停止后能正确释放资源；不能做运行中调整。升级 kilnd 时虚拟机不用停。
3. **期望状态怎么变**：
   - `kiln vm start` → 运行；
   - `kiln vm shutdown` / `stop` → 停止；
   - 客户机自己关机 → 停止（这是客户机里的人的意图）；
   - QEMU 意外退出或客户机崩溃 → 期望状态不变，按 `on_crash` 处理。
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
autostart_delay = "0s"     # 前一台启动后等多久
on_crash = "stop"          # stop | restart
restart_limit = "3/10m"    # 10 分钟内最多重启 3 次，超过就停下并报错
```

- 客户机崩溃事件需要计划里带 `pvpanic` 设备，而且客户机系统自带驱动时才有效。Kiln 不往客户机里装驱动。
- `kilnd.service` 加 `Restart=on-failure`，打包时改为 enable `kilnd.service`，不只是 socket，这样开机就会对账。宿主机关机时的 `shutdown_all` 保留。

### 2.4 日志

- 事件日志同时写进 journal（target `kiln::event`）和虚拟机存储目录下的 `events.jsonl`（轮转）。内存里仍保留最近的，供事件流使用。
- 每个实例的 QEMU 日志、swtpm 日志存到虚拟机存储目录 `logs/`，按实例编号保留最近 10 份。
- 新接口 `GET /v1/vms/{name}/logs?instance=` 和命令 `kiln vm logs`。

---

## 3. 存储：虚拟机有自己的 ID（解决 C）

- **ID**：每台虚拟机有一个 Kiln 内部 ID（UUID）。它和给客户机看的 `identity.uuid` 无关：Win11 沿用旧 UUID 不受影响。第一次保存时自动写进配置：`id = "…"`，和 `identity.seed` 的写法一样。
- **布局**：

```text
/etc/kiln/vms/<名称>.toml          配置（文件名就是名称；改名 = 改文件名）
/var/lib/kiln/vms/<ID>/
├─ nvram.fd                         UEFI 变量
├─ tpm/                             TPM 状态
├─ history/                         配置历史
├─ snapshots/                       快照
├─ logs/                            QEMU、swtpm 日志（按实例）
└─ events.jsonl                     事件日志
/run/kiln/instances/<ID>/           实例：运行记录、socket、拷给 QEMU 的文件
```

- **由此直接得到**：
  - 删除后同名重建是新 ID，不继承任何东西；
  - 删除时可以选择连存储目录一起删（二次确认），默认保留，但它不再挂在名字上；
  - 改名只改配置文件名；
  - 克隆 = 新 ID + 新身份种子 + 全新的 UEFI 变量和 TPM，磁盘可以选链接克隆（qcow2 覆盖层）或完整复制；
  - 导出导入 = 打包一个目录加配置。
- **重复 ID**：手工复制的配置会带着同一个 ID，kilnd 发现后拒绝后一台，并提示用 `kiln vm clone`，或者删掉 `id` 让它重新生成。

---

## 4. 契约与错误（解决 D）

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
  - 迁移带日志，中途失败可以重来；
  - **正在运行的虚拟机不迁移**（swtpm 会按路径重写 TPM 文件，运行中挪目录会出错），等它停止后再迁移。
- **运行中的虚拟机**：新 kilnd 按第 2.2 节第 2 条，把 v1 的运行记录接成「降级管理」，下次启动才用 v2 的计划。所以升级时 Win11 不用关。
- **插件**：仓库里的插件和示例改成 v2；第三方插件按 PLUGINS.md 的迁移说明改。
- **前端**：只做最小适配。`cargo xtask codegen` 重新生成类型，`npm run check` 报错的地方逐一改好，不加新功能。

---

## 6. 测试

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

## 8. 待确认

1. **虚拟机 ID 写在配置文件里**（`id = "…"`，自动生成，像 `seed` 一样）。另一种做法是放在存储目录里的映射表里，但那样配置文件和存储之间就靠名字关联，回到了老问题。**建议：写在配置里。**
2. **宿主机重启后只自启配置了 `autostart` 的虚拟机**，关机前在运行、但没有设 `autostart` 的虚拟机不会自动起来。**建议：这样做**，行为可预测。
3. **插件 v2 的参数里一律不许出现绝对路径**，要文件就声明资源。这样就不用再猜哪些选项是路径。**建议：这样做。**
4. **qcow2 底层盘链在生成计划时由宿主机探测读出**，启动时核对；链变了就拒绝启动，要求重新生成计划。**建议：这样做。**
