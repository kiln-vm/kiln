# Kiln 更新日志

[文档导航](INDEX.md) · [当前进度](ROADMAP.md) · [历史验收](MILESTONES.md)

每个版本记录相对上一版本的变化，按「新增 / 修改 / 删除 / 修复」分类。版本号规则：小更新递增末位（0.0.1 → 0.0.2），大更新递增中间位（→ 0.1.0）。

---

## [v0.11.1] - 2027-01-02（修复命令行的两个小问题）

### 修复
- `kiln` 的输出接给 `head` 这类提前退出的命令时，末尾会多打一段 `Broken pipe` 报错。现在安静结束，退出码 141，和其他命令一样。输出写不出去时（例如磁盘满了）只报一行原因。
- `kilnd --audit-log ""` 会被命令行拒绝。现在留空就只写 journal，不写审计文件。

---

## [v0.11.0] - 2027-01-02（用命令查看和更换虚拟机的整套身份）

客户机看到的那台电脑，品牌、型号和各种编号，可以用命令查看和更换。用过的每个身份都留着，有固定的序号，随时能换回去。品牌由插件提供，[kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile) v1.5.0 起支持。现有配置不用改。

### 新增
- `kiln vm identity list|show|create|use`：列出、查看、新建和换回身份，`create --brand <品牌>` 指定品牌。先检查再保存，下次启动生效，磁盘和 TPM 不动。升级前用过的身份从配置历史里找回来。用法见 [身份](CONFIG.md#身份)。
- 配置新增 `[identity] brand`，插件清单新增 `brands`，计划的 `identity` 新增可选字段 `brand`。计划格式仍是 2，已有插件不用改；写了 `brand` 的配置，更早的版本打不开。做法见 [提供品牌](PLUGINS.md#148-提供品牌)。
- API 新增 `GET`、`POST /v1/vms/{name}/identities` 和 `POST /v1/vms/{name}/identities/{number}/use`，错误码 `identity_not_found`。

### 修改
- `kiln plan` 的 `identity` 一节显示客户机实际看到的品牌、型号和编号。以前显示的是插件修改之前的值。
- 文档：[显卡切换服务](GPU_HANDOFF.md)已在真机上验收。去掉 `--audit-log` 可以留空的说法，命令行并不接受空值。

### 修复
- 网页和 `POST /v1/edit` 改一项配置时，写在这一项上面的注释会丢。

---

## [v0.10.0] - 2026-12-29（按名称带参数启动，启动前后自动开关宿主机服务）

偶尔才用的 QEMU 参数可以写进配置、起个名字，启动时用 `--with <参数组>` 带上。虚拟机可以列出运行期间要打开的宿主机服务，自带一个切换显卡的：启动前让桌面放开显卡，关机后再还给它。现有配置不用改。

### 新增
- 参数组：`[[qemu.arg]]` 可以写 `with = "<参数组>"`，平时不生效，`kiln vm start <名称> --with <参数组>` 才带上，`kiln plan` 同样支持。API 的 `StartOptions` 新增 `with`。用法见 [带参数启动](CONFIG.md#带参数启动参数组)。
- 宿主机服务：`[lifecycle] services` 列出虚拟机运行期间要打开的 `kiln-<名称>.service`。在 Kiln 的宿主机改动之前打开，全部还原后关掉；没装或打不开时记一条警告，写明原因，虚拟机照常启动。用法见 [lifecycle](CONFIG.md#lifecycle)。
- 显卡切换服务 `kiln-gpu-handoff.service`：启动虚拟机前让 KDE 桌面放开 NVIDIA 显卡，关机后再还给桌面，不用注销。随 Kiln 安装，虚拟机配置里写了才会运行。用法见 [GPU_HANDOFF.md](GPU_HANDOFF.md)。
- 计划新增宿主机改动种类 `service`，只在写了 `services` 时出现；`vfio_bind` 新增可选字段 `force`。计划格式仍是 2，已有插件不用改。

### 修改
- 直通宿主机正在用的设备：写了 `services` 时由报错改为警告。所有虚拟机在换驱动前都会再查一次，设备还在用就不启动（`force = true` 除外）。
- 关机和强制停止的等待上限只算到 QEMU 退出，还原宿主机改动的时间不再计入。
- 发布的压缩包除了 `kiln` 和 `kilnd`，还带 `packaging/`，装系统服务不用再克隆源码。

### 修复
- 自带的 `kilnd.service` 不许建网络命名空间，kilnd 作为系统服务运行时插件都启动不了（`Operation not permitted`）。现在放行这一项，挂载和其他命名空间仍然不许。为此自己加过 drop-in 的，可以删掉它。
- 几台虚拟机共用的宿主机改动，还原时的警告没有写进事件日志。
- 启动失败后还原不完全时，错误信息里没有说明。
- kilnd 作为系统服务运行时，看不到其他用户的程序打开着哪些设备，「有程序在用就不解绑」的检查不起作用。`kilnd.service` 加上了 `CAP_SYS_PTRACE`；自己用 drop-in 重写过 `CapabilityBoundingSet` 的，要同样加上，否则启动时事件日志会给出警告。

---

## [v0.9.3] - 2026-12-22（文档体系整理与基线同步）

同步项目主文档、规范与路线图至当前实现基线，清理早期草稿与历史遗留表述。

### 修改
- `README.md`、`docs/PROJECT_SPEC.md`、`docs/ROADMAP.md`：更新当前发布基线与功能说明，修正 `ROADMAP.md` 中 CLI 状态前后矛盾的条目，移除历史对照表述。

---

## [v0.9.2] - 2026-12-21（原生支持 `igb` 网卡模型）

在 `[[network]]` 配置规范与计划生成器中原生命名支持上游 QEMU `igb`（Intel 82576）PCIe 网卡，并同步更新 OpenAPI、TypeScript 类型与配置文档。

### 新增
- `kiln-spec`：`NicModel` 新增 `igb`（配置写法 `model = "igb"`）。
- `kiln-plan`：`NicModel::Igb` 映射为 `-device igb,...` 并接入 PCIe Root Port，补充单元测试。

---

## [v0.9.1] - 2026-12-21（CLI 补齐后端接口并统一英文输出）

补齐 `kiln-client` 与 `kiln` 命令行中尚未接出的 `kilnd` 后端接口，统一命令行输出为英文，并同步更新 [PROJECT_SPEC.md](PROJECT_SPEC.md#6-kiln命令行)。

### 新增
- `kiln vm` 新增 `edit`（通过 `$VISUAL`/`$EDITOR` 编辑并按 `revision` 校验保存）、`delete`（删除已停止虚拟机配置）、`history list|show|revert`（查看和回滚历史配置）与 `vnc`（通过 `Upgrade: kiln-vnc` 桥接本地 TCP 端口，带 `kiln-client: cli` 审计头）。
- `kiln host` 新增 `advice`、`status`、`cpus`、`changes`、`qemu [<路径>]` 与 `config show|apply|edit`（保留 `kiln host` 与 `kiln host --advice` 兼容）。
- 新增顶层命令 `kiln disk list|create`、`kiln log` 与 `kiln stats [--all]`；`kiln vm status` 补齐运行时长 `uptime` 显示。
- `kiln-client` 同步补齐 `delete_vm`、`put_vm_revision`、`vm_history`、`vm_history_version`、`vnc`、`host_cpus`、`get_host_config`、`put_host_config`、`check_qemu`、`disk_storage`、`create_disk`、`list_dir`、`stats` 与查询参数编码。

### 修改
- 统一 `kiln-cli`（含 `vm snapshot`、`vm logs`）与 `kiln-client` 报错输出为英文。

---

## [v0.9.0] - 2026-12-20（USB 回插、失联恢复、插件白名单与后端整改）

USB 设备拔插后自动重授权连回；运行中 QMP 断线改为失联并保留资源、定时重连；统一名称/ID 索引并拒绝重复 ID 副本操作原机；插件收紧选项白名单并共享独占选项清单；完成 [ROADMAP §3.1](ROADMAP.md#31-后端整改计划) 后端整改（内部类型化、统一宿主机运行期读取、预览检查、领域层接管事件与编排、异步写盘与命令超时回收）。Win11 随宿主机重启开机自启仍待真机验收。

### 新增
- USB 设备拔掉再插回会自动连回：kilnd 监听宿主机的 USB 插拔事件，把新的设备文件交给 QEMU 的用户（QEMU 以 `kiln-qemu` 运行后，这件事之前做不到，文档却写着能）。适用于配置里的 `[[usb]]` 和按厂商和产品 ID 接入的设备。

### 修改
- 插件新增或修改 QEMU 参数时只允许 [白名单](PLUGINS.md#12-插件限制与如何修改) 内的选项。配置和插件共用 Kiln 独占选项清单。跳过未启用的插件会提示 `plugin.skip_unused`。
- kilnd 统一管理名称和 ID。只读查询不补写配置，CPU 占用、退出事件、期望状态和虚拟机事件日志都按 ID 关联。
- 宿主机上插着多个相同 ID 的 USB 设备时，配置里的 `[[usb]]` 一个都不交给虚拟机（之前全部交出去，宿主机自己在用的同型号设备也被拿走）；生成计划的提示随之改写。哪台设备交给 QEMU，接入、启动、插回都按同一条规则判断，接入 API 的 404 `usb_not_found`、409 `usb_ambiguous` 改由 kilnd 的这条规则给出。
- 运行记录 `runtime.json` 只有一个写入口：运行中调整的计划和交出去的设备文件在同一把锁里改、整份写回；运行结束后不再写，也不再交出设备文件。
- 后端整改（保留现有配置、计划 v2、插件与 HTTP 线格式）：参数与宿主机改动来源改为 `ArgSource`/`Sources` 枚举（线格式仍按 `+` 串联），参数编辑校验后区分 `Add`/`Change`/`Remove`，端口转发反序列化时一次性解析，延迟测试调度结果改为 `Scheduling` 枚举；`VmName`、`UsbId`、`UsbBus` 与磁盘格式/块设备判断统一；CPU、进程、cgroup、块设备容量、时钟源、中断、`/proc/stat` 与 `boot_id` 读取统一收进 `kiln_hostinfo::runtime`（认 `root`）；配置预览 `POST /v1/plan` 补上重复虚拟机 ID 检查；保存配置、建盘、保存 `host.toml`、电源操作、运行中调整与 USB 插拔的事件日志和控制编排迁回领域模块；事件日志 `events.jsonl` 改为后台单线程顺序写盘，快照文件操作移出异步执行线程，同步外部命令（网桥 `ip`、`systemctl`）统一走 `tool::run_sync` 并在超时后终止并回收子进程；`docs/PLUGINS.md` §8.1 索引同步更新为 `Sources::add()`。

### 修复
- 运行中断开 QMP 时保留进程和资源，每 10 秒尝试重连。确认进程退出后才释放资源。
- 拒绝通过重复 ID 的配置副本控制原机。开机自启失败后记为停止，同次开机重启 kilnd 不再误判为崩溃。
- 暂停和继续在 5 秒内未获确认时返回 HTTP 504 和 `state_timeout`。
- 运行中接入 USB 时交给 QEMU 的设备文件没写进运行记录，kilnd 重启后虚拟机停止时不会还原它们的权限。

---

## [v0.8.1] - 2026-12-20（在 Win11 上验收后端重构，修复验收中发现的问题）

在直通 RTX 4060 的 Win11 上验收了：0.7 的 kilnd 不在时 Win11 关机，新 kilnd 启动后按回滚日志还原宿主机改动；数据迁到按 ID 的目录；Win11 运行中重启 kilnd、`kill -9` kilnd，QEMU 不断、kilnd 被 systemd 拉起后重新接管；按电源键关机后宿主机改动全部还原，退出原因正确。开机自启没有验收（要把 `kilnd.service` 装进系统并重启宿主机）。

### 新增
- 网关 `--no-login`：不用登录。只能监听本机地址，Host 和 Origin 检查照常，别的网站碰不到；这台电脑上的任何程序都能通过它管理虚拟机。

### 修改
- CONFIG.md 加「磁盘镜像放在 btrfs 上」：直接读写时 btrfs 数据校验会给客户机报假的读盘错误，镜像要放进 `chattr +C` 的目录。
- 关机超时被强制停止时，提示常见原因（客户机还没开机完成，或电源按钮设成了睡眠）。

### 修复
- 带 `[[acpi_table]]` 的虚拟机起不来：kilnd 给 QEMU 的 ACPI 表副本名里带 `:`，QEMU 把它当成多个文件的分隔符。副本名里的 `:` 现在换成 `+`。
- QEMU 一启动就退出时，报的是「进程没有进入 scope」而不是 QEMU 自己的错误。
- 真实 QEMU 的开关机测试（`KILN_TEST_IMAGE`）没跟上虚拟机 ID，一直失败而没人发现；现在也检查退出原因。

---

## [v0.8.0] - 2026-12-20（后端重构：REDESIGN 第 2–4 步，待验收）

后端重构（[REDESIGN.md](REDESIGN.md) 第 2–4 步）：错误改成固定的错误码；计划 v2 用资源描述 QEMU 要的宿主机上的东西，kilnd 不再从参数里猜路径；每台虚拟机有自己的 ID，存储按 ID 存放；kilnd 接管时读不懂的进入降级或失联而不是丢掉；记下每次运行怎么结束的，能开机自启、崩溃后按规则重启；每次运行的日志单独保存。前端只做了能编译所需的最小改动。

### 新增
- 错误码（第 2 步）：所有错误都是 `{"code","message"}`，`code` 是 kiln-api 里的固定枚举 `ErrorCode`（进 OpenAPI），每个码对应一个固定的 HTTP 状态；网关的错误也一样。客户端只看 `code`，说明文字只给人看。
- 计划 v2（第 3 步）：`resources` 列出 QEMU 和辅助进程要的宿主机上的东西（`image`、`file`、`tap`、`vfio_group`、`usb_device`、`socket`、`state_file`、`state_dir`），参数里写 `@{资源ID}` 引用；kilnd 按种类交付、渲染出命令行，失败时按相反顺序释放。资源 ID 是字母、数字和 `.` `_` `-` `:`，最长 48 字节。以 `@{` 开头而不是完整引用的值是错误，`@@{` 表示文字 `@{`。
- qcow2 的底层盘链在生成计划时由宿主机探测读出（`host.images`），每层一个 `image` 资源；启动时链变了返回 409 `plan_stale`。
- 插件协议 v2（`plan_version = 2`，schema 文件 `api/plugin-input.v2.schema.json`、`api/plugin-output.v2.schema.json`）：插件只能添加 `file` 资源（路径在自己的 `assets/` 里），参数里不能写路径。
- 虚拟机 ID：配置里的 `id`（UUID），第一次保存或 kilnd 启动时自动写入；不能改，重复时拒绝。
- `[lifecycle]`：`autostart`、`autostart_order`、`autostart_delay`、`on_crash = "stop" | "restart"`、`restart_limit = "3/10m"`。每台虚拟机的期望状态存在 `desired.json`，用开机 ID 区分宿主机是否重启过：新开机只启动 `autostart` 的；同一次开机里 kilnd 不在时停掉的按崩溃处理。
- 退出原因：`VmStatus.last_exit`（`ExitInfo`：时间、原因 `guest_shutdown` / `user_shutdown` / `forced` / `external_stop` / `guest_crashed` / `qemu_failed` / `unknown`、QEMU 退出状态、QEMU 日志最后 10 行），存在 `last-exit.json`；`kiln vm status` 显示。
- 计划固定带 `-action shutdown=pause,panic=pause`：客户机关机或崩溃时 QEMU 只暂停，kilnd 读出原因后再让它退出，kilnd 不在时发生的也能在接管时读出。
- 每次运行的日志：QEMU 和 swtpm 的日志存在虚拟机存储目录的 `logs/<启动时间>-<进程>.log`，保留最近 10 次。`GET /v1/vms/{name}/logs`、`GET /v1/vms/{name}/logs/{run}/{process}`；命令 `kiln vm logs <名称> [<运行>|latest] [--process qemu]`。
- 事件日志同时写进 journal（target `kiln::event`）和虚拟机存储目录的 `events.jsonl`（1 MiB 轮转）。
- 失联（状态 `lost`，409 `vm_lost`）：QEMU 还在而 kilnd 管不了时，占用的核、宿主机改动、交出去的设备都保留，每 10 秒重试 QMP；`stop` 按进程号加启动时间结束它，确认结束后才释放。
- 降级管理（409 `vm_degraded`）：运行记录里的计划读不懂时，能看状态、关机、停止，不能运行中调整。
- 外部命令统一带超时（`qemu-img`、`qemu --version`）。

### 修改
- 存储按 ID：`/var/lib/kiln/vms/<ID>/` 下放 `nvram.fd`（原 `OVMF_VARS.fd`）、`tpm/`、`history/`、`snapshots/`、`logs/`、`events.jsonl`、`desired.json`、`last-exit.json`；运行目录 `/run/kiln/instances/<ID>/`，socket 是 `qemu/<资源 ID>.sock`。kilnd 启动时把旧布局搬过去（运行中的虚拟机等下次启动前再搬）；删除后同名重建不再继承任何东西。
- 运行记录 `runtime.json` 改为 v2：外层（进程身份、argv、socket、交出去的设备、QEMU 日志位置）只增加字段，计划按原样存。0.7 的 v1 记录照样接管（降级管理）。
- 内部按虚拟机 ID 区分虚拟机（运行中的虚拟机、占用的核、回滚日志 `journal/<ID>.json`、scope `kiln-<ID>.scope`），名称只在 API 和命令行上翻译。
- 有降级或失联的虚拟机时，共用的宿主机改动只增加、不改不撤，最后一台停下后再重新计算。
- 直通设备按 IOMMU 组交给 QEMU：每组一个 `vfio_group` 资源。
- 禁止的选项（`-qmp`、`-daemonize`、`-action` 等）不论写在插件输出、`[[qemu.arg]]` 还是 `[qemu] extra_args` 都是错误（`qemu.arg_locked`）。QEMU 选项统一成一种写法：`--qmp` 按 `-qmp` 处理，不是选项的写法在读入时就报错。
- `kilnd.service`：`Restart=on-failure`，在 `network-online.target` 之后启动；安装说明改为 `systemctl enable --now kilnd.service`（开机自启需要它）。
- `api.rs` 按资源拆成 `api/` 下的模块；host.toml 按修改时间缓存；阻塞的文件操作移出 async。

### 删除
- 计划里的 `prepare`、`qemu.argv`、`qemu.timezone`（改为 `qemu.env.TZ`）；kilnd 执行时改写参数的 `access.rs`。
- 插件协议 v1：声明 `plan_version = 1` 的插件不再运行，迁移见 PLUGINS.md §5；`api/plugin-input.v1.schema.json`、`api/plugin-output.v1.schema.json` 换成 v2。

### 修复
- 接管失败时还原了仍在运行的虚拟机的宿主机改动：现在 QEMU 还在就一律保留，确认进程结束后才释放。
- 删除后同名重建的虚拟机继承了旧的 UEFI 变量、TPM 状态和快照。
- 计划显示的命令和 kilnd 实际执行的不一样（执行时改写参数）：现在计划就是要执行的，实际 argv 写进运行记录。
- kilnd 分不清客户机关机、强制停止和崩溃。
- `--qmp` 这类两个横杠的写法能绕过禁止选项的检查（QEMU 把它当成 `-qmp`）。

---

## [v0.7.0] - 2026-12-20（M5 安全加固；M4 第 10–13 步：前端返工、改 QEMU 参数、启动前确认）

QEMU 不再以 root 运行，开了 seccomp 沙箱，kilnd 在 systemd 沙箱里运行，会改东西的请求都记进审计日志；能测宿主机的定时器延迟。网页改用 Carbon，虚拟机页按分组左栏重排；能在启动前确认并直接改 QEMU 命令，只用一次或保存进配置。客户机可以用和宿主机不同的时区。M5 已在 root 下验收；M4 还剩路径选择和第 14 步验收。

### 新增
- CI 按 OpenAPI 3.1 规范校验 `api/openapi.json`（`npm run check:openapi`，开发依赖 `@readme/openapi-parser`，MIT）。
- 接口文档声明认证方式（`gateway_session`），每个接口都列出可能的错误返回。

- 目录浏览（M4 第 12 步）：`GET /v1/fs?path=<目录>` 列出宿主机上任何目录的名称、类型和大小，块设备带容量，给网页选磁盘镜像和 ISO 用。
- 网桥列表：宿主机探测（`GET /v1/host`）新增 `bridges`（名称、是否启用、接了哪些接口、是否允许虚拟机接上）和 `bridge_deny`；`kiln host` 也列出网桥。
- 启动计划检查网桥：宿主机上没有这个网桥时警告（`network.bridge_missing`），网桥没启用时提示（`network.bridge_down`），bridge.conf 用 `deny` 禁止时警告（`network.bridge_denied`）。

- 改 QEMU 参数（M4 第 13 步后端）：配置里的 `[[qemu.arg]]` 可以按参数 ID 设置、去掉选项，替换整个值，删掉整条参数，或新加参数；在 Kiln 生成参数（含 `extra_args`）之后、插件之前生效。Kiln 必须用的参数锁住并说明原因；指向已不存在参数或选项的改动提示「没用上」，不阻止启动。
- 只用这一次启动的改动：`POST /v1/vms/{name}/start` 可带 `StartOptions`（参数改动、这次不跑的插件），不写进配置，事件日志里记一笔；`POST /v1/vms/{name}/plan` 用同样的请求体预览。命令行：`kiln vm start` / `kiln plan` 的 `--edit`、`--skip-plugin`。
- 插件改了或删了你改过的参数时，计划里警告 `plugin.overrode_edit`，写明改成了什么。
- 网页改版（M4 第 11 步，部分）：改用 Carbon Components Svelte（`carbon-components-svelte`，Apache-2.0，安装时关闭遥测）；虚拟机页改为竖着的分组左栏（常用 / 配置 / 运行 / 维护），配置按基本、处理器、内存、存储、网络、直通、USB、显示、配置文件分页，各自保存；数字框带单位，CPU 点选。路径选择还没做。
- 网页上改 QEMU 参数（M4 第 13 步网页部分）：虚拟机「启动计划」页列出每条参数和它的来源，可以按选项改、整条去掉、新加参数，改动马上交给 kilnd 检查并显示改完后的计划和命令行；「只用这一次，启动」不写配置，「保存进配置」写成 `[[qemu.arg]]`；有插件时可以勾选这次不跑。由配置字段决定的参数（核数、内存、磁盘、网卡、直通、USB）链接到对应配置页；Kiln 必须用的参数标出锁定原因；不能新加的参数在输入时就提示。
- 启动前确认（网页）：虚拟机页的「启动…」先弹出确认窗口，列出这次的 CPU 布局、宿主机改动、警告和错误，下面是完整的 QEMU 命令，一行一个参数，可以直接改、删、加。Kiln 把改过的文本读回成对自己参数的改动（按参数 ID 对应，新加的设备用它自己的 `id`），显示「Kiln 理解为…」并交给 kilnd 检查；锁定的参数和不能加的参数当场说明原因。「启动」只用这一次，「保存进配置并启动」把改动写成 `[[qemu.arg]]`（只存改动，不存整条命令，以后改配置仍然生效）。有插件时可以勾选这次不跑。
- 客户机用另一个时区：`[clock] rtc_timezone = "Asia/Shanghai"`，RTC 从本地时间开始时按这个时区算，不受宿主机时区影响（Kiln 让 QEMU 在这个时区里运行）。计划里 `qemu.timezone` 记下它，插件不能改；RTC 从 UTC 开始时没用上并警告；宿主机没有这个时区时报错；运行中改了要重启才生效。
- `GET /v1/qemu/locks`：锁定的参数和不能新加的参数，各带原因（与约束插件的清单相同）。

- QEMU 不再以 root 运行（M5）：kilnd 为 root 时，QEMU 和 swtpm 以专用用户 `kiln-qemu` 运行（新参数 `--qemu-user`，`packaging/sysusers.d/kiln.conf` 新增这个用户并加入 `kvm` 组）。磁盘镜像、ISO、固件文件由 kilnd 打开后交给 QEMU；网桥网络由 kilnd 建 tap 交给 QEMU；直通和 USB 设备只在运行期间交给 QEMU 的用户，停止或拔出后还原。用户不存在时虚拟机不能启动，并说明怎么建。
- QEMU 的 seccomp 沙箱：计划里默认带 `-sandbox on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny`，插件和参数改动动不了；`host.toml` 新增 `[qemu] sandbox = false` 可以关掉。
- 审计日志（M5）：kilnd 把每个会改东西的请求、每次远程画面连接和每个被拒绝的调用者记进 `/var/log/kiln/audit.log`（0600，一行一个 JSON，8 MiB 轮转、留 4 份），同时写进 journal：时间、调用者 uid 和用户名、经网关时浏览器的地址、方法和路径、返回码、出错原因、小的 JSON 请求体。新参数 `--audit-log`；API `GET /v1/audit`；命令行 `kiln audit`。网关转发时带 `kiln-client: gateway <浏览器地址>`。
- `kiln bench`（M5）：在宿主机这一侧测定时器唤醒延迟和中断（同 cyclictest 的方法），每个核一个 SCHED_FIFO 线程，输出最小、平均、p99、p99.9、最大延迟和最多的中断源；运行中虚拟机的 vCPU 可能用到的核不测，不打扰客户机。API `POST /v1/host/bench`。
- kilnd 的 systemd 沙箱（M5）：`kilnd.service` 只留 kilnd 用得到的 12 项能力，`/usr`、`/boot`、`/etc`（除 `/etc/kiln`）只读，限制命名空间、套接字种类和一些系统调用；`systemd-analyze security` 评分从 9.4 降到 5.1。会影响虚拟机的选项（QEMU 继承这些限制）没开，单元文件里写了原因。
- Arch Linux 打包（M5）：`packaging/arch/PKGBUILD`。

### 修改
- 每台虚拟机的运行目录：QEMU 的 socket 移到 `<run_dir>/vms/<名称>/qemu/`（归 QEMU 的用户），运行目录本身只放 kilnd 的文件。kilnd 重启后只接管自己用户拥有、别人不能改的 `runtime.json`。状态目录改为 0711（`kilnd.service` 的 `StateDirectoryMode` 同步改），QEMU 的用户只能进到自己的 `tpm/`。
- `kilnd.service` 新增 `ConfigurationDirectory=kiln`（建 `/etc/kiln`）和 `LogsDirectory=kiln`（`/var/log/kiln`，0700）。
- kiln-api 新增 `serde_json` 依赖（审计记录里的请求体）。
- `POST /v1/edit` 追加 `[[…]]` 时，里面的对象写成行内表（`set = { base = "utc" }`），不再拆成 `[qemu.arg.set]` 这样的子段落；只为放 `[[qemu.arg]]` 新建的 `[qemu]` 不再单独写出一行空段落。
- 读 `/etc/qemu/bridge.conf` 时也读 `deny` 和 `include`，和 qemu-bridge-helper 的规则一致：`deny` 优先于 `allow`。插件收到的 `host` 多了 `bridge_deny` 和 `bridges` 两项。

### 删除
- 网页虚拟机页旧的「配置」大表单和「设备」标签页，由按处理器、内存、存储、网络、直通、USB、显示分开的配置页代替。

### 修复
- QEMU 改用 `kiln-qemu` 运行后，带底层盘的 qcow2（覆盖层）在底层盘所在目录 QEMU 的用户进不去时打不开。现在 kilnd 把整条底层盘链只读打开后交给 QEMU。
- QEMU 改用 `kiln-qemu` 运行后，以前写下的 TPM 状态文件仍归 root（或手工拷入的归别的用户），swtpm 读不了。现在交给 QEMU 的目录里已有的文件一并交给它（不跟随链接，多硬链接的文件不动）。
- `kiln` 组存在而以普通用户运行 kilnd 时（开发环境），设置 socket 属组失败导致 kilnd 起不来；现在警告后照常运行。
- 请求的路径、查询参数或请求体读不出来、Content-Type 或方法不对时，kilnd（以及网关的 `/auth/login`）以前回纯文本，现在和其他错误一样回 `{"code","message"}`。

---

## [v0.6.0] - 2026-12-18（M4 第 7–9 步：远程画面、拖动绑核、快照）

网页能看虚拟机画面（默认只看，按配置可接管键鼠），能把 vCPU 拖到别的物理核上，能在关机时拍快照和回滚；页面按设计稿重排，有了深色主题。M4 只剩第 10 步验收。

### 新增
- 远程画面（M4 第 7 步）：虚拟机的「画面」标签页，用 noVNC 在网页上看 VNC 画面，可以适应窗口、全屏。默认只看：网页不发键鼠，kilnd 也逐条检查并丢掉一切键盘、鼠标、剪贴板和改分辨率的消息。配置里 `display.input = true` 时，网页上点「接管键鼠…」确认后才能操作；接管和结束都记进事件。虚拟机没有虚拟显示（`display.type = "none"`）时说明画面在直通显卡上。
- API：`GET /v1/vms/{name}/vnc`（HTTP 升级为 VNC 流）；网关 `/api/v1/vms/{name}/vnc` 是对应的 WebSocket。kiln-client：`Client::upgrade`。
- 配置：`display.input`（默认 false），连接时读取，改了马上生效。配置表单「画面」里加了这个勾选项。
- 网页依赖 noVNC 1.7.0（`@novnc/novnc`，MPL-2.0）。
- CPU 拓扑与拖动绑核（M4 第 8 步）：宿主机「CPU 分配」标签页按 CCD 和物理核显示占用，把运行中虚拟机的 vCPU 拖到空闲的核上就改绑核，不用重启；可选写回配置。
- API：`GET /v1/host/cpus`；虚拟机状态加 `uptime_secs`。
- 网页：顶栏搜索（虚拟机、PCI、USB 设备）；对象树显示 PCI、USB 设备数量。
- 深色主题：顶栏「外观」可选跟随系统、浅色、深色，选择存在本浏览器。
- 快照（M4 第 9 步）：关机状态下拍、回滚、删除。一个快照包括每块可写 qcow2 磁盘的内部快照和固件状态（UEFI 变量、TPM）；拍和回滚时虚拟机不能启动。API `/v1/vms/{name}/snapshots`，命令行 `kiln vm snapshot list|create|revert|delete`，网页虚拟机「快照」标签页。

### 修改
- 网页虚拟机「摘要」按设计稿重排：标题旁显示状态和运行时长；新增「实时」（vCPU 平均、VM exit、等待调度和最近 10 分钟趋势）、每个 vCPU 一格的负载和位置、直通设备与 USB、本机的宿主机改动；运行中调整改为半宽。

### 修复
- 不是以 root 运行的 kilnd 启动要改宿主机的虚拟机（直通、调频、隔离等）时，以前要等到真正修改时才失败（报 `modprobe` 没有权限），现在启动前就拒绝（422 `not_startable`），说明原因，宿主机不动。
- 手写 `cpu.pin` 列表、客户机开超线程时，同一个客户机核的两个 vCPU 可能被绑到宿主机两个不同的物理核上（宿主机把兄弟线程编号成 n 和 n+核数时）。现在列表都是完整物理核时按物理核配对。

---

## [v0.5.0] - 2026-12-18（M4 第 6 步：监控）

宿主机和虚拟机都有了「监控」页：每个 CPU、每个 vCPU 的忙碌热图，等待宿主机 CPU 的时间（steal），VM exit 次数和原因，以及满载、steal 偏高、VM exit 偏高、时钟源异常的提示。全部从宿主机这边量，不碰客户机。

### 新增
- 监控（M4 第 6 步）：kilnd 每 2 秒从宿主机这边采样一次（不碰客户机），内存里留最近 10 分钟：每个宿主机 CPU 的忙碌比例；每台运行中虚拟机每个 vCPU 的忙碌、等待宿主机 CPU 的时间（宿主机侧 steal）、跑在哪个 CPU、每秒 VM exit（按 HLT、端口 IO、MMIO、中断分开）、QEMU 其他线程的 CPU 时间。按过去 30 秒给提示：满载、等待偏高、VM exit 偏高（说出最多的原因）、宿主机时钟源不是 tsc。API：`GET /v1/stats`，事件流新增 `stats` 事件。
- 网页：虚拟机和宿主机的「监控」标签页：提示、关键数字、忙碌热图（宿主机按 L3 分组，悬停显示哪台虚拟机的哪个 vCPU 在上面跑）、趋势线（悬停看每一刻的数值）、每个 vCPU 的明细表；可看 2、5、10 分钟。

---

## [v0.4.0] - 2026-12-18（M4 第 5 步：配置编辑、新建虚拟机、设置）

网页上能编辑配置（表单或 TOML 原文，保存前看改动和启动计划）、看配置历史并恢复、新建和删除虚拟机；新建时可以顺便建 qcow2 系统盘。新增「系统 → 设置」页改 `host.toml`，可以指定全局默认的 QEMU 程序。对象树每一项都有图标。

### 新增
- 网页：左侧对象树和宿主机页的虚拟机表按客户机系统显示图标（Windows、Linux、其他），对象树的图标右下角带运行状态点；图标是自己画的 SVG，不用厂商的商标文件。
- API：`GET /v1/vms` 的每一项带客户机系统 `os`（配置无效时没有）。
- 网页：虚拟机的「配置」页（M4 第 5 步）。表单改常用设置（基本、CPU、内存、固件、画面、磁盘、网络、PCI 直通、USB），也可以切到 TOML 原文直接改；保存前列出文件改了哪些行和新配置的启动计划（错误、警告、宿主机改动）；「历史」里看每份旧版本到现在的差异，一键恢复。新建虚拟机页：从空白开始（按 Windows / Linux 给默认的核数和内存）或复制一台现有的。配置页底部可以删除已停止的虚拟机。有没保存的改动时，离开页面前会先问。
- API：`DELETE /v1/vms/{name}`（配置移进历史）；`GET /v1/vms/{name}/history`、`GET /v1/vms/{name}/history/{id}`（配置历史，每台最多 50 份）；`POST /v1/edit`（按字段改配置原文，保留注释，返回解析结果）；`PUT /v1/vms/{name}` 加 `create`（只新建）和 `revision`（文件被改过就拒绝）；`GET /v1/vms/{name}` 带 `revision`。
- kiln-spec：`edit_text`，按键路径改配置原文，保留注释和排版。
- 网页「系统 → 设置」：改 `host.toml`（默认 QEMU 程序、宿主机保留的核、关机等待时间），表单或 TOML 原文，保存前看改动。API：`GET/PUT /v1/host/config`、`POST /v1/host/config/edit`。
- `host.toml` 新增 `[qemu] binary`：所有虚拟机默认用的 QEMU。优先级：虚拟机自己的 `[qemu] binary` > `host.toml` > kilnd 的 `--qemu`。
- 虚拟机配置表单加「QEMU 程序」一栏；填 QEMU 路径时显示版本，不是 QEMU 时提示（`GET /v1/qemu`）。
- 新建虚拟机时可以顺便建系统盘：一个空的 qcow2 镜像（填大小，默认放在 `<state_dir>/disks/<名称>.qcow2`，显示剩余空间）。先建镜像再建配置，镜像建不成就什么都不建；已有同名文件时绝不覆盖。API：`GET /v1/disks`、`POST /v1/disks`；kilnd 新参数 `--qemu-img`。
- 网页：对象树里宿主机、虚拟机、PCI 设备、USB 设备、关于也换成了自己画的图标（机箱、屏幕、扩展卡、USB 标志、滑杆、圆圈 i）。

### 修改
- 保存配置时，如果内容里没有身份种子而这台虚拟机原来有，沿用原来的种子，不再生成新的：恢复旧版本不会改变序列号、UUID 和 MAC。计划里「没有身份种子」的提示相应改了说法。

---

## [v0.3.1] - 2026-12-18（修复 CI）

只改测试，Kiln 的行为不变。

### 修复
- 测试 `a_running_vm_is_adjusted_in_place` 假定宿主机至少有 4 个 CPU；在 2 个 CPU 的 CI 机器上，第二台测试虚拟机分到了第一台占着的 CPU，被正确地拒绝启动，测试因此失败。v0.2.0 起 CI 的 rust 任务一直因此失败。现在少于 4 个 CPU 时跳过第二台虚拟机那一段；在本机限制为 2 个 CPU 跑全部测试通过。

---

## [v0.3.0] - 2026-12-18（M4 网页前端：第 1–4 步）

新增网页控制台（运维控制台风格）：登录、宿主机的摘要、设备、宿主机改动、事件；虚拟机的电源操作、运行中调整、USB 热插拔、启动计划预览。后端新增宿主机状态、正在生效的宿主机改动和事件记录接口。

### 新增
- 网页前端 `web/`（M4 进行中）：Svelte 5 + Vite + TypeScript，运维控制台风格。已有登录（登录链接或粘贴令牌）、控制台外壳（顶栏、对象树、标签页、状态栏）、通过 `GET /v1/events` 实时刷新状态、断线自动重连、会话过期回到登录页；宿主机摘要（宿主机信息、检查项、虚拟机表）；虚拟机运行信息、vCPU 绑核、电源操作（强制停止和重启先确认）、启动计划预览。网关嵌入 `web/dist`，没有构建产物时仍用自带的临时页面。
- 网页：宿主机的设备页（PCI、USB，标出宿主机在用的设备和配置里直通给谁）、正在生效的宿主机改动、事件页；摘要页加上型号、发行版、运行时间、资源用量、CPU 分配图和最近事件；虚拟机加上运行中调整（「应用」/「应用并保存」）、设备页（直通设备、配置里的 USB、运行中插入和拔出 USB）、宿主机改动和事件。
- API：`GET /v1/host/status`（主机名、型号、发行版、运行时间、负载、内存用量、QEMU 版本）、`GET /v1/host/changes`（正在生效的宿主机改动，来自回滚日志）、`GET /v1/log`（kilnd 的事件记录：状态变化、宿主机改动、电源操作、运行中调整、USB 接入和拔出等，保留在内存里的最新 1000 条）；`GET /v1/events` 另发 `log` 事件。
- 宿主机信息：PCI 设备带厂商和设备名称（来自 pci.ids，只用于显示）；插件输入的 schema 随之多了这两个可选字段。
- `cargo xtask codegen` 生成前端的 TypeScript 类型 `web/src/lib/api/types.ts`（由 OpenAPI 文档翻译，不依赖 Node）。
- CI 新增前端任务：类型检查、单元测试、构建。

### 修复
- API 文档里 `POST /v1/vms/{name}/shutdown` 的 `timeout` 被标成路径参数，改为查询参数（接口行为不变）。

 - 2026-12-18（TSC 修复记录与教程 · 前端风格定稿）

宿主机 TSC 不同步的问题查清并在宿主机上修好（不在 Kiln 代码里），Kiln 只检测和提示，新增教程；修复测试失败时残留 QEMU 进程；定下 M4 前端风格。

### 新增
- **`docs/HOST_TSC.md`**：宿主机 TSC 不同步的确认与修复教程。说明问题的原因和对虚拟机的影响，怎样确认，怎样用第三方的 tscsync 在开机时对齐各核 TSC（先测量、再对齐、怎样回滚），并记录这台电脑（Legion R9000P ARX8）的完整修复过程。Kiln 只检测和提示，不安装、不下载修复工具，也不改启动配置。

### 修改
- ROADMAP §4 记录前端风格的决定：采用「运维控制台」风格（左侧对象树、标签页、直角面板、带网格线的表格），并列出已画和还没画的屏。
- 宿主机检查 `bios.tsc_unstable` 说明原因（各核 TSC 开机时没对齐，多为 BIOS 缺陷）和影响（客户机用不了快速时钟），并指向 `docs/HOST_TSC.md`；计划里的 `clock.invtsc_off`、`clock.tsc_unstable` 也指向它。

### 修复
- 启动真实 QEMU 的测试中途失败时，QEMU 和 swtpm 留在后台不退出（它们在自己的会话里运行，为的是 kilnd 退出后虚拟机还在）。测试的临时目录现在在销毁时结束所有命令行里带这个目录的进程；故意让测试失败验证过，不再有残留。

### 修复记录（宿主机，不在 Kiln 代码里）
- v0.2.1 的已知问题「各核 TSC 相差约 2.3 秒」查清并解决：
  - 原因：BIOS 开机时让 CPU 0（启动核）的 TSC 落后其他 31 个核 2–8 秒（每次开机不同），其他核之间一致；
  - 无效的办法：更新 BIOS 到 LPCN65WW；客户机改用 TSC 计时（Windows 不信任 TSC，退回 ACPI 定时器，退出更多）；
  - 修复：用 tscsync 2.2.4 在开机时把 CPU 0 往前调到和其他核一致（用时 0.6 秒，31 个核全部通过验证），内核保留 TSC 时钟源；
  - 效果：Win11 用默认配置（Hyper-V 参考时钟），打游戏时 KVM 退出从每秒约 80 万次降到约 4 万次，帧率从约 100 提高到 600 以上。
  - 详见 `docs/HOST_TSC.md` §4。

---

## [v0.2.1] - 2026-12-18（M3 真机验收）

在这台电脑上用 root 的 kilnd 完成了 M3 真机验收：故障注入（坏磁盘启动失败）后宿主机与原始状态一致；直通 RTX 4060 的 Win11 开机，外接屏出画面；运行中调整调频和优先级；`kill -9` kilnd 后接管；正常关机后还原。下面的修复都是验收中发现的。

### 新增
- **`[[acpi_table]]`**：给客户机加编译好的 ACPI 表（`file` 写绝对路径，可以写多个），按顺序生成 `-acpitable file=…`；文件由 QEMU 在启动时检查。用途如笔记本 NVIDIA 独显直通时需要的电池表（没有电池时驱动报错误 43）。Kiln 不内置任何表文件。

### 修改
- 运行中调整判断「要重启」时不再比较直通设备的宿主机改动：虚拟机运行时设备已经在 vfio-pci 上，新计划里没有要绑定的，原来会因此拒绝一切调整。

### 修复
- 回滚加载 vfio-pci 的改动时，随它加载的 `vfio`、`vfio_pci_core`、`vfio_iommu_type1` 没有卸载；现在原来没加载、现在没人用的一并卸载。
- 被接管的虚拟机做运行中调整总被判为要重启：QEMU 参数存进运行记录再读回后比较不相等（如 `-global kvm-pit.lost_tick_policy=discard`）。QEMU 选项现在按传给 QEMU 的文本比较。
- 运行期间新出现的中断（如直通显卡的传统中断）按改过的默认位置分配，还原时没有改回；现在改回原来的默认位置。

### 测试
- 自动化测试 138 → 142 项：ACPI 表的校验和计划参数、QEMU 选项读回后相等、运行中设备已绑定时不要求重启；回滚测试覆盖附带的 VFIO 模块和运行期间新建的中断。

### 已知问题
- 这台电脑的 BIOS 让各核 TSC 相差约 2.3 秒，内核停用了 TSC；客户机因此用不了快速时钟（Hyper-V 参考 TSC 页），读时间都要退出到宿主机，图形负载的帧率受限。待测各核同步情况后再定方案。

---

## [v0.2.0] - 2026-12-17（M2 QEMU 生命周期与 QMP · M3 宿主机改动执行与回滚）

Kiln 第一次能真正运行虚拟机：启动、关机、暂停、接管、USB 热插拔、运行中调整；启动时执行直通、隔离、中断迁移、调频等宿主机改动，停止时按回滚日志还原。M3 的真机验收（直通 RTX 4060 的 Win11）还没做，宿主机改动目前只在假的目录树和用户级 systemd 上测过。

### 新增
- **`kiln-qmp`**：异步 QMP 客户端。
  - 握手、按 ID 对应回复、事件流；连接断开时等待中的命令立即失败；
  - 状态、vCPU 线程、IO 线程、继续、暂停、关机、重置、退出、设备增删的封装。
- **启动虚拟机**（kilnd）：
  - 按计划准备目录和 UEFI 变量文件，先启动 swtpm 并等它就绪；
  - QEMU 在自己的会话里 `-S` 暂停启动，绑好 vCPU、其他线程和 IO 线程后再运行；
  - 任何一步失败都结束已启动的进程、还原宿主机改动，并报出 QEMU 自己的错误信息。
- **电源操作与状态**：
  - 状态：已停止、启动中、运行、暂停、关机中、退出中；
  - 操作：关机（按电源键，超时后强制）、强制停止、重置、暂停、继续；
  - 宿主机关机时先正常关闭客户机，最多等 `host.toml` 的 `[shutdown] timeout`（默认 2 分钟）。
- **接管**：
  - 每台运行中的虚拟机在运行目录写 `runtime.json`；kilnd 重启后核对进程启动时间，重新连上 QMP，用 pidfd 等它退出；
  - `kilnd.service` 改为 `KillMode=process`，重启 kilnd 不影响虚拟机。
- **USB 热插拔**：按总线和地址，或厂商和产品 ID 接入、移除、列出；每台虚拟机默认带 USB 控制器，`[controllers] usb = false` 可去掉。
- **宿主机统一分配 CPU**：
  - `/etc/kiln/host.toml`（`[cpu] reserved`，默认每个 L3 域保留第一个核）；
  - `pin`：`exclusive`（默认，启动时分配空闲的整核）、`shared`（在共享池里浮动，随独占虚拟机启停自动挪动）、`none`、CPU 列表；
  - 启动那一刻核被别的虚拟机占了，自动重新生成计划（最多 3 次）。
- **时钟**：`[clock]` 一节（时钟源、`invtsc`、TSC 频率、HPET、RTC、PIT）；Hyper-V 关闭时的规则和警告；宿主机 TSC 不稳定时默认不开 `invtsc`。
- **磁盘 IO 线程**：每个 virtio 磁盘默认一个（`disk.iothread`）；`cpu.iothread_cpus` 指定位置。
- **`kiln-exec`：宿主机改动的执行与回滚**：
  - 每项改动先读当前值、写进回滚日志（`<state_dir>/journal/`，先落盘再修改），再修改；还原时逆序，只还原仍是 Kiln 设的值，被别的程序改过的保留并警告；日志带开机 ID，宿主机重启过的日志作废；
  - VFIO：设备经 `driver_override` 换到 vfio-pci，停止时换回原驱动；需要时加载 vfio-pci 模块；宿主机进程打开着设备时拒绝解绑；
  - 中断迁移（跳过直通设备的中断和移不动的中断）、调频、KVM 参数；
  - `cpu.isolate_host`：经 D-Bus 给 `init.scope`、`system.slice`、`user.slice` 设运行时的 `AllowedCPUs`；QEMU 放进 `machine.slice` 下的 `kiln-<名称>.scope`。
- **多台虚拟机的宿主机改动**：隔离、中断、调频、KVM 参数在同时运行的虚拟机之间合并，随启停重新计算；KVM 参数值不同时，后启动的被拒绝（409 `host_change_clash`）。kilnd 重启后保留仍在运行的虚拟机的改动，其余全部还原。
- **高危设备检测**：探测宿主机正在用的设备（亮着的显示器所在的显卡、挂载的分区或交换区所在的存储、默认路由的网卡），直通它们报错 `pci.host_in_use`；在这条 `[[pci]]` 写 `force = true` 后改为警告。
- **运行中调整**：`POST /v1/vms/{name}/adjust`、`kiln vm adjust`。
  - 可调绑核、`emulator_cpus`、`iothread_cpus`、`vcpu_nice`、`isolate_host`、`migrate_irqs`、`performance`、`halt_poll_ns`；
  - 默认只对这次运行生效，`--save` 时同时写回配置并保留注释；
  - 按改动后的配置重新生成计划，其余有任何不同就拒绝（409 `restart_needed`），什么也不改；失败时恢复原来的设置。
- **内核参数与 BIOS 建议**：`GET /v1/host/advice`、`kiln host --advice`，只给建议，什么也不改。
  - 建议 `nohz_full`、`rcu_nocbs`（宿主机保留核以外的 CPU）、`iommu=pt`，Intel 上还有 `intel_iommu=on`；
  - 检查硬件虚拟化、IOMMU、SMT、TSC 稳定性；`isolcpus` 只说明不建议。
  - 宿主机探测新增 SMT 状态、`nohz_full` 和 `isolcpus` 实际生效的 CPU。
- **API 与命令行**：
  - 新接口：`/v1/vms/{name}/status|start|shutdown|stop|reset|pause|resume|adjust`、`/v1/vms/{name}/usb`、`/v1/host/advice`、`/v1/events`（SSE，先推送当前状态，再推送变化）；
  - 新命令：`kiln vm start|shutdown|stop|reset|pause|resume|status|adjust`、`kiln usb list|attach|detach`、`kiln events`、`kiln host --advice`；`kiln vm list` 显示状态。
- **测试**：从 v0.1.1 的 85 项增加到 138 项，另有 2 项真实客户机测试（Debian 13，需设置 `KILN_TEST_IMAGE`）；CI 安装 QEMU 和 swtpm，有 KVM 时运行端到端测试。
- **文档**：`docs/PLUGINS.md` §8.1 安全模型与代码索引，并有测试核对索引里的文件和符号都存在。

### 修改
- **配置格式升为 schema 2**（schema 1 的文件读取和保存时自动转换，保留注释）：
  - `pin = "auto"` 改为 `exclusive`；显式写 `"auto"` 等于不写；
  - `firmware.secure_boot`、`tpm.enable`、`hyperv.enable` 改为 `"on"` / `"off"` / `"auto"`；
  - 去掉 `[tuning]`：`isolate_host`、`migrate_irqs`、`performance`（原 `cpu_performance`）、`vcpu_nice`、`guest_pm`（原 `cpu_pm`）放进 `[cpu]`，`halt_poll_ns` 放进新的 `[kvm]`。
- **计划**：
  - `placement` 记录分配结果（vCPU、其他线程、IO 线程、共享池、占用的核、保留的核、优先级）；
  - `performance` 调频和 `halt_poll_ns` 即使宿主机已是这个值也列为宿主机改动，好让同时运行的虚拟机共用。
- **代码结构**：`kiln-plan/src/build.rs` 和 `kilnd/src/machines.rs` 按职责拆成子模块，只搬代码，不改行为。
- **插件测试**：只检查输出的测试时限放宽，整个工作区并行测试时不会误报超时。

### 删除
- M2 开发中曾有的「计划含宿主机改动就拒绝启动」：宿主机改动现在会执行。

### 修复
- 无（v0.1.1 发布后没有发现需要修复的问题）。

---

## [v0.1.1] - 2026-12-17（插件机制重做：整份计划进出 · 隔离运行 · assets · 插件开发规范）

按确认的设计重做计划插件机制，替换 v0.1.0 的插件协议（v0.1.0 的插件需要改写）。

### 新增
- **`kiln-plugin`**：
  - 插件的清单读取、文件信任检查、沙箱运行、资源路径规范化、安装和测试用例；
  - kilnd 和 `kiln plugin` 命令共用。
- **插件目录与清单**：
  - 插件是一个目录：`plugin.toml`（`name`、`version`、`plan_version`、`entry`、`timeout_ms`、`description`）、入口程序、可选的 `assets/` 和 `tests/`；
  - 安装在 `/usr/lib/kiln/plugins/<名称>/`。
- **隔离运行**：
  - 以专用用户 `kiln-plugin` 运行（`packaging/sysusers.d/kiln.conf` 新增这个用户），不继承附加组；
  - 新的网络命名空间：插件没有网络；
  - 设置 `no_new_privs`；独立进程组，插件退出或超时后整个进程组被杀掉；
  - 环境变量清空，工作目录为插件目录；
  - 普通用户运行时通过用户命名空间断网，系统不允许时照常运行并给出警告 `plugin.sandbox`。
- **资源文件**：插件新加或改动的文件路径只能指向自己的 `assets/`，规范化（解析 `..` 和符号链接）后再检查。
- **计划格式**：
  - `plan_version`（当前为 1）；
  - 每项宿主机改动带 `id` 和 `source`；
  - 所有计划类型拒绝未知字段。
- **插件规则**：
  - 计划中只有 QEMU 参数和宿主机改动可以由插件修改，其他部分必须原样交回；
  - 禁止 `-set`、`-writeconfig`、`-chroot` 等选项，以及 JSON 形式的值；
  - `vnc` 加入受保护参数；
  - 每条规则在代码里附带原因，报错时显示。
- **协议 JSON Schema**：由 `cargo xtask codegen` 生成，`api/plugin-input.v1.schema.json`、`api/plugin-output.v1.schema.json`。
- **kilnd**：新参数 `--plugins-dir`（`KILN_PLUGINS_DIR`）。
- **kiln 命令行**：
  - `plugin list`、`plugin install <目录>`、`plugin test <目录> [--fixture] [--bless]`、`plugin input <目录> --fixture <用例>`；
  - `plugin test` 把每个用例运行两次，结果不同即失败；
  - `kiln plan` 单独列出插件新增或修改的参数（「set by plugins」），宿主机改动后面也标出由哪个插件新增或修改。
- **示例插件**：
  - `plugins/asset-tag`：Python，把资产标签写进 SMBIOS；
  - `plugins/examples/oem-strings-{rust,go,jq}`：同一个最小插件的 Rust、Go、shell + jq 版本，把配置里的字符串写进 SMBIOS OEM 字符串；
  - 都带测试用例，由 `cargo test` 运行；CI 设置 `KILN_REQUIRE_EXAMPLES=1`，缺少 python3、jq 或 go 时失败。
- **文档**：
  - `docs/PLUGINS.md`：插件开发规范，包括协议与完整接口示例、计划格式、来源标注、资源文件、隔离、测试与安装、能力范围、插件限制与如何修改、操作配方、四种语言的示例与附录代码、开发流程、规范与约定、常见错误与排查；
  - `docs/plugin-examples/`：示例虚拟机配置和宿主机信息，以及由 `cargo xtask codegen` 生成的输入、输出示例。
- **测试**：从 73 项增至 85 项。
  - 插件规则：差异与来源、受保护参数、禁止选项、`-set`、JSON 形式、路径越界；
  - 沙箱：断网、环境变量、超时、输出超限、残留子进程；
  - 其他：清单、信任检查、安装、示例插件、确定性检查，以及文档附录与示例代码一致。

### 修改
- **插件协议**：
  - 插件不再返回修改操作列表，改为读入 `{plan_version, plugin, config, host, plan, assets_dir}`，写出 `{plan, warnings}`，即修改后的完整计划；
  - kilnd 比对前后差异，自动标注来源（`plugin:<名称>`、`kiln+plugin:<名称>`），插件删除的项记为提示 `plugin.removed`；
  - 插件写的 `source` 不再起作用，可以省略。
- **插件位置与用户**：
  - 插件从 `/etc/kiln/plugins/<名称>`（单个文件）改为 `/usr/lib/kiln/plugins/<名称>/`（目录）；
  - `--plugin-user` 的默认值从 `nobody` 改为 `kiln-plugin`；
  - 超时由清单的 `timeout_ms` 决定，默认 10 秒，最多 60 秒。
- **插件失败的报错**：写明退出码或信号，例如「退出码 1：…」。
- **`kiln plan`**：插件列表显示为「plugins (in order)」。
- **项目说明、架构、配置参考、项目规划、README**：按新的插件机制更新。

### 删除
- **v0.1.0 的插件协议**：操作列表（`set_option`、`add_arg` 等）和 `kilnd/src/plugins.rs`。

---

## [v0.1.0] - 2026-12-16（M1 配置与计划引擎：虚拟机配置 · 宿主机探测 · 启动计划 · 插件扩展点）

可以保存虚拟机配置、探测宿主机、在开机前预览完整的启动计划。还不能真正启动虚拟机（M2）。

### 新增
- **`kiln-spec`（虚拟机配置）**：
  - 每台虚拟机一个 TOML 文件，覆盖 CPU、内存、固件、TPM、Hyper-V、磁盘、网络、PCI/USB 直通、显示、宿主机调优、硬件身份、插件和 QEMU 选项；
  - 拒绝未知字段，逐字段校验，一次报出所有问题和字段路径；
  - 格式版本（`schema`）与逐级迁移机制；拒绝由更新版本写入的文件；
  - 补写身份种子时保留原文和注释。
- **`kiln-hostinfo`（只读宿主机探测）**：
  - 读取 CPU 拓扑、L3 缓存域、首选核排名、调频策略，以及内存与大页、KVM 模块参数、IOMMU 组、PCI 与 USB 设备；
  - 读取 QEMU 固件描述文件，`/etc` 下的同名文件可以覆盖或屏蔽；
  - 读取 `bridge.conf`，以及与虚拟机相关的内核启动参数；
  - 不记录 USB 序列号和无关的内核启动参数；读不到的项记入 `problems`，探测本身不会失败。
- **`kiln-plan`（计划引擎，纯函数）**：
  - 生成结构化的 QEMU 参数（每个参数有唯一 ID 和来源）及 argv，以及辅助进程（swtpm）、启动前准备、宿主机改动（带当前值）、绑核、解析后的身份和分级提示；
  - **自动绑核**：整核分配，优先放进同一个 L3 域和更快的核，至少给宿主机留一个核；
  - **固件**：按固件描述文件挑选，安全启动模板未预置密钥时给出警告；
  - **设备布局**：每个 PCIe 设备独占 root port，另留 2 个热插拔端口；同一物理槽的直通功能合成一个多功能设备；
  - **直通检查**：设备不存在、IOMMU 未开启、同组设备没有全部列出、桥设备都报错；启动显卡给出警告；
  - **Hyper-V**：使用推荐的一组优化，排除某一项时连带排除依赖它的项；
  - **硬件身份**：UUID、序列号、磁盘序列号、MAC 由种子派生，配置里写明的值优先；
  - **插件协议（版本 1）**：插件修改的 QEMU 参数会标注来源；一次插件调用的修改要么全部生效，要么全部不生效；kilnd 依赖的参数受保护。
- **kilnd**：
  - 新接口 `GET /v1/host`、`GET /v1/vms`、`GET|PUT /v1/vms/{name}`、`GET /v1/vms/{name}/plan`、`POST /v1/plan`；
  - 配置文件原子写入 `<config_dir>/vms/`，缺少种子时自动生成；
  - 插件运行器：检查插件的所有者和写权限，以 `--plugin-user`（默认 `nobody`）运行，清空环境变量，10 秒超时，输出上限 1 MiB；
  - 新参数 `--config-dir`、`--state-dir`、`--run-dir`、`--qemu`、`--swtpm`、`--plugin-user`。
- **kiln 命令行**：`host`、`vm list|show|apply`、`plan <名称>` / `plan --file`（`--argv` 只输出命令行；计划有错误时退出码为 2）。
- **kiln-client**：`host`、`list_vms`、`get_vm`、`put_vm`、`plan_vm`、`plan_toml`，只向守护进程发送合法的虚拟机名称。
- **测试**：
  - 测试总数从 31 项增至 73 项；
  - 计划快照（insta）：Win11 和最小 Linux 两份配置在本机宿主机样本上，以及 Win11 在小型 Intel 宿主机上的错误清单；
  - 与旧版 vm-studio 实际 Win11 启动参数的对照验收测试；
  - 插件进程的输入输出、超时、权限测试；
  - 真实 socket 上的配置保存与计划接口测试。
- **文档**：
  - `docs/ARCHITECTURE.md`：进程与信任边界、crate 划分与依赖方向、启动数据流；
  - `docs/CONFIG.md`：配置字段、默认值与插件协议参考。

### 修改
- **`kiln-api`**：
  - 错误格式新增 `issues`（字段级问题列表）；
  - 新增 `VmSummary`、`VmDocument`；
  - 重新导出配置、宿主机信息、计划的类型，因此依赖 `kiln-spec`、`kiln-hostinfo`、`kiln-plan`（只用数据类型）。
- **kilnd**：新增 `serve_with`，可以传入自定义设置；原来的 `serve` 使用默认设置。
- **项目规划**：
  - M1 标为完成，并记录验收结果，包括与旧版的差异：启用了 Hyper-V 优化；不内置隐藏虚拟化特征、仿冒厂商型号等功能；
  - 「目标工程结构」改为链接到架构文档。
- **项目说明、README**：补充配置、计划引擎、插件、新接口与命令、路径和验证结果；README 增加开发运行示例和快照更新命令。

---

## [v0.0.2] - 2026-12-16（工程规范：依赖统一 · xtask 代码生成 · 格式规则 · 里程碑确认）

只改工程规范和文档，没有改变三个程序的功能。

### 新增
- **xtask**：新增 `crates/xtask` 和 `cargo xtask` 别名（`.cargo/config.toml`）。
  - `cargo xtask codegen` 生成 `api/openapi.json`；
  - 加 `--check` 时只检查、不写文件，文件过期时返回失败。
- **CI**：新增「生成文件是否最新」检查，先执行 `cargo xtask codegen`，再用 `git diff --exit-code` 确认没有差异。
- **格式规则**：
  - `rustfmt.toml`：edition 2024，行宽 100；
  - `.editorconfig`：Rust 用 4 空格缩进，其余文件 2 空格；LF 换行，文件末尾留换行。
- **项目规划**：
  - 新增「目标工程结构」：M1 起拆出 `kiln-spec`、`kiln-hostinfo`、`kiln-plan`、`kiln-qmp`、`kiln-exec`，`kilnd` 只负责组装；
  - 写明各 crate 之间只能单向依赖；
  - 写明前端放在 `web/`，生成的类型放在 `web/src/lib/api/`。
- **各 crate 清单**：新增 `description` 字段。

### 修改
- **依赖管理**：所有依赖的版本统一写在根 `Cargo.toml` 的 `[workspace.dependencies]`（内部 crate 也一样），各 crate 改为 `xxx.workspace = true`，需要的功能在各自清单里追加。
- **OpenAPI 生成**：生成逻辑统一为 `kilnd::api::openapi_json()`，`cargo xtask codegen`、`kilnd openapi` 和一致性测试共用；测试失败时提示运行 `cargo xtask codegen`。
- **里程碑**：确认 M1–M5 的划分并写明验收标准。
  - M1：配置与计划引擎（纯计算）；
  - M2：QEMU 生命周期与 QMP；
  - M3：宿主机改动执行与回滚；
  - M4：前端与远程画面；
  - M5：安全加固。
- **README 与项目说明**：
  - 写明 `crates/kiln-cli` 生成的可执行文件名为 `kiln`；
  - 补充 xtask、依赖管理与格式规范的说明。

### 删除
- 删除 `kilnd` 中未使用的 `serde` 依赖，以及 `kiln-gateway` 中未使用的 `hyper`、`hyper-util` 依赖。
- 删除一致性测试中靠环境变量 `KILN_UPDATE_OPENAPI` 写入文件的模式，改由 `cargo xtask codegen` 负责。

---

## [v0.0.1] - 2026-12-16（M0 骨架：守护进程 · Web 网关 · 命令行 · 认证）

首个版本，搭好三进程骨架与认证链路，尚不能管理虚拟机。

### 新增
- **守护进程 `kilnd`**：
  - 只监听 Unix socket（默认 `/run/kiln/kilnd.sock`，0660 root:kiln）；
  - 支持 systemd socket 激活；
  - 安全地替换失效的旧 socket；
  - 按 `SO_PEERCRED` 和附加组校验每个调用者，不允许的调用者返回 403。
- **守护进程 API v1**：`GET /v1/health`、`GET /v1/version`、`GET /v1/whoami`，错误统一为 `{"code","message"}` 格式。
- **Web 网关 `kiln-gateway`**：
  - 以普通用户运行，默认只监听本机 `127.0.0.1:8730`；
  - 600 权限的令牌文件，常量时间比较令牌；
  - `login-url` 生成登录链接，令牌放在 URL 片段里，不会发给服务器；
  - `HttpOnly; SameSite=Strict` 会话 Cookie，也支持 Bearer 令牌；
  - 校验 Host（防 DNS 重绑定）与 Origin（防跨站请求伪造）；
  - 把 `/api/*` 转发给 kilnd，转发时去掉网关自己的凭据；
  - 所有响应带安全响应头；
  - 自带临时页面，可以登录并查看守护进程状态，深浅色跟随系统。
- **命令行 `kiln`**：`status`、`version`、`whoami` 三个子命令，支持 `--json`，连接失败时给出原因提示。
- **共享库**：`kiln-api`（数据类型与 OpenAPI schema）、`kiln-client`（Unix socket HTTP 客户端）。
- **OpenAPI**：`api/openapi.json` 由代码生成，与代码不一致时测试失败。
- **打包**：`kilnd.socket`、`kilnd.service`、`kiln-gateway.service`（用户单元）、`sysusers.d/kiln.conf`。
- **CI**：GitHub Actions 运行格式检查、clippy（警告视为错误）、全部测试，以及 Rust 1.88 编译检查。
- **测试**：31 项自动化测试，覆盖调用者校验、socket 处理、令牌与会话、Host/Origin 规则、网关对接真实 kilnd 的完整流程。
- **文档**：项目说明、更新日志、项目规划。
