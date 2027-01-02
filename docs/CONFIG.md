# Kiln 虚拟机配置参考

[文档导航](INDEX.md) · [完整示例](#完整示例) · [CPU](#cpupin) · [时钟](#clock) · [自启、重启与服务](#lifecycle) · [带参数启动](#带参数启动参数组) · [USB](#usb-设备) · [宿主机配置](#宿主机配置hosttoml) · [格式版本](#格式版本)

每台虚拟机一个 TOML 文件，存放在 `/etc/kiln/vms/<名称>.toml`。用 `kiln vm apply <文件>` 保存，用 `kiln plan <名称>` 查看启动计划。

- **未知字段**：一律报错，拼错的字段不会被悄悄忽略。
- **留空的字段**：取默认值。标为「随系统」的默认值由 `guest.os` 决定。
- **校验失败**：Kiln 会逐项指出所有问题的位置，如 `disk[1].path`。
- **保存时**：Kiln 补上缺少的 `id` 和 `identity.seed`，其余内容和注释原样保留。

---

## 完整示例

下面展示 Win11 的配置写法。使用前请按宿主机实际情况修改磁盘路径、PCI 和 USB 标识，移除没有安装的 `my-plugin` 示例。只想验证配置和计划时，可先试 [README 的无磁盘示例](../README.zh-CN.md#开发运行无需-root)。

```toml
schema = 2                 # 配置格式版本，必填
name = "win11"             # 名称，也是文件名：小写字母、数字、- 和 _
# id = "…"                 # 虚拟机 ID（UUID）；第一次保存时自动写入，之后不要改，复制配置时删掉
description = "工控上位机"

[lifecycle]                # 都可以不写
autostart = false          # 宿主机开机后自动启动
autostart_order = 0        # 开机自启的顺序，小的先启动
autostart_delay = "0s"     # 这台启动后等多久再启动下一台（s、m、h，最多 24h）
on_crash = "stop"          # 崩溃后：stop（保持停止）| restart（重新启动）
restart_limit = "3/10m"    # restart 时，10 分钟内最多重启 3 次，再崩溃就停下
# services = ["kiln-gpu-handoff.service"]   # 虚拟机运行期间打开的宿主机服务，见下文「宿主机服务」

[guest]
os = "windows"             # windows | linux | other（默认）

[cpu]
cores = 8
threads = 2                # 每核线程数，默认 1
sockets = 1                # 默认 1
model = "host"             # host（默认）或 QEMU CPU 型号
pin = "exclusive"          # exclusive（默认，写 "auto" 也是它）| shared | none | 宿主机 CPU 列表，如 "0-15"
# emulator_cpus = "16-31"  # QEMU 其他线程用的 CPU；默认是宿主机保留的核
# iothread_cpus = "16-17"  # 磁盘 IO 线程用的 CPU；默认和 QEMU 其他线程在一起
cache = "auto"             # auto（默认）| host | emulated
# 下面几项在虚拟机运行期间改动宿主机，停止时还原；前三项需要独占的核
isolate_host = true        # 宿主机进程（init/system/user）不占用 vCPU 的 CPU
migrate_irqs = true        # 宿主机中断移出 vCPU 的 CPU（VFIO 设备的中断除外）
performance = true         # vCPU 所在 CPU 的调频策略切到 performance
vcpu_nice = -10            # vCPU 线程的 nice 值，-20 到 19
guest_pm = true            # 让客户机自己管理 CPU 空闲，只适合 vCPU 独占 CPU 的情况

[memory]
size = "8G"                # 带单位：M、G、T
prealloc = true            # 启动前分配好全部内存，默认 false
hugepages = false          # 使用宿主机预留的 2M 大页，默认 false

[firmware]
type = "uefi"              # uefi（默认）| bios
secure_boot = "auto"       # on | off | auto（默认：Windows 开）
# code = "/path/OVMF_CODE.fd"           # 一般不用写，Kiln 按宿主机的固件描述文件挑选
# vars_template = "/path/OVMF_VARS.fd"

[tpm]
enable = "auto"            # 软件 TPM 2.0（swtpm）：on | off | auto（默认：Windows 开）

[hyperv]
enable = "auto"            # Hyper-V 优化：on | off | auto（默认：Windows 开）
exclude = []               # 要排除的优化项，如 ["stimer-direct"]

[clock]                    # 每一项都默认 auto，一般不用写
source = "auto"            # auto | hyperv | kvmclock | tsc
invtsc = "auto"            # auto | on | off
tsc_frequency = "auto"     # auto | 频率，如 "2.5GHz"
hpet = "auto"              # auto | on | off
rtc_base = "auto"          # auto | utc | localtime
# rtc_timezone = "Asia/Shanghai"  # RTC 从本地时间开始时用哪个时区；不写就用宿主机的
rtc_driftfix = "auto"      # auto | slew | none
pit_lost_ticks = "auto"    # auto | discard | delay
kvmclock = "auto"          # auto | on | off

[[disk]]
path = "/var/lib/kiln/images/win11.qcow2"   # 绝对路径；/dev/ 下的块设备也可以
# id = "system"            # 默认 disk0、disk1……
# format = "qcow2"         # qcow2 | raw；默认按扩展名判断
bus = "nvme"               # nvme | virtio | sata；随系统：Windows 默认 nvme，其他默认 virtio
cache = "none"             # none（默认，绕过宿主机缓存）| writeback | unsafe；在 btrfs 上见下文「磁盘镜像放在 btrfs 上」
aio = "native"             # io_uring（默认）| native（需要 cache = "none"）| threads
discard = true             # 把 TRIM 传给镜像，默认 true
# iothread = "auto"        # auto | on | off；只有 virtio 磁盘能用，auto 时 virtio 磁盘各有一个 IO 线程
boot = 1                   # 启动顺序，数字小的先启动
# serial = "…"             # 默认由身份种子生成
# readonly = false

[[disk]]
path = "/srv/iso/win11.iso"
media = "cdrom"            # disk（默认）| cdrom；光驱固定接 SATA、只读

[[network]]
mode = "user"              # user（QEMU 内置 NAT）| bridge | tap
# model = "e1000e"         # virtio | e1000e | igb；随系统：Windows 默认 e1000e，其他默认 virtio
forward = ["tcp:127.0.0.1:2222-22"]   # 只用于 user 模式；地址省略时只监听 127.0.0.1
# mac = "…"                # 默认由身份种子生成

[[network]]
mode = "bridge"
bridge = "br0"             # 需要 /etc/qemu/bridge.conf 里有 allow br0
enable = false             # 暂时停用，配置保留

[[pci]]
address = "0000:01:00.0"   # 同一 IOMMU 组的设备必须全部列出
[[pci]]
address = "0000:01:00.1"
# rom = "/path/vbios.rom"
# force = true             # 宿主机正在用的设备（亮着的屏幕、已挂载的存储、默认路由的网卡）默认不能直通；写 true 改为警告

# [[acpi_table]]           # 额外的 ACPI 表，可以写多个，见下文
# file = "/var/lib/kiln/acpi/battery.aml"

[[usb]]
vendor = "0x373b"
product = "0x101b"
port = "1"                 # 客户机 USB 端口：1–15，经集线器时写 1.2
optional = true            # 没插时照常启动

[display]
type = "vnc"               # vnc（默认，经 Unix socket，不开 TCP 端口）| none
vga = "virtio"             # std | virtio | bochs；随系统：Windows 默认 std，其他默认 virtio
resolution = "1920x1080"
tablet = true              # USB 绝对定位设备，远程画面里鼠标对得准；默认 true
input = false              # 允许网页接管键鼠；默认 false：远程画面只能看，kilnd 丢掉一切键鼠、剪贴板和改分辨率的消息。连接时读取，改了马上生效

[controllers]
usb = true                 # USB 控制器；默认 true，虚拟机运行中可以随时接入 USB 设备

[kvm]                      # KVM 模块参数：对整台宿主机生效，运行期间设置，停止时还原
halt_poll_ns = 50000       # 同时运行的虚拟机必须一致，不一致时后启动的拒绝启动

[identity]                 # 客户机看到的是哪台电脑；用 kiln vm identity 查看和更换，见下文「身份」
# seed = "…"               # 64 位十六进制；保存时自动生成，不要手改
# uuid = "…"               # 默认由种子生成；从旧虚拟机迁移时可以沿用原值
# serial = "…"             # 系统与机箱序列号
# board_serial = "…"
# brand = "dell"           # 电脑的品牌，由插件提供；不写时按插件自己的配置

[[plugin]]                 # 计划插件，按顺序执行
name = "my-plugin"         # /usr/lib/kiln/plugins/my-plugin/
config = { level = 2 }     # 原样传给插件

[qemu]
# binary = "/usr/bin/qemu-system-x86_64"   # 只这台用；不写时用 host.toml 的 [qemu] binary，再没有就用 kilnd 的 --qemu
# machine = "q35"                          # q35（最新版本）或 pc-q35-<版本>
# extra_args = ["-device", "virtio-rng-pci"]  # 原样追加到命令行

[[qemu.arg]]               # 改 Kiln 生成的某个参数，按计划里的参数 ID（kiln plan <名称> --json 可看）
id = "rtc"
set = { driftfix = "none" }  # 设置选项，没有就加上
# unset = ["clock"]          # 去掉选项
# value = "base=utc"         # 整个值换掉
# remove = true              # 整条参数去掉（不能和上面三项一起写）

[[qemu.arg]]               # 新加一条参数
flag = "-device"
value = "virtio-rng-pci,id=rng0"
# id = "rng0"              # 不写时为 user:<序号>

[[qemu.arg]]               # 参数组：平时不生效，kiln vm start win11 --with no-invtsc 才带上
with = "no-invtsc"
id = "cpu"
unset = ["invtsc"]
```

## 字段说明

### cpu.pin

CPU 由宿主机统一分配：宿主机先留出自己用的核（见下面的「宿主机配置」），其余的核在虚拟机启动时分给它们。

| 写法 | 效果 |
| :--- | :--- |
| `exclusive`（默认） | 独占。启动时 kilnd 从空闲的物理核里分给它整核（包括超线程的兄弟线程），每个 vCPU 绑到一个核上，运行期间别的虚拟机用不到这些核。挑选规则：优先放进同一个 L3 缓存域，优先选固件标出的更快的核。空闲的整核不够时拒绝启动，并说明哪些虚拟机占用了哪些核 |
| `shared` | 共享。vCPU 不一一绑定，在共享池里浮动：共享池是除去宿主机保留的核、和独占虚拟机占用的核之后剩下的 CPU。独占虚拟机启动或停止时，共享虚拟机会被自动挪到新的共享池里 |
| `none` | 不绑核，vCPU 可以在宿主机的任何 CPU 上运行 |
| `"0-7,16-23"` | 手动指定：第 *i* 个 vCPU 绑到列表里第 *i* 小的 CPU，数量必须等于 vCPU 数。客户机开了超线程（`threads` 大于 1）且列表里都是完整的物理核时，改为按物理核配对：客户机的核按顺序对应列表里的物理核，同一个核的 vCPU 绑到它的超线程兄弟上（不管宿主机怎么给兄弟线程编号）。运行期间这些 CPU 归它所有：和正在运行的虚拟机冲突时拒绝启动，用到宿主机保留的核时给警告 |

- **QEMU 的其他线程**（设备模拟、I/O）：`exclusive` 和手动指定时，默认放在宿主机保留的核上，优先选和 vCPU 同一个 L3 缓存域的；`shared` 时和 vCPU 一起在共享池里浮动。`cpu.emulator_cpus` 可以改写。
- **磁盘的 IO 线程**：每个 virtio 磁盘默认各有一个 IO 线程（`disk.iothread`），读写不用等 QEMU 主线程。NVMe 和 SATA 磁盘没有 IO 线程，写 `iothread = "on"` 会报错。IO 线程默认和 QEMU 的其他线程在一起，`cpu.iothread_cpus` 可以改写。
- **依赖绑核的三项**（`cpu.isolate_host`、`cpu.migrate_irqs`、`cpu.performance`）只能用于 `exclusive` 和手动指定。
- **`"auto"`**：和其他项一样，显式写 `pin = "auto"` 等于不写，即 `exclusive`。
- **预览**：`kiln plan` 按当前其他虚拟机的占用情况算出分配结果，并说明原因；实际分配在启动时进行，可能和预览不同。
- **旧文件**：schema 1 的 `pin = "auto"` 读取时自动改为 `exclusive`。

### 运行中调整

虚拟机运行时可以改这些项，不用重启（`kiln vm adjust`，或 `POST /v1/vms/{name}/adjust`）：

| 项 | 命令行参数 |
| :--- | :--- |
| `cpu.pin` | `--pin` |
| `cpu.emulator_cpus`、`cpu.iothread_cpus` | `--emulator-cpus`、`--iothread-cpus`（`default` 恢复默认） |
| `cpu.vcpu_nice` | `--nice`（`default` 恢复默认） |
| `cpu.isolate_host`、`cpu.migrate_irqs`、`cpu.performance` | `--isolate-host`、`--migrate-irqs`、`--performance`（`on` / `off`） |
| `kvm.halt_poll_ns` | `--halt-poll-ns`（`default` 恢复默认） |

- **生效范围**：默认只对这次运行生效，虚拟机停止后回到配置文件里的设置；加 `--save` 同时写进配置文件，注释和格式保留。改了 vCPU 位置时，写进去的是 `pin` 的 CPU 列表。
- **独占的核**：只改别的项时，`exclusive` 的虚拟机保留现在的核。
- **要重启的改动**：kilnd 按改动后的配置重新生成计划，QEMU 参数、辅助进程或直通设备有任何不同都会拒绝，什么也不改，并列出要重启才能生效的参数。例如从不绑核改成绑核，客户机看到的缓存信息（`cpu.cache` 为 `auto` 时）会变，要重启。
- **失败**：宿主机改动或移动线程失败时，恢复原来的设置。

### cpu.cache

`auto` 只在 `model = "host"`、并且所有 vCPU 绑在同一个 L3 缓存域里时，把宿主机的缓存信息交给客户机；其他情况用 QEMU 模拟的缓存信息。

### clock

客户机用哪个时钟计时，以及相关的计时设备。每一项默认 `auto`，按客户机系统和宿主机决定：

| 键 | `auto` 的取值 |
| :--- | :--- |
| `source` | Windows 且启用了 Hyper-V 时钟（`hv-time`）：`hyperv`；Windows 没有 Hyper-V 时钟：`tsc`；其他系统：`kvmclock` |
| `invtsc` | 宿主机 CPU 有恒定 TSC、内核也信任 TSC，并且 `cpu.model = "host"` 时开；`source` 为 `tsc` 时总是开 |
| `tsc_frequency` | 不指定，由 KVM 取宿主机的 TSC 频率，运行期间不变 |
| `hpet` | Windows 或 `source` 为 `tsc` 时关，其他用 QEMU 的默认值 |
| `rtc_base` | Windows：`localtime`；其他：`utc` |
| `rtc_driftfix` | Windows 或 `source` 为 `tsc` 时 `slew` |
| `pit_lost_ticks` | Windows 或 `source` 为 `tsc` 时 `discard`，其他用 QEMU 的默认值 |
| `kvmclock` | `source` 为 `tsc` 时关 |

- **客户机用 TSC 计时**（`source = "tsc"`，没有 Hyper-V 时钟的 Windows 默认就是这样）：
  - 打开 `invtsc`，宿主机 CPU 没有恒定 TSC 时报错；
  - 关掉 HPET 和 kvmclock，PIT 丢失的节拍丢弃，RTC 补发丢失的中断；
  - 启用了 Hyper-V 时不开 `hv-time`（以及依赖它的 `stimer`）；
  - vCPU 没有绑核，或者 vCPU 所在的 CPU 没有固定调频时给警告。
- **宿主机 TSC 不稳定**：内核开机时发现各个核的 TSC 对不上，会停用 TSC，改用 HPET 等时钟源。这时 `invtsc = "auto"` 不打开，并在计划里说明；客户机必须用 TSC 计时时仍然打开，并给警告。根本的解决办法在宿主机上：先更新 BIOS，没修好可以在开机时对齐各核 TSC，见 [HOST_TSC.md](HOST_TSC.md)。
- **客户机用另一个时区**（`rtc_timezone`）：Windows 把主板时钟（RTC）当本地时间，所以 `rtc_base` 默认是 `localtime`，也就是宿主机的本地时间。客户机要用另一个时区时（例如宿主机是纽约时间，Windows 要北京时间），写 `rtc_timezone = "Asia/Shanghai"`（tz 数据库的名称），Kiln 让 QEMU 在这个时区里运行，RTC 就从北京时间开始；Windows 里的时区也要设成同一个，否则开机后时间会差几个小时，要等联网对时才纠正。只在 RTC 从 `localtime` 开始时有用，`rtc_base = "utc"` 时没用上并给警告；宿主机上没有这个时区（`/usr/share/zoneinfo/<名称>`）时计划报错。它只改 RTC 的起点，和计时方式（Hyper-V 时钟、TSC）无关。插件不能改它。
- **矛盾的组合会报错**：例如 `source = "hyperv"` 却关掉了 Hyper-V，或者 `source = "kvmclock"` 却写了 `kvmclock = "off"`。
- **预览**：计划里的 `clock.summary` 提示列出所有项的实际取值。

### 虚拟机 ID

- `id` 是 Kiln 内部用来认这台虚拟机的 UUID，和给客户机看的 `identity.uuid` 无关。首次保存、启动虚拟机或 kilnd 启动迁移时补写缺少的 ID，保留注释和排版。查看配置和状态不会改写文件。
- 存储目录按它存放：`/var/lib/kiln/vms/<ID>/`（UEFI 变量 `nvram.fd`、TPM 状态、配置历史、用过的身份、快照、日志）。所以删掉后同名重建是一台新的虚拟机，不继承任何东西。
- 保存时不能改 `id`。复制一份配置当新虚拟机时删掉 `id` 让它重新生成；手工复制文件造成 ID 重复时，已有归属的原机仍可管理，副本不能操作原机。冷启动时无法判断归属就拒绝两份配置，直到消除重复。

### lifecycle

- **期望状态**：`kiln vm start` 之后这台「应该运行」，`shutdown`、`stop` 或客户机自己关机之后「应该停止」。kilnd 按它行事，记在存储目录的 `desired.json`。
- **开机自启**：宿主机重新开机后，只有 `autostart = true` 的虚拟机会启动，关机前在运行、但没有设 `autostart` 的不会。按 `autostart_order` 从小到大启动，同序按名称，每台启动成功后等该台设置的 `autostart_delay` 再启动下一台。启动失败会记为停止，同一次开机内重启 kilnd 不会再自动尝试。要 kilnd 开机就运行：`systemctl enable kilnd.service`。
- **崩溃**：客户机崩溃（需要 `pvpanic` 设备和客户机系统自带的驱动）、QEMU 异常退出，或者 kilnd 不在时虚拟机停了，都算崩溃。`on_crash = "stop"` 时保持停止；`"restart"` 时重新启动，在 `restart_limit` 的时间窗里超过次数就停下，并在事件日志里记一笔。
- **宿主机服务**：`services` 列出虚拟机运行期间要打开的 systemd 服务，用来做自己的准备和收尾。Kiln 自带一个 `kiln-gpu-handoff.service`：启动前让桌面放开要直通的显卡，关机后再还给桌面，见 [GPU_HANDOFF.md](GPU_HANDOFF.md)。启动时，先按顺序打开它们，再做 Kiln 的宿主机改动；停止时，改动全部还原后再倒着关掉。虚拟机启动失败时，已经打开的也会关掉。
  - 只能写名为 `kiln-<名称>.service` 的服务，自己写的由 root 装到 `/etc/systemd/system`。这样，能改虚拟机配置的人开不了宿主机的其他服务。
  - 服务只是帮手：没装或打不开时，事件日志里记一条警告，写明原因，虚拟机照常启动。服务用 `systemd-notify --status=…` 说的话会原样显示，单元里要写 `NotifyAccess=all`。
  - 一般写成 `Type=oneshot` 加 `RemainAfterExit=yes`：`ExecStart=` 做准备，`ExecStopPost=` 收尾。准备失败时 `ExecStopPost=` 也会运行。
  - 本来就开着的服务，Kiln 不动，虚拟机停止时也不关。几台虚拟机写了同一个服务，最后一台停止后才关。
  - 打开、关闭各最多等 3 分钟，这期间其他虚拟机要排队等它。服务里不要调用 `kiln`，两边会互相等。
  - 整台宿主机关机时，由 systemd 按单元里写的顺序关。要等虚拟机关完再关，就写 `Before=kilnd.service`。
  - 要直通的设备宿主机正在用时，没写 `services` 会报错，写了只给警告，因为服务可能正是来让它放开的。服务打开后、换驱动前再查一次，还在用就不启动。
- 每次运行怎么结束的，`kiln vm status <名称>` 和 `GET /v1/vms/{name}/status` 的 `last_exit` 能看到；QEMU 的日志用 `kiln vm logs <名称> latest` 看。

### 身份

| 项目 | 默认来源 |
| :--- | :--- |
| UUID | 由 `identity.seed` 派生 |
| 系统、主板、机箱序列号 | 由 `identity.seed` 派生 |
| 磁盘序列号 | 由 `identity.seed` 派生 |
| 网卡 MAC | 由 `identity.seed` 派生，且是本地管理的单播地址 |
| 品牌、型号 | 由插件决定，例如 [kiln-hardware-profile](https://github.com/kiln-vm/kiln-hardware-profile)；没有这样的插件时是 QEMU 的默认值 |

- **派生方式**：同一台虚拟机每次得到相同的值，不同虚拟机之间互不相关，也不会复制宿主机的值。
- **需要沿用原值时**：比如保持 Windows 激活或软件授权，可以逐项写明。
- **种子**：不要手改，否则这些值都会变。要换一整套时用下面的命令。

`kiln vm identity` 查看和更换整套身份：

| 命令 | 作用 |
| :--- | :--- |
| `kiln vm identity list <名称>` | 列出这台虚拟机用过的所有身份，`*` 是下次启动用的那个；最后一行是可以选的品牌 |
| `kiln vm identity show <名称> [序号]` | 一个身份的品牌、型号和全部编号；不写序号时看下次启动用的那个 |
| `kiln vm identity create <名称> [--brand 品牌]` | 生成一个新的并换上；不写品牌时沿用现在的 |
| `kiln vm identity use <名称> <序号>` | 换回列表里的一个，品牌一起换回来 |

- **都留着**：每个身份的序号不变，也不会被清掉。手工改过的 `[identity]`，在保存或启动虚拟机时记下来。第一次使用时，以前的身份从配置历史里找回来，时间是能查到的最早时间。
- **下次启动生效**：命令改的是配置里的 `[identity]`，虚拟机开着也能执行。
- **先检查再保存**：没有这个品牌、或者插件失败时不保存。插件觉得不搭的（例如台式机的品牌配笔记本处理器）不拦，只给警告。
- **不变的**：磁盘里的内容、TPM 状态，以及在别处写明的编号（如 `[[network]]` 的 `mac`），后者会列出来。换了编号后 Windows 可能要求重新激活。
- **品牌**：由这台虚拟机的插件提供，写在 `identity.brand`，优先于插件自己的预设。用 `--skip-plugin` 跳过这个插件启动时，品牌不起作用。

### USB 设备

- **配置里的 `[[usb]]`**：开机时接入，按厂商和产品 ID 找设备；没插时 QEMU 等它出现再连接，`optional = true` 时直接跳过。拔掉再插回会自动连回（见下）。宿主机上插着多个相同 ID 的设备时，Kiln 不知道该交哪个，一个都不交给虚拟机（生成计划时会提示）：拔掉多余的，或者启动后按总线和地址接入。
- **运行中接入和移除**：只对这次运行生效，不改配置。
  - 按「总线和地址」接入（`lsusb` 显示的 Bus 和 Device）：只连这一个设备，拔掉再插回不会自动连回；
  - 按「厂商和产品 ID」接入：拔掉再插回会自动连回；宿主机上有多个相同 ID 的设备时要改用总线和地址。
  - 移除时等客户机里的设备真正消失才算完成；只能移除 USB 设备。
- **拔掉再插回**：设备插回后是一个新的设备文件，归 root。kilnd 监听宿主机的 USB 插拔事件，等 udev 处理完，就把新的设备文件交给 QEMU 的用户，QEMU 几秒内自己连上；事件记录里会有一条「USB 设备 … 插回了」。插回时宿主机上有多个相同 ID 的设备，同样一个都不交，事件记录里给出警告。收不到插拔事件时（很少见）事件记录里也会说明，kilnd 会在 30 秒后尝试重新打开事件监听，恢复时重新核对设备。QMP 失联后每 10 秒尝试重连，连上后也会补查设备。适用于配置里的 `[[usb]]` 和按厂商和产品 ID 接入的设备。USB 转串口（CH340、CP210x 等）也是这样直接映射，客户机里装对应驱动就是一个串口。
- **USB 控制器**：每台虚拟机默认都有，所以随时能接入。`[controllers] usb = false` 可以去掉它，这时不能有 `[[usb]]` 和 VNC 触控板。

### 磁盘镜像放在 btrfs 上

btrfs 默认给每个文件的数据算校验和（CachyOS、Arch 等默认就是 btrfs）。磁盘用默认的 `cache = "none"`（直接读写，绕过宿主机缓存）时，btrfs 在 QEMU 读进来的内存上核对校验和；客户机（尤其是 Windows）在读的过程中改动那块内存，就会对不上，btrfs 报读盘错误，QEMU 再转给客户机。

- **表现**：内核日志里有 `BTRFS warning … csum failed` 和 `direct IO failed`，QEMU 日志（`kiln vm logs`）里有 `aio failed: Input/output error`。盘上的数据没有坏，只是那次读失败了。
- **影响**：客户机一般会重试，感觉不到；恰好读页面文件、注册表这类关键数据又重试失败时，可能程序崩溃、蓝屏或卡死。
- **做法**：把镜像放进关闭了数据校验的目录。`+C` 只对之后新建的文件生效，所以要复制，不能移动；虚拟机关机后再做：

  ```bash
  mkdir /var/lib/kiln/images
  chattr +C /var/lib/kiln/images
  cp --reflink=never --sparse=always /旧位置/win11.qcow2 /var/lib/kiln/images/
  lsattr /var/lib/kiln/images/win11.qcow2   # 带 C 才对
  ```

  再把配置里的 `path` 改到新位置，确认能启动后删掉旧文件。速度不变（还免了写时复制带来的碎片）；代价是这些文件没有校验，btrfs 发现不了它们的静默损坏，也不再压缩。libvirt 的 `/var/lib/libvirt/images` 也是这样设的。
- **不建议**：改成 `cache = "writeback"`，每次读写要在宿主机内存里多拷一遍，延迟不稳；也不建议在整个文件系统上关校验（`nodatasum` 挂载选项），那样所有文件都失去校验，而且只对新文件生效。

### acpi_table

给客户机加编译好的 ACPI 表（`.aml`/`.dat`，含表头），按文件里的顺序用 `-acpitable file=…` 传给 QEMU。路径必须是绝对路径，不能重复；文件是否存在、表头长度是否正确由 QEMU 在启动时检查，出错时启动失败并给出 QEMU 的报错。

典型用途：笔记本的 NVIDIA 独显直通后，驱动看不到电池会停在错误 43，需要一张只描述电池的 SSDT。Kiln 不内置任何表文件。

### 插件

- **安装位置**：插件装在 `/usr/lib/kiln/plugins/<名称>/`，用 `sudo kiln plugin install <目录>` 安装，`kiln plugin list` 查看。
- **启用**：在配置里按顺序写 `[[plugin]]`，`config` 原样传给插件。
- **执行**：预览、启动和运行中调整都会重新生成计划并运行插件。任何一个失败，计划就带上错误。
- **查看效果**：插件改了什么，在 `kiln plan` 里可以看到。

插件的协议、隔离方式、限制、测试方法和示例，见 [PLUGINS.md](PLUGINS.md)。

### 改 QEMU 参数（qemu.arg）

- **顺序**：Kiln 按配置生成参数（包括 `extra_args`）→ 这里的改动 → 只用这一次启动的改动 → 插件。插件最后执行，看得到你的改动。
- **按 ID 找参数**：ID 就是计划里的 `id`，如 `cpu`、`rtc`、`net0`、`netdev:net0`、`extra:0`，用 `kiln plan <名称> --json` 查看。由配置字段决定的参数（核数、内存、磁盘、网卡、直通设备等）建议在对应的配置项里改，这里改的会覆盖它们。
- **锁住的参数**：Kiln 必须用的参数（`name`、`S`、`nodefaults`、`no-user-config`、`action`、`qmp`、`vnc`、`sandbox`）不能改、不能删，也不能新加控制通道一类的选项（`-qmp`、`-monitor`、`-daemonize` 等），和插件是同一份清单（见 PLUGINS.md §12）。写了的话计划带错误、不能启动，并说明原因。`extra_args` 同样受限。插件新增或修改参数还要通过 [选项白名单](PLUGINS.md#12-插件限制与如何修改)。
- **没用上**：改动指向的参数已不在计划里（比如删了那块磁盘），或要去掉的选项本来就没有，计划里提示「没用上」，不阻止启动。
- **插件改了你改的**：计划里标出「插件 X 把你改的参数 … 从 … 改成了 …」（`plugin.overrode_edit`）。

### 带参数启动（参数组）

有些参数只是偶尔要用。给这几条 `[[qemu.arg]]` 写上同一个 `with = "<参数组>"`，它们平时就不生效，启动时加 `--with <参数组>` 才带上：

```bash
kiln vm start win11                 # 平时
kiln vm start win11 --with input    # 带上 with = "input" 的那几条
```

| 选项 | 作用 |
| :--- | :--- |
| `--with <参数组>` | 带上配置里的一个参数组。没有这个名称时拒绝启动，并列出有哪些 |
| `--edit '<TOML>'` | 临时改一个参数，写法和 `[[qemu.arg]]` 一样（TOML 行内表），如 `--edit '{ id = "cpu", unset = ["invtsc"] }'` |
| `--skip-plugin <名称>` | 这次不跑某个插件 |

- 三个选项都只对这一次启动生效，都可以写多个。不改配置，事件日志里记一笔。`kiln plan <名称>` 带同样的选项可以先预览。
- 参数组的名称用小写字母、数字、`-` 和 `_`，以字母开头，最长 32 个字符。没带上的参数组，计划里会提示一句。
- 运行中调整时，这次带上的参数组保持不变。开机自启和崩溃后自动重启不带任何参数组。

## 宿主机配置（host.toml）

所有虚拟机共用的宿主机设置，写在 `/etc/kiln/host.toml`（kilnd 的配置目录下）。文件可以不存在，此时全部取默认值。kilnd 缓存解析结果，在文件变化后重新读取，修改后不需要重启。

```toml
schema = 1                 # 宿主机配置的格式版本，必填

[cpu]
reserved = "auto"          # 宿主机自己用的 CPU：auto（默认）| CPU 列表，如 "0-1,16-17"

[shutdown]
timeout = "2m"             # 宿主机关机时，等客户机自己关机的最长时间；默认 2m，最多 9m

[qemu]
binary = "/usr/bin/qemu-system-x86_64"   # 所有虚拟机默认用的 QEMU；不写时用 kilnd 的 --qemu
# sandbox = false          # 关掉 QEMU 的 seccomp 沙箱（默认开着），见下
```

- **QEMU 的沙箱**：默认开着 QEMU 自带的 seccomp 沙箱，QEMU 不能改自己的身份、不能启动别的程序、不能改自己的调度和绑核；对性能没有可感知的影响。用到 QEMU 要启动别的程序的功能（用户网络的 `smb=`、tap 的 `script=`）时，或排查问题时，写 `sandbox = false` 关掉。
- **QEMU 以谁运行**：kilnd 以 root 运行时，QEMU 和 swtpm 以专用用户 `kiln-qemu` 运行，磁盘、ISO、网桥的 tap 由 kilnd 打开后交给它，所以镜像放在哪、权限怎样都不用改。`extra_args` 或 `[[qemu.arg]]` 里自己写的文件路径（ROM、`-kernel` 等）要 `kiln-qemu` 能读。按总线和地址接入的 USB 设备重新插拔后，要在网页或 `kiln` 里重新接入。
- **用哪个 QEMU**：虚拟机自己的 `[qemu] binary` 优先；没写时用 `host.toml` 的 `[qemu] binary`；再没有就用 kilnd 启动参数 `--qemu`（默认 `/usr/bin/qemu-system-x86_64`）。都要写完整路径。网页「系统 → 设置」和虚拟机「配置 → QEMU」里能改，填路径时会显示这个程序的版本，不是 QEMU 时提示。

- **`cpu.reserved = "auto"`**：每个 L3 缓存域留一个物理核（编号最小的那个，包括它的超线程兄弟）。例如 16 核 32 线程、两个缓存域的 Ryzen 9 7945HX，会留下 CPU 0-1 和 16-17。
- **`shutdown.timeout`**：只重启 kilnd 时虚拟机不受影响，新的 kilnd 会接管它们；整台宿主机关机或重启时，kilnd 先给所有虚拟机按电源键，等它们自己关机，超过这个时间还没关的强制关闭。写法如 `"90s"`、`"2m"`；最多 9 分钟，因为 `kilnd.service` 给 kilnd 的停止时间是 10 分钟。
- **保留的核**：不会分给任何虚拟机的 vCPU；独占虚拟机的 QEMU 其他线程在这些核上运行。
- **写错时**：`host.toml` 格式错误或字段拼错时，所有计划都会报错 `host.invalid_config`，不会悄悄改用默认值。

## 格式版本

- 文件里的 `schema` 是配置格式的版本。
- 格式升级后，旧版本的文件会在读取时自动逐级迁移，保存时写成新格式；迁移只改动需要改的字段，注释和排版原样保留。
- **schema 2**（v0.2.0），schema 1 的文件读取时自动转换：
  - CPU 改为由宿主机统一分配：`cpu.pin` 新增 `shared`，原来的 `auto` 写成 `exclusive`；
  - 需要「自动」档的开关改为 `"on"`、`"off"`、`"auto"`：`firmware.secure_boot`、`tpm.enable`、`hyperv.enable`，原来的 `true`、`false` 转成 `"on"`、`"off"`；
  - `[tuning]` 按领域拆开：`isolate_host`、`migrate_irqs`、`vcpu_nice` 移到 `[cpu]`，`cpu_performance` 改名为 `cpu.performance`，`cpu_pm` 改名为 `cpu.guest_pm`，`halt_poll_ns` 移到新的 `[kvm]`；
  - 迁移时，`[tuning]` 这一节标题上的注释不保留，各项自己的注释保留。
- 由更新版本的 Kiln 写入的文件会被拒绝，不会只读懂一半。

## 格式规范

现有字段和以后新增的字段都遵守下面的规则。新增性能相关的开关时，规划见 [ROADMAP.md](ROADMAP.md) §5。

- **分节**：按领域放进 `[cpu]`、`[memory]`、`[clock]`、`[disk]` 等节，不建 `[performance]` 这样的总节。
- **虚拟机配置与宿主机配置**：
  - 每台虚拟机自己的设置，写在 `vms/<名称>.toml`；
  - 所有虚拟机共用的宿主机设置（比如给宿主机留几个核），写在 `/etc/kiln/host.toml`。
- **键名**：用 snake_case，如 `emulator_cpus`、`halt_poll_ns`。
- **开关**：
  - 需要「自动」这一档的开关，写 `"on"`、`"off"` 或 `"auto"`；
  - 只有开和关的，写 `true` 或 `false`。
- **默认值**：
  - 值取决于宿主机或客户机的项，默认 `"auto"`，由 Kiln 按环境决定；
  - 值固定的项，直接写具体的默认值。
  - `"auto"` 也可以显式写出来，效果和不写一样，用于撤销手动设置。
- **手动设置优先**：手动写的值总是覆盖 Kiln 的自动选择。
- **预览**：每个新开关都要在 `kiln plan` 里显示实际值、来源，以及自动选择的原因。
- **警告与报错**：
  - 不合理但能运行的组合，给警告；
  - 一定会出错的组合，才报错。
- **值的写法**：
  - 容量带单位：`"8G"`、`"512M"`；
  - CPU 列表：`"2-7,18-23"`。
- **未知字段**：一律拒绝。
- **格式版本**：
  - 新增字段不改变格式版本；
  - 改变已有字段的含义时，`schema` 升版本，并写迁移，旧文件读取时自动转换（见上一节）。
