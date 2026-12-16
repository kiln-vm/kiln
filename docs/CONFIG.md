# Kiln 虚拟机配置参考

每台虚拟机一个 TOML 文件，存放在 `/etc/kiln/vms/<名称>.toml`。用 `kiln vm apply <文件>` 保存，用 `kiln plan <名称>` 查看启动计划。

- **未知字段**：一律报错，拼错的字段不会被悄悄忽略。
- **留空的字段**：取默认值。标为「随系统」的默认值由 `guest.os` 决定。
- **校验失败**：Kiln 会逐项指出所有问题的位置，如 `disk[1].path`。
- **保存时**：Kiln 只补上 `identity.seed`，其余内容和注释原样保留。

---

## 完整示例

```toml
schema = 1                 # 配置格式版本，必填
name = "win11"             # 名称，也是文件名：小写字母、数字、- 和 _
description = "工控上位机"

[guest]
os = "windows"             # windows | linux | other（默认）

[cpu]
cores = 8
threads = 2                # 每核线程数，默认 1
sockets = 1                # 默认 1
model = "host"             # host（默认）或 QEMU CPU 型号
pin = "auto"               # auto（默认）| none | 宿主机 CPU 列表，如 "0-15"
# emulator_cpus = "16-31"  # QEMU 其他线程用的 CPU；默认是绑核后剩下的 CPU
cache = "auto"             # auto（默认）| host | emulated

[memory]
size = "8G"                # 带单位：M、G、T
prealloc = true            # 启动前分配好全部内存，默认 false
hugepages = false          # 使用宿主机预留的 2M 大页，默认 false

[firmware]
type = "uefi"              # uefi（默认）| bios
secure_boot = true         # 随系统：Windows 默认开
# code = "/path/OVMF_CODE.fd"           # 一般不用写，Kiln 按宿主机的固件描述文件挑选
# vars_template = "/path/OVMF_VARS.fd"

[tpm]
enable = true              # 软件 TPM 2.0（swtpm）；随系统：Windows 默认开

[hyperv]
enable = true              # Hyper-V 优化；随系统：Windows 默认开
exclude = []               # 要排除的优化项，如 ["stimer-direct"]

[[disk]]
path = "/var/lib/kiln/images/win11.qcow2"   # 绝对路径；/dev/ 下的块设备也可以
# id = "system"            # 默认 disk0、disk1……
# format = "qcow2"         # qcow2 | raw；默认按扩展名判断
bus = "nvme"               # nvme | virtio | sata；随系统：Windows 默认 nvme，其他默认 virtio
cache = "none"             # none（默认，绕过宿主机缓存）| writeback | unsafe
aio = "native"             # io_uring（默认）| native（需要 cache = "none"）| threads
discard = true             # 把 TRIM 传给镜像，默认 true
boot = 1                   # 启动顺序，数字小的先启动
# serial = "…"             # 默认由身份种子生成
# readonly = false

[[disk]]
path = "/srv/iso/win11.iso"
media = "cdrom"            # disk（默认）| cdrom；光驱固定接 SATA、只读

[[network]]
mode = "user"              # user（QEMU 内置 NAT）| bridge | tap
# model = "e1000e"         # virtio | e1000e；随系统：Windows 默认 e1000e，其他默认 virtio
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

[tuning]                   # 宿主机调优；每一项改动都会在虚拟机停止时还原
isolate_host = true        # 宿主机进程（init/system/user）不占用 vCPU 的 CPU
migrate_irqs = true        # 宿主机中断移出 vCPU 的 CPU（VFIO 设备的中断除外）
cpu_performance = true     # vCPU 所在 CPU 的调频策略切到 performance
halt_poll_ns = 50000       # 虚拟机运行期间的 KVM halt_poll_ns
vcpu_nice = -10            # vCPU 线程的 nice 值，-20 到 19
cpu_pm = true              # 让客户机自己管理 CPU 空闲，只适合 vCPU 独占 CPU 的情况

[identity]
# seed = "…"               # 64 位十六进制；保存时自动生成，之后不要改
# uuid = "…"               # 默认由种子生成；从旧虚拟机迁移时可以沿用原值
# serial = "…"             # 系统与机箱序列号
# board_serial = "…"

[[plugin]]                 # 计划插件，按顺序执行
name = "my-plugin"         # /etc/kiln/plugins/my-plugin
config = { level = 2 }     # 原样传给插件

[qemu]
# binary = "/usr/bin/qemu-system-x86_64"   # 默认用守护进程的 --qemu
# machine = "q35"                          # q35（最新版本）或 pc-q35-<版本>
# extra_args = ["-device", "virtio-rng-pci"]  # 原样追加到命令行
```

## 字段说明

### cpu.pin

| 写法 | 效果 |
| :--- | :--- |
| `auto` | Kiln 按宿主机拓扑选择 CPU：整核分配（客户机每核线程数与宿主机一致时），优先放进同一个 L3 缓存域，优先选固件标出的更快的核，至少给宿主机留一个物理核 |
| `none` | 不绑核，vCPU 由宿主机调度。此时 `tuning` 里依赖绑核的三项无效 |
| `"0-7,16-23"` | 手动指定：第 *i* 个 vCPU 绑到列表里第 *i* 小的 CPU；数量必须等于 vCPU 数 |

### cpu.cache

`auto` 只在 `model = "host"`、并且所有 vCPU 绑在同一个 L3 缓存域里时，把宿主机的缓存信息交给客户机；其他情况用 QEMU 模拟的缓存信息。

### 身份

| 项目 | 默认来源 |
| :--- | :--- |
| UUID | 由 `identity.seed` 派生 |
| 系统、主板、机箱序列号 | 由 `identity.seed` 派生 |
| 磁盘序列号 | 由 `identity.seed` 派生 |
| 网卡 MAC | 由 `identity.seed` 派生，且是本地管理的单播地址 |

- **派生方式**：同一台虚拟机每次得到相同的值，不同虚拟机之间互不相关，也不会复制宿主机的值。
- **需要沿用原值时**：比如保持 Windows 激活或软件授权，可以逐项写明。
- **种子**：生成之后不要修改，否则这些值都会变。

### 插件

插件放在 `/etc/kiln/plugins/<名称>`。它必须是 root 拥有、其他用户不能写的可执行文件，所在目录也要满足同样条件。

**运行方式**：
- kilnd 以 root 运行时，插件以 `--plugin-user` 指定的用户运行（默认 `nobody`），环境变量清空，工作目录为 `/`，10 秒超时，输出上限 1 MiB。
- 插件按配置里的顺序执行。任何一个失败，计划就带上错误、不能启动。

**输入（stdin）**：

```json
{ "protocol": 1, "config": { … }, "vm": { …配置… }, "host": { …宿主机信息… }, "plan": { …当前计划… } }
```

**输出（stdout）**：

```json
{ "protocol": 1, "ops": [
  { "op": "set_option",    "arg": "cpu", "key": "pmu", "value": "off" },
  { "op": "remove_option", "arg": "rtc", "key": "driftfix" },
  { "op": "add_arg",       "id": "rng", "flag": "-device", "value": "virtio-rng-pci,id=rng", "after": "net0" },
  { "op": "remove_arg",    "arg": "kiln-tablet" },
  { "op": "note",          "level": "info", "message": "…" }
] }
```

**参数 ID 与修改范围**：
- `arg` 指计划里参数的 ID，可以用 `kiln plan --json` 查看。
- 插件只能修改 QEMU 参数和添加提示，不能修改宿主机改动和绑核，也不能修改或添加 kilnd 管理虚拟机所需的参数：`-name`、`-S`、`-nodefaults`、`-no-user-config`、`-qmp`，以及 `-monitor`、`-daemonize` 等。
- 插件改动过的参数，来源会标注 `plugin:<名称>`。
- 一个插件的所有操作要么全部生效，要么全部不生效。

## 格式版本

- 文件里的 `schema` 是配置格式的版本。
- 格式升级后，旧版本的文件会在读取时自动逐级迁移，保存时写成新格式。
- 由更新版本的 Kiln 写入的文件会被拒绝，不会只读懂一半。
