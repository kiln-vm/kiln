# Kiln 插件开发说明

计划插件可以在虚拟机启动前修改 Kiln 生成的启动计划：增删改 QEMU 参数，或者增删改宿主机改动。用户不用改 Kiln 本身，就能加上自己的定制。

本文写给插件作者。配置里怎么启用插件见 [CONFIG.md](CONFIG.md)，计划引擎本身见 [PROJECT_SPEC.md](PROJECT_SPEC.md) §8。

| 部分 | 章节 |
| :--- | :--- |
| 入门 | §1 插件在什么时候运行 · §2 快速开始 · §3 目录结构与清单 |
| 接口 | §4 协议（含完整输入输出示例） · §5 计划 JSON · §6 来源标注 · §7 资源文件 |
| 运行与发布 | §8 安全模型（五道关卡）、运行环境与隔离 · §9 测试 · §10 安装与管理 |
| 边界 | §11 能力范围 · §12 插件限制与如何修改 |
| 写插件 | §13 示例解读 · §14 常用操作配方 · §15 多语言最小插件 · §16 开发流程 · §17 规范与约定 · §18 常见错误与排查 |
| 附录 | 示例插件完整代码（Python、Rust、Go、shell + jq） |

---

## 1. 插件在什么时候运行

```
虚拟机配置 + 宿主机信息 ──计划引擎──▶ 计划 ──插件 1──▶ 计划′ ──插件 2──▶ 计划″ ──▶ 预览 / 执行
```

- **运行时机**：计划生成之后、执行之前。`kiln plan`、网页的计划预览和真正启动时，插件都会运行，所以预览看到的就是将要执行的内容。
- **多个插件**：按虚拟机配置里 `[[plugin]]` 的顺序串行执行，每个插件拿到的是前一个插件修改后的计划。
- **用户的改动在插件之前**：配置里的 `[[qemu.arg]]` 和只用这一次启动的改动都在插件之前生效，插件拿到的计划里已经有它们（来源含 `config` 或 `once`）。插件改了或删了用户改过的参数时，计划里加一条警告 `plugin.overrode_edit`，写明改成了什么；一次启动可以选择不跑某个插件（`plugin.skipped`）。
- **失败时**：任何一个插件失败，计划就带上错误（`plugin.failed`），虚拟机不能启动，后面的插件不再运行。错误信息里有插件的 stderr。

## 2. 快速开始

仓库里的 [`plugins/asset-tag`](../plugins/asset-tag/) 是一个完整的示例：它把配置里给出的资产标签写进虚拟机的 SMBIOS（机箱，可选主板），方便在客户机里用资产管理软件识别这台工控机。

先在仓库里测试，不需要 root，也不需要 kilnd：

```bash
kiln plugin test plugins/asset-tag
```

然后安装：

```bash
sudo kiln plugin install plugins/asset-tag
```

在虚拟机配置里启用：

```toml
[[plugin]]
name = "asset-tag"
config = { tag = "LINE3-PLC-07" }
```

最后预览效果。计划里会多出一节「set by plugins」，列出插件改过的参数：

```bash
kiln plan plc-hmi
```

从零写一个自己的插件，按 §16 的步骤来；其他语言的写法见 §15。

## 3. 目录结构与清单

一个插件就是一个目录，安装在 `/usr/lib/kiln/plugins/<名称>/`：

```
asset-tag/
├── plugin.toml        清单（必需）
├── asset-tag.py       入口程序（任何语言，可执行即可）
├── assets/            只读资源文件（可选），见 §7
└── tests/             测试用例（仓库内的插件必需），见 §9
    └── chassis/
        ├── vm.toml
        ├── host.json  （可选）
        └── expect.json
```

`plugin.toml`：

```toml
name = "asset-tag"          # 必须与目录名相同；小写字母、数字、- 和 _
version = "1.0.0"           # 插件自己的版本，显示用
plan_version = 2            # 插件读写的计划格式版本，见 §5
entry = "asset-tag.py"      # 入口程序，插件目录内的相对路径
timeout_ms = 5000           # 超时，100–60000，默认 10000
description = "…"           # 可选
```

- **未知字段**：一律报错。
- **入口程序**：必须是可执行的普通文件。脚本用 `#!/usr/bin/env python3` 这类 shebang 即可，解释器要在宿主机上已经装好。

## 4. 协议

插件从 **stdin** 读一个 JSON 对象，向 **stdout** 写一个 JSON 对象，然后退出。

### 输入

```json
{
  "plan_version": 2,
  "plugin": { "name": "asset-tag", "version": "1.0.0" },
  "config": { "tag": "LINE3-PLC-07" },
  "host": { … },
  "plan": { … },
  "assets_dir": "/usr/lib/kiln/plugins/asset-tag/assets"
}
```

| 字段 | 说明 |
| :--- | :--- |
| `plan_version` | 计划格式版本 |
| `plugin` | 插件自己的名称和版本 |
| `config` | 虚拟机配置里这个插件的 `config` 表，原样转成 JSON；没写时为 `null` |
| `host` | 宿主机信息（与 `kiln host --json` 相同），只读：改了也不会生效 |
| `plan` | 当前计划，见 §5 |
| `assets_dir` | 插件 `assets/` 目录的绝对路径；没有时为 `null` |

### 输出

```json
{ "plan": { …修改后的完整计划… }, "warnings": ["…"] }
```

| 字段 | 说明 |
| :--- | :--- |
| `plan` | **完整的**计划，在输入的基础上修改。不需要标注改了什么，kilnd 会比对前后差异 |
| `warnings` | 可选。每一条都作为警告显示给用户，不阻止启动 |

### 退出

- **退出码**：0 表示成功；非 0 表示失败，整个启动失败，stderr 的最后 16 KiB 显示给用户。所以请把给人看的错误原因写到 stderr。
- **超时**：超过 `timeout_ms` 没有结束，同样算失败。
- **输出上限**：stdout 超过 1 MiB 算失败。

### 完整示例

下面的示例都是真实数据，不是手写的。
- **来源**：[`docs/plugin-examples/vm.toml`](plugin-examples/vm.toml)（一台 Windows 操作员站）和 [`host.json`](plugin-examples/host.json)（4 核 8 线程的宿主机）。
- **生成方式**：由 `cargo xtask codegen` 生成，CI 检查它们与 Kiln 的实现一致。
- **完整文件**：[`input.json`](plugin-examples/input.json) 是 asset-tag 插件读到的输入，[`output.json`](plugin-examples/output.json) 是它写出的结果。

**输入（节选）**。顶层：

```json
{
  "plan_version": 2,
  "plugin": { "name": "asset-tag", "version": "1.0.0" },
  "config": { "tag": "LINE3-HMI-01", "types": [3, 2] },
  "host": { … },
  "plan": { … },
  "assets_dir": null
}
```

`host` 里常用的部分（每个逻辑 CPU 一项，这里只列第一个）：

```json
"cpu": {
  "vendor": "amd",
  "model_name": "AMD Ryzen (example host, 4 cores / 8 threads)",
  "flags": ["pdpe1gb", "constant_tsc", "nonstop_tsc", "x2apic", "svm", "topoext", "avx512f"],
  "scaling_driver": "amd-pstate-epp",
  "cpus": [
    { "id": 0, "online": true, "package": 0, "die": 0, "core": 0, "siblings": [0, 1],
      "l3": [0, 1, 2, 3, 4, 5, 6, 7], "rank": 236, "governor": "performance" }
  ]
},
"kvm": { "available": true, "module": "kvm_amd", "halt_poll_ns": 50000, "apicv": true, "nested": true },
"iommu": { "enabled": true, "groups": 2 }
```

`host` 另外还有 `memory`、`pci`、`usb`、`firmware`、`kernel`、`clock`、`bridge_allow`、`bridge_deny`、`bridges`、`images`、`problems`，字段含义见 schema。

`plan` 的结构（`qemu.args` 共 41 项，这里列出插件最常碰到的几项）：

```json
{
  "plan_version": 2,
  "vm": "line3-hmi",
  "ok": true,
  "resources": [
    { "kind": "socket", "id": "socket:qmp", "uri": true },
    { "kind": "image", "id": "image:fw-code", "path": "/usr/share/edk2/x64/OVMF_CODE.secboot.4m.fd", "format": "raw", "writable": false },
    { "kind": "state_file", "id": "state:fw-vars", "name": "nvram.fd", "template": "/usr/share/edk2/x64/OVMF_VARS.4m.fd" },
    { "kind": "image", "id": "image:disk0", "path": "/var/lib/kiln/images/line3-hmi.qcow2", "format": "qcow2", "writable": true },
    { "kind": "state_dir", "id": "state:tpm", "name": "tpm" },
    { "kind": "socket", "id": "socket:swtpm" },
    { "kind": "socket", "id": "socket:vnc", "uri": true }
  ],
  "qemu": {
    "binary": "/usr/bin/qemu-system-x86_64",
    "args": [
      { "id": "name", "flag": "-name", "value": "guest=line3-hmi,debug-threads=on", "source": "kiln" },
      { "id": "S", "flag": "-S", "source": "kiln" },
      { "id": "smbios-type1", "flag": "-smbios", "value": "type=1,serial=NTSDEDLK68J5", "source": "kiln" },
      { "id": "smbios-type2", "flag": "-smbios", "value": "type=2,serial=76KZ25970FKN", "source": "kiln" },
      { "id": "smbios-type3", "flag": "-smbios", "value": "type=3,serial=NTSDEDLK68J5", "source": "kiln" },
      { "id": "machine", "flag": "-machine", "value": "q35,accel=kvm,smm=on,vmport=off,hpet=off,memory-backend=kiln-ram,pflash0=kiln-fw-code,pflash1=kiln-fw-vars", "source": "kiln" },
      { "id": "smp", "flag": "-smp", "value": "4,sockets=1,cores=2,threads=2", "source": "kiln" },
      { "id": "blockdev:disk0-file", "flag": "-blockdev", "value": "driver=file,node-name=disk0-file,filename=@{image:disk0},cache.direct=on,cache.no-flush=off,aio=io_uring,discard=unmap,read-only=off", "source": "kiln" },
      { "id": "disk0", "flag": "-device", "value": "nvme,id=disk0,drive=disk0-fmt,serial=9ZSSRY4NMN3HW1FF,bus=kiln-rp1,bootindex=1", "source": "kiln" },
      { "id": "net0", "flag": "-device", "value": "e1000e,id=net0,netdev=net0,mac=66:bd:ce:5d:0e:3f,bus=kiln-rp2", "source": "kiln" },
      { "id": "kiln-tablet", "flag": "-device", "value": "usb-tablet,id=kiln-tablet,bus=kiln-xhci.0", "source": "kiln" },
      { "id": "vnc", "flag": "-vnc", "value": "@{socket:vnc}", "source": "kiln" }
    ],
    "qmp": "socket:qmp",
    "vnc": "socket:vnc"
  },
  "helpers": [ … ],
  "host_changes": [
    { "id": "isolate-host", "source": "kiln",
      "change": { "kind": "isolate_host", "allowed_cpus": "0-1,6-7", "units": ["init.scope", "system.slice", "user.slice"] } },
    { "id": "irq-affinity", "source": "kiln",
      "change": { "kind": "irq_affinity", "cpus": "0-1,6-7" } },
    { "id": "kvm:halt_poll_ns", "source": "kiln",
      "change": { "kind": "kvm_param", "name": "halt_poll_ns", "from": "50000", "to": "200000" } }
  ],
  "placement": { "mode": "exclusive", "vcpus": [2, 3, 4, 5], "emulator": "0-1", "held": "2-5", "reserved": "0-1", "nice": null, "l3_domains": 1 },
  "identity": { "uuid": "ebe05565-5cb7-4483-b0da-342556956b6a", "serial": "NTSDEDLK68J5", "board_serial": "76KZ25970FKN",
                "macs": { "net0": "66:bd:ce:5d:0e:3f" }, "disk_serials": { "disk0": "9ZSSRY4NMN3HW1FF" }, "temporary": false },
  "plugins": ["asset-tag"],
  "notes": [
    { "level": "info", "code": "placement.exclusive", "message": "独占：分到 2 个空闲的物理核（CPU 2-5），…", "source": "kiln" }
  ]
}
```

**输出（节选）**：整份计划原样交回，只有两个参数的 `value` 变了，`warnings` 为空：

```json
{
  "plan": {
    "plan_version": 2,
    "vm": "line3-hmi",
    "qemu": {
      "args": [
        …
        { "id": "smbios-type2", "flag": "-smbios", "value": "type=2,serial=76KZ25970FKN,asset=LINE3-HMI-01", "source": "kiln" },
        { "id": "smbios-type3", "flag": "-smbios", "value": "type=3,serial=NTSDEDLK68J5,asset=LINE3-HMI-01", "source": "kiln" },
        …
      ],
      …
    },
    …
  },
  "warnings": []
}
```

插件没有改 `source`，但 kilnd 比对差异后会把这两项标成 `kiln+plugin:asset-tag`。`kiln plan` 里显示为：

```text
set by plugins
  -smbios type=2,serial=76KZ25970FKN,asset=LINE3-HMI-01  (changed by asset-tag)
  -smbios type=3,serial=NTSDEDLK68J5,asset=LINE3-HMI-01  (changed by asset-tag)
```

**失败示例**：把配置里的 `config = …` 删掉，asset-tag 会这样退出：

| 项目 | 内容 |
| :--- | :--- |
| stderr | `缺少 config.tag，例如 config = { tag = "LINE3-PLC-07" }` |
| 退出码 | 1 |
| stdout | 空 |

用户执行 `kiln plan` 看到的结果（退出码 2，表示计划有错误）：

```text
plan for line3-hmi: HAS ERRORS — cannot start
…
plugins (in order): asset-tag

notes
  error 插件 asset-tag 失败：退出码 1：缺少 config.tag，例如 config = { tag = "LINE3-PLC-07" } [plugin:asset-tag]
```

### 计划格式与 schema

完整的 JSON Schema（draft 2020-12）由代码生成，与 Kiln 的实现同步：

- [`api/plugin-input.v2.schema.json`](../api/plugin-input.v2.schema.json)：输入
- [`api/plugin-output.v2.schema.json`](../api/plugin-output.v2.schema.json)：输出

所有对象都不接受未知字段：拼错的字段名会让 kilnd 拒绝插件的结果，不会被悄悄忽略。

## 5. 计划 JSON

| 字段 | 插件能否修改 | 说明 |
| :--- | :--- | :--- |
| `plan_version` | 否 | 格式版本 |
| `vm` | 否 | 虚拟机名称 |
| `resources` | **只能添加 `file`** | QEMU 从宿主机拿到的东西（镜像、文件、tap、socket……），参数里用 `@{id}` 引用，见下文 |
| `qemu.args` | **能** | QEMU 参数列表，见下文 |
| `qemu.binary` | 否 | QEMU 程序路径 |
| `qemu.env` | 否 | QEMU 的环境变量，只有 `TZ`（`clock.rtc_timezone`），没有时不出现 |
| `qemu.qmp`、`qemu.vnc` | 否 | 控制通道和画面通道的 socket 资源 |
| `host_changes` | **能** | 宿主机改动，见下文 |
| `helpers` | 否 | 辅助进程（swtpm），参数同样用 `@{id}` 引用资源 |
| `placement` | 否 | 绑核 |
| `identity` | 否 | 解析后的硬件身份 |
| `plugins` | 否 | 这台虚拟机配置的插件列表 |
| `notes` | 无需修改 | 提示；插件的改动会被忽略，要提示用户请用 `warnings` |
| `ok` | 无需修改 | 由 `notes` 重新计算 |

### 资源

计划里不写 kilnd 自己的路径。QEMU 要用的宿主机上的东西都列在 `resources` 里，每项有 `kind` 和 `id`；参数里写 `@{id}` 引用它，kilnd 启动时交付资源，把引用换成实际的值：

| `kind` | 是什么 | 交给 QEMU 的是 |
| :--- | :--- | :--- |
| `image` | 磁盘镜像、ISO、固件；`backing` 指向下一层镜像资源 | 打开的文件（`/dev/fdset/<n>`） |
| `file` | QEMU 按名字读的文件：ACPI 表、option ROM | 复制给 QEMU 用户的副本的路径 |
| `tap` | 网卡：接到 `bridge` 的新 tap，或已有的 `ifname` | 打开的 tap 的 fd 编号 |
| `vfio_group` | 直通 PCI 设备所在的 IOMMU 组（`group`，组号），每组一项，ID 是 `vfio:group<组号>` | 不能引用；`/dev/vfio/<组号>` 交给 QEMU 用户 |
| `usb_device` | 直通的 USB 设备 | 不能引用；设备文件交给 QEMU 用户 |
| `socket` | QEMU 或辅助进程监听的 socket；`uri` 时写成 `unix:<路径>` | 路径 |
| `state_file` | 跨次运行保留的文件（UEFI 变量），第一次从 `template` 复制 | 打开的文件（`/dev/fdset/<n>`） |
| `state_dir` | 跨次运行保留的目录（TPM 状态） | 路径 |

- **资源 ID**：字母、数字和 `.` `_` `-` `:`，不能以 `.` 开头，最长 48 个字节（kilnd 拿它当文件名，例如 socket 是 `<id>.sock`）。Kiln 自己的资源带前缀：`image:`、`file:`、`net:`、`socket:`、`state:`、`vfio:`、`usb:`。
- **引用**：`@{id}` 只能是整个值（`file=@{demo:table}`），不能拼在文字中间。以 `@{` 开头的值必须是一个完整、合法的引用，否则整份结果被拒绝（`@{a}b`、`@{a/b}`、`@{` 都不会被当成文字）。真要写以 `@{` 开头的文字，多写一个 `@`：`@@{` 表示文字 `@{`。
- 引用的资源必须在 `resources` 里，并且能当值用：`vfio_group`、`usb_device` 不能写进参数。

插件只能**添加** `file` 资源，路径必须在插件自己的 `assets/` 里（§7）；已有的资源原样交回，新资源放在后面。

### QEMU 参数

每个参数是一个对象：

```json
{ "id": "smbios-type3", "flag": "-smbios", "value": "type=3,serial=CGGCBJ7B1E8Z", "source": "kiln" }
```

- **`id`**：在计划里唯一，插件用它找到要改的参数，自己新加的参数也要起一个唯一的 ID。
  - Kiln 的命名规则：QEMU 设备 ID 直接使用，如 `disk0`、`net0`、`kiln-vga`；其他种类带前缀，如 `netdev:net0`、`blockdev:disk0-file`、`object:kiln-ram`、`global:ICH9-LPC.disable_s3`；只出现一次的参数用选项名，如 `machine`、`cpu`、`smp`、`m`、`rtc`；用户 `extra_args` 里的参数是 `extra:<序号>`，`[[qemu.arg]]` 新加而没写 ID 的是 `user:<序号>`。
  - 用 `kiln plan <名称> --json` 可以看到一台虚拟机的全部 ID。
- **`flag`**：选项名，带 `-`。
- **`value`**：QEMU 的 `key=value,…` 写法；没有值的选项（如 `-S`）不带这个字段，写 `null` 也可以。值里的逗号要写成两个逗号（`,,`），这是 QEMU 的转义规则。
- **`source`**：可以省略或留空，kilnd 会按差异重新计算（见 §6）。

修改参数就是改 `value`；新增就是往列表里插入新对象（位置即命令行顺序）；删除就是从列表里去掉。

### 宿主机改动

```json
{ "id": "kvm:halt_poll_ns", "source": "kiln",
  "change": { "kind": "kvm_param", "name": "halt_poll_ns", "from": "50000", "to": "0" } }
```

`change.kind` 只能是 Kiln 认识的种类。每一种在虚拟机停止时都能还原：

| kind | 字段 | 作用 |
| :--- | :--- | :--- |
| `vfio_bind` | `address`, `from_driver` | 把 PCI 设备改绑到 vfio-pci |
| `kvm_param` | `name`, `from`, `to` | 修改 KVM 模块参数 |
| `cpu_governor` | `cpus`, `from`, `to` | 修改 CPU 调频策略 |
| `isolate_host` | `allowed_cpus`, `units` | 把宿主机的 systemd 单元限制在指定 CPU |
| `irq_affinity` | `cpus` | 把宿主机中断移到指定 CPU |

Kiln 自己用的 ID：`vfio:<PCI 地址>`、`kvm:halt_poll_ns`、`cpu-governor`、`isolate-host`、`irq-affinity`。

### 版本规则

- `plan_version` 当前为 2。v1 → v2 的变化：新增 `resources` 和 `@{id}` 引用；去掉 `prepare`、`qemu.argv`、`qemu.timezone`（改为 `qemu.env.TZ`）；辅助进程改为 `binary` + `args`；插件不能再在参数里写路径，要声明 `file` 资源。
- 同一版本内只增加可选字段，不改变已有字段的含义。
- 不兼容的改动会升为下一个版本（v3），并在更新日志里说明迁移方法。插件在 `plugin.toml` 里声明自己用哪个版本，版本不符的插件不会运行。

## 6. 来源标注

kilnd 比对插件运行前后的计划，自动标注来源：

| 情况 | `source` |
| :--- | :--- |
| 用户在配置里改的或新加的（`[[qemu.arg]]`、`extra_args`） | `kiln+config` / `config` |
| 只用这一次启动的改动 | `kiln+once` / `once` |
| 插件新增 | `plugin:<名称>` |
| 插件修改了 Kiln 的参数 | `kiln+plugin:<名称>` |
| 多个插件先后修改 | `kiln+plugin:a+plugin:b` |
| 没有变化 | 保持原样 |

- **预览**：`kiln plan` 在受影响的项后面标出「added by …」或「changed by …」。
- **删除**：插件删除的项会记成一条提示（`plugin.removed`）。
- **插件自己写的 `source`**：不起作用，所以无法冒充 Kiln。

## 7. 资源文件（assets）

有些 QEMU 参数需要文件，比如 `-acpitable file=`、`-device …,romfile=`、`-fw_cfg file=`。插件把这类文件放在自己的 `assets/` 目录里，随插件一起安装，在计划里声明成 `file` 资源，参数里用 `@{id}` 引用：

```python
data["plan"]["resources"].append(
    {"kind": "file", "id": "demo:table", "path": data["assets_dir"] + "/extra.aml"})
args.append({"id": "demo:table", "flag": "-acpitable", "value": "file=@{demo:table}"})
```

- **只能声明自己的文件**：`file` 资源的路径必须落在**这个插件自己的** `assets/` 里。
  - kilnd 先规范化路径，解析掉 `..` 和符号链接，再检查是否越界；资源里记下的是规范化之后的路径。
  - 越界的路径（宿主机上的其他文件、其他插件的资源）会让插件的结果被整体拒绝。
- **参数里不写路径**：插件新加或改动的值不能是路径——以 `/` 开头、在 `:` 之后以 `/` 开头（如 `file:/x`、`unix:/x`），或是路径类选项（`file`、`romfile`、`path` 等，以及 `-kernel`、`-bios` 等选项的值，相对路径也算）。这些位置只能写 `@{id}`。
- **只能引用 file 资源**：插件新写的 `@{id}` 必须指向 `file` 资源，不能借用磁盘、控制通道等 Kiln 的资源。
- **QEMU 拿到的是副本**：启动时 kilnd 把文件复制到这次运行的目录，交给 QEMU 的用户读。
- **只读**：安装后的 `assets/` 属于 root，插件运行时不能修改。

## 8. 安全模型、运行环境与隔离

### 8.1 安全模型总览

**总原则：插件只提议，执行和回滚只由 kilnd 负责。**
- 插件只能读入计划、写出一份修改后的计划，自己不执行任何东西：不启动 QEMU，不改宿主机，也不写文件。
- kilnd 检查这份结果；被采纳的部分和 Kiln 自己生成的计划一样，由 kilnd 执行，出错时由 kilnd 回滚。

插件从安装到结果被采纳，要依次通过五道关卡，任何一道不通过，这台虚拟机就不会启动：

```text
 安装目录          运行              stdout            计划             计划里的每一项
┌────────┐    ┌────────┐    ┌────────┐    ┌────────┐    ┌────────┐
│ 1 可信 │ →  │ 2 隔离 │ →  │ 3 格式 │ →  │ 4 审核 │ →  │ 5 来源 │ → 采纳，由 kilnd 执行
└────────┘    └────────┘    └────────┘    └────────┘    └────────┘
 谁能放进来     能碰到什么     能说什么       能改什么        改了要记名
```

| 关卡 | 守住什么 | 不通过时 |
| :--- | :--- | :--- |
| 1 可信 | 只有 root 能放进安装目录的、清单有效的插件才会运行 | 拒绝运行，报错见 §18「安装与加载」 |
| 2 隔离 | 插件以低权限、无网络、空环境运行，有时间和输出上限 | 结束整个进程组，报错见 §18「运行」 |
| 3 格式 | 输出必须严格符合 schema，多一个字段、拼错一个字段都不行 | 拒绝结果 |
| 4 审核 | 只采纳 `qemu.args`、`host_changes` 的改动和新加的 `file` 资源，并且要符合 §12 的三条规则 | 拒绝结果，报错见 §18「被规则拒绝」 |
| 5 来源 | 每一项改动都标出是哪个插件做的，插件自己写的 `source` 不起作用 | 不拒绝：这一关只负责记名 |

**维护索引**：每一关对应的代码。以后排查问题或按 §12「如何修改」放开限制时，从这里找到入口。
- 测试 `docs_name_real_code` 会检查下表的每个文件和符号确实存在。
- 写成 `名称()` 的是函数，其余是常量、类型或代码里用到的调用。
- 改名或移动代码时，这张表要一起改，否则测试失败。

<!-- code-refs:start -->
| 关卡 | 做什么 | 文件 | 符号 |
| :--- | :--- | :--- | :--- |
| 1 可信 | 安装目录和插件目录：属于 root（或开发时的当前用户），组和其他用户不可写，没有符号链接 | `crates/kiln-plugin/src/trust.rs` | `check_owner()`、`check_tree()` |
| 1 可信 | 打开插件时调用上面的检查；入口必须在插件目录内 | `crates/kiln-plugin/src/lib.rs` | `Plugin::open()`、`Runner::open()` |
| 1 可信 | 清单：插件名、`plan_version` 与 Kiln 一致、`entry`、`timeout_ms` 在 100 到 `MAX_TIMEOUT_MS` 之间 | `crates/kiln-plugin/src/manifest.rs` | `check()`、`MAX_TIMEOUT_MS` |
| 2 隔离 | 独立进程组、断网、切换到插件用户、清空附加组、禁止提权 | `crates/kiln-plugin/src/run.rs` | `confine()`、`setsid`、`CLONE_NEWNET`、`CLONE_NEWUSER`、`setgroups`、`setgid`、`setuid`、`set_no_new_privs` |
| 2 隔离 | 清空环境变量；超时后杀掉整个进程组；限制输出大小 | `crates/kiln-plugin/src/run.rs` | `run()`、`env_clear`、`killpg`、`MAX_STDOUT`、`MAX_STDERR` |
| 2 隔离 | 普通用户运行时能否用用户命名空间断网 | `crates/kiln-plugin/src/run.rs` | `userns_available()` |
| 3 格式 | 解析 stdout；所有计划类型拒绝未知字段 | `crates/kiln-plugin/src/lib.rs` | `Plugin::exec()`、`PluginOutput` |
| 3 格式 | 计划类型的定义 | `crates/kiln-plan/src/lib.rs` | `deny_unknown_fields`、`HostChange` |
| 3 格式 | 协议的 JSON Schema，由 `cargo xtask codegen` 生成 | `api/plugin-output.v2.schema.json` | `additionalProperties` |
| 4 审核 | 入口：`plan_version` 不变，固定部分（`vm`、`placement`、`identity`、`helpers`、`plugins`、`qemu.binary`、`qemu.env`、`qemu.qmp`、`qemu.vnc`）必须原样交回 | `crates/kiln-plan/src/plugin.rs` | `merge_plugin_output()` |
| 4 审核 | 资源：已有的原样交回，只能添加 `file` 资源 | `crates/kiln-plan/src/plugin.rs` | `merge_resources()` |
| 4 审核 | QEMU 参数：ID、受保护参数、禁止选项、JSON 形式、新值里的路径和引用 | `crates/kiln-plan/src/plugin.rs` | `merge_args()`、`check_flag()`、`check_json()`、`check_new_values()`、`PROTECTED_ARGS`、`FORBIDDEN_FLAGS`、`PATH_KEYS`、`PATH_FLAGS` |
| 4 审核 | 宿主机改动：ID 唯一；`kind` 只能是已知的种类（由格式一关的 `HostChange` 保证） | `crates/kiln-plan/src/plugin.rs` | `merge_host_changes()` |
| 4 审核 | `file` 资源的路径规范化（解析 `..` 和符号链接）后必须在插件自己的 `assets/` 里 | `crates/kiln-plugin/src/lib.rs` | `Plugin::resolve_asset()` |
| 5 来源 | 与插件运行前的计划比对，新增标 `plugin:<名称>`，修改标 `kiln+plugin:<名称>`；删除记为 `plugin.removed` | `crates/kiln-plan/src/plugin.rs` | `merge_plugin_output()`、`merge_args()`、`merge_host_changes()`、`normalized()`、`tagged()` |
| — | 按配置顺序逐个运行插件，任何一个失败都使计划出错 | `crates/kiln-plugin/src/lib.rs` | `Runner::apply_all()`、`Plugin::apply()` |
<!-- code-refs:end -->

- **规则的具体内容和原因**：见 §12；如何放开某条限制，见 §12「如何修改」。
- **运行时的细节**：见下面的 §8.2。

### 8.2 运行环境

插件不需要也拿不到特权：

| 方面 | kilnd 以 root 运行时（正式安装） |
| :--- | :--- |
| 用户 | 专用用户 `kiln-plugin`（由 `packaging/sysusers.d/kiln.conf` 创建），不继承任何附加组 |
| 网络 | 新的网络命名空间：没有网络，只有一个未启用的回环接口 |
| 特权 | 设置 `no_new_privs`：setuid 程序无法提权 |
| 环境变量 | 清空，只有 `PATH=/usr/local/bin:/usr/bin:/bin`、`LANG=C.UTF-8`、`KILN_PLUGIN_DIR` |
| 工作目录 | 插件自己的目录 |
| 进程 | 独立的进程组；插件退出或超时后，整个进程组被杀掉，留在后台的子进程不会残留 |
| 文件 | 安装目录里的所有文件必须属于 root、不能被其他用户写入、不能有符号链接，否则拒绝运行 |

- **普通用户运行时**：开发时以普通用户运行 kilnd 或 `kiln plugin test`，插件以当前用户运行，通过用户命名空间断网。如果系统禁止普通用户创建用户命名空间，插件会在联网状态下运行，计划里会有一条警告（`plugin.sandbox`）。
- **插件不能依赖网络**：需要的数据请通过 `config` 传入，或放进 `assets/`。

## 9. 测试

每个测试用例是插件 `tests/` 下的一个目录：

| 文件 | 说明 |
| :--- | :--- |
| `vm.toml` | 一份虚拟机配置。其中这个插件的 `[[plugin]]` 条目提供 `config` |
| `host.json` | 可选。宿主机信息，可以用 `kiln host --json` 导出；没有时用空的宿主机 |
| `expect.json` | 预期的差异报告 |

运行测试：

```bash
kiln plugin test plugins/asset-tag
```

只跑一个用例：

```bash
kiln plugin test plugins/asset-tag --fixture plugins/asset-tag/tests/chassis
```

确认输出正确后，写入或更新 `expect.json`：

```bash
kiln plugin test plugins/asset-tag --bless
```

`kiln plugin test` 会把每个用例运行两次，两次结果不同就算失败，见 §17。想看插件在某个用例下读到的完整输入，用 `kiln plugin input`（§16.2）。

**差异报告**只列出插件造成的变化：
- 参数的前后对比（`-flag value` 形式）；
- 宿主机改动的前后对比；
- 插件新增的提示。

插件被拒绝时，报告只有一个 `error`，所以「应该失败」的情况也能写成用例（见 `tests/missing-tag`）。报告里指向 `assets/` 的路径写成 `$ASSETS/…`，在哪台机器上运行结果都相同。

**仓库内的插件**（`plugins/<名称>/`）由 `cargo test` 自动运行全部用例，CI 也会跑。用例不通过时 CI 失败。

**仓库外的插件**用同样的命令测试。插件放在哪个仓库都可以，只要目录结构相同。

## 10. 安装与管理

| 操作 | 命令 |
| :--- | :--- |
| 安装或更新 | `sudo kiln plugin install <目录>` |
| 查看已安装的插件，以及 kilnd 是否接受 | `kiln plugin list` |
| 卸载 | `sudo rm -r /usr/lib/kiln/plugins/<名称>` |

- **安装过程**：
  1. 检查清单和入口程序；
  2. 复制到临时目录；
  3. 替换旧版本。`.git` 和 `target` 不会被复制。
- **安装后的权限**：可执行文件为 0755，其他文件为 0644，所有者为 root。
- **安装位置**：kilnd 可以用 `--plugins-dir`（或环境变量 `KILN_PLUGINS_DIR`）改用其他目录，开发时可以指向自己的目录。

## 11. 能力范围

插件能做的事情有明确的边界：

- **只能使用 Kiln 认识的宿主机改动种类**（§5 的表格）。新增一种宿主机改动，意味着要在 Kiln 的执行器里实现它和它的还原方法，属于 Kiln 本身的改动，不能由插件完成。
- **只在启动前生效**。插件改的是启动计划；虚拟机运行期间，插件不参与。
- **不能修改 Kiln 的界面和 API**。插件的效果只体现在计划里，网页和命令行会如实显示它们改了什么。

## 12. 插件限制与如何修改

这一节是 §8.1 安全模型中第 4 关「审核」的具体规则，每条规则对应的代码位置见 §8.1 的维护索引。

为了让 kilnd 始终能控制、停止和还原虚拟机，插件的输出要通过一组默认的安全规则。

### 适用范围

- **规则一（禁止的选项）不论来源都适用**：插件的输出、用户在配置里写的 `[[qemu.arg]]` 和 `[qemu] extra_args`、只用一次的参数改动，写了都是计划错误（`qemu.arg_locked`）。这些选项会从 kilnd 手里夺走对 QEMU 的控制。
- **规则二、三只检查插件的输出**：用户自己写的路径由用户负责（QEMU 以自己的用户打开，打不开就启动失败），而插件是第三方代码。
- **建议保留这些规则**：它们只拦截会从 kilnd 手里夺走控制权的选项，以及越界的文件访问。CPU、内存、设备、SMBIOS、ACPI 这类硬件参数的定制都不受影响。

### 规则一：禁止使用的选项（`FORBIDDEN_FLAGS`）

| 选项 | 原因 | 放开的风险 |
| :--- | :--- | :--- |
| `-qmp`、`-monitor`、`-mon` | 会多开一条控制通道，绕过 kilnd | 插件可以留下一个后门，在 kilnd 不知情的情况下控制虚拟机或读取内存 |
| `-daemonize` | QEMU 会脱离 kilnd 的跟踪 | kilnd 不知道 QEMU 何时退出，宿主机改动（VFIO 绑定、中断、调频）无法还原 |
| `-pidfile` | 能让 QEMU 写任意文件 | 以 QEMU 的权限覆盖宿主机文件 |
| `-writeconfig` | 能让 QEMU 写任意文件 | 同上 |
| `-runas`、`-run-with`、`-chroot` | 会改变 QEMU 的运行身份或根目录 | 与 kilnd 的权限管理冲突，kilnd 可能无法再访问 QEMU 的 socket |
| `-sandbox` | 能关闭 QEMU 的 seccomp 沙箱 | QEMU 被攻破时，攻击面变大 |
| `-plugin` | 能让 QEMU 加载任意代码（TCG 插件） | 插件可以在 QEMU 进程里执行任意代码 |
| `-readconfig` | 能从文件读入参数 | 读入的参数绕过本节所有检查 |
| `-set` | 能改写任何已有参数 | 可以改写受保护的参数（如 QMP socket 路径），绕过规则二 |
| `-S`、`-name` | kilnd 的启动流程依赖它们 | 见规则二 |
| `-incoming` | 会让虚拟机等待迁移数据而不是正常启动 | 虚拟机一直停在等待状态 |
| `-action` | 会改变客户机关机或崩溃时 QEMU 的反应 | kilnd 分不清运行是怎么结束的，可能把客户机自己关机当成崩溃重启 |
| JSON 形式的值（以 `{` 开头） | QEMU 也接受 `-device {...}` 这样的 JSON 写法，路径检查无法看到其中的内容 | 可以借 JSON 写法引用任意文件，绕过规则三 |

### 规则二：受保护的参数（`PROTECTED_ARGS`）

插件必须原样交回这些参数，不能修改或删除：

| ID | 原因 |
| :--- | :--- |
| `name` | 线程命名依赖它，kilnd 按线程名绑核 |
| `S` | kilnd 要在 vCPU 运行前绑核，必须暂停启动 |
| `nodefaults` | 去掉 QEMU 默认设备，设备布局才可预测 |
| `no-user-config` | 不读取宿主机上的 QEMU 默认配置文件 |
| `action` | `shutdown=pause,panic=pause`：客户机关机或崩溃时 QEMU 只暂停，kilnd 读出原因后再让它退出；kilnd 不在时原因也不会丢 |
| `qmp` | kilnd 控制虚拟机的唯一通道 |
| `vnc` | kilnd 和网页控制台使用的画面通道 |
| `sandbox` | QEMU 的 seccomp 沙箱；要关只能在 `host.toml` 里关（`[qemu] sandbox = false`） |

放开的风险：kilnd 可能连不上虚拟机、绑核失效，或者画面通道被改到 kilnd 不知道的地方，比如开在网络上。

### 规则三：路径限制（`PATH_KEYS`、`PATH_FLAGS`）

- **规则**：插件新加或改动的值里不能有文件路径，路径类的位置只能写 `@{id}`，引用插件自己声明的 `file` 资源（在它的 `assets/` 里），详见 §7。配置里原有的值不受影响。
- **识别方式**：`PATH_KEYS` 列出值为路径的选项名（`file`、`romfile`、`path`……），`PATH_FLAGS` 列出值为路径的选项（`-kernel`、`-bios`、`-cdrom`……），这些位置的新值必须是引用。另外，任何以 `/` 开头，或在 `:` 之后以 `/` 开头的值，都当作路径。
- **放开的风险**：插件可以让 QEMU 以它自己的权限读取宿主机上的任意文件（比如通过 `-device loader,file=` 把文件内容放进虚拟机内存），或者执行宿主机上的程序（比如 `-netdev user,guestfwd=…-cmd:`）。

### 如何修改

所有规则都集中在 [`crates/kiln-plan/src/plugin.rs`](../crates/kiln-plan/src/plugin.rs) 开头的常量里，每一项都附带原因：

| 常量 | 内容 |
| :--- | :--- |
| `FORBIDDEN_FLAGS` | 规则一，选项及原因 |
| `PROTECTED_ARGS` | 规则二，参数 ID 及原因 |
| `PATH_KEYS`、`PATH_FLAGS` | 规则三 |
| `check_json` 函数 | JSON 形式的检查 |

放开某一项的步骤：

1. 从对应的列表里删除这一项。如果是 JSON 形式的检查，就删除 `check_json` 的调用。
2. 更新或删除对应的测试：`crates/kiln-plan/tests/plans.rs` 里的 `plugin_results_outside_the_rules_are_rejected`。
3. 运行 `cargo xtask codegen`，重新生成 API 描述和协议 schema。
4. 运行全部检查：

   ```bash
   cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
   ```

5. 在 [CHANGELOG.md](CHANGELOG.md) 里写明放开了哪一项、为什么，以及上表中对应的风险。
6. 同步更新本节：从表格中删除这一项，或者注明已放开。

收紧规则（增加一项）的步骤相同，测试里要加上对应的拒绝用例。

## 13. 示例解读：asset-tag

[`plugins/asset-tag/asset-tag.py`](../plugins/asset-tag/asset-tag.py) 只用 Python 标准库，主要逻辑如下：

1. 读入 JSON，检查 `plan_version`。
2. 校验 `config`。不合法时写 stderr 并以退出码 1 退出，用户会看到这条错误。
3. 对每个要写的 SMBIOS 类型：如果 Kiln 已经有 `smbios-type3` 这个参数，就在原值后追加 `asset=…`，kilnd 会把来源标成 `kiln+plugin:asset-tag`；如果没有，就新增一个参数。标签里的逗号写成 `,,`。
4. 输出完整的计划和警告。

它的三个测试用例：
- `chassis`：标签里带逗号；
- `chassis-and-board`：同时写主板；
- `missing-tag`：缺少配置，应当失败。

写新插件时可以照这个结构。完整代码见附录 A。

## 14. 常用操作配方

下面的片段用 Python 写，但思路在任何语言里都一样，§15 有其他语言的完整版本。

- **执行验证**：每个配方都在一个真实插件里跑过，并通过了 kilnd 的规则检查。
- **示例数据**：输入片段取自 §4 的示例计划。
- **输出片段**：取自 `kiln plugin test` 的差异报告，`$ASSETS` 代表插件的 `assets/` 目录。

先准备几个辅助函数。QEMU 的值是 `key=value,…`，值里的逗号写成 `,,`，所以不能简单地按逗号切分：

```python
def split_opts(value):
    """'a=1,b=x,,y,bare' → [('a', '1'), ('b', 'x,y'), (None, 'bare')]"""
    parts, cur, i = [], "", 0
    while i < len(value):
        c = value[i]
        if c == ",":
            if value[i + 1:i + 2] == ",":   # 两个逗号 = 值里的一个逗号
                cur += ","
                i += 2
                continue
            parts.append(cur)               # 一个逗号 = 分隔符
            cur = ""
        else:
            cur += c
        i += 1
    parts.append(cur)
    out = []
    for p in parts:
        key, sep, val = p.partition("=")    # 只按第一个 = 分开
        out.append((key, val) if sep else (None, p))
    return out

def join_opts(opts):
    """split_opts 的反过程：值里的逗号重新写成两个逗号。"""
    return ",".join((f"{k}=" if k is not None else "") + v.replace(",", ",,") for k, v in opts)

def find_arg(args, arg_id):
    return next((a for a in args if a["id"] == arg_id), None)

def set_option(arg, key, value):
    """设置一个 key=value：已有就替换，没有就追加到最后。"""
    opts = [(k, v) for k, v in split_opts(arg["value"]) if k != key]
    arg["value"] = join_opts(opts + [(key, value)])
```

### 14.1 按 ID 修改参数的值

例子：在系统信息（SMBIOS type 1）里写上产品系列，值里带逗号。

```python
set_option(find_arg(args, "smbios-type1"), "family", "Line 3, HMI")
```

| | `smbios-type1` 的 value |
| :--- | :--- |
| 输入 | `type=1,serial=NTSDEDLK68J5` |
| 输出 | `type=1,serial=NTSDEDLK68J5,family=Line 3,, HMI` |

QEMU 读到的值是 `Line 3, HMI`。来源会标成 `kiln+plugin:<插件名>`。

### 14.2 新增参数

例子：在机箱信息后面加一组 OEM 字符串。ID 以插件名开头（§17），插入位置就是命令行里的位置。

```python
at = next(i for i, a in enumerate(args) if a["id"] == "smbios-type3") + 1
args.insert(at, {"id": f"{name}:oem", "flag": "-smbios", "value": "type=11,value=line=3"})
```

输出里多了一项（没有 `before`，表示新增），来源为 `plugin:<插件名>`：

```json
{ "id": "recipes:oem", "after": "-smbios type=11,value=line=3" }
```

新增的是 `-device` 时，QEMU 的 `id=` 只能用字母、数字、`-`、`.`、`_`，不能用冒号。所以参数 ID 写成 `<插件名>:<名字>`，值里的 QEMU ID 写成 `<插件名>-<名字>`：

```python
args.append({"id": f"{name}:rng", "flag": "-device", "value": f"virtio-rng-pci,id={name}-rng"})
```

### 14.3 删除参数

例子：触摸屏工位不需要远程画面里的绝对定位鼠标。

```python
args[:] = [a for a in args if a["id"] != "kiln-tablet"]
```

差异报告里这一项只有 `before`。计划里会多一条提示：

```text
info plugin.removed: 插件 recipes 删除了：参数 kiln-tablet
```

受保护的参数（§12 规则二）不能删除。

### 14.4 按宿主机信息分支

`host` 只读，用来做判断。例子：宿主机支持 AVX-512 时，用 OEM 字符串告诉客户机里的软件。

```python
cpu = data["host"]["cpu"]
if cpu["vendor"] == "amd" and "avx512f" in cpu["flags"]:
    find_arg(args, f"{name}:oem")["value"] += ",value=host-avx512=1"
```

| | `recipes:oem` 的 value |
| :--- | :--- |
| 输出（示例宿主机有 avx512f） | `type=11,value=line=3,value=host-avx512=1` |

**可以用来判断的字段**：CPU 厂商和标志（`host.cpu.flags` 只包含与虚拟化相关的一组）、每个 CPU 的拓扑、KVM 参数、IOMMU、PCI 和 USB 设备、固件、内核版本。

**QEMU 版本**：宿主机信息里目前没有 QEMU 版本。需要按 QEMU 能力区分时，请让用户在插件的 `config` 里写明。

### 14.5 使用 assets 资源文件

文件先在 `resources` 里声明成 `file` 资源，参数里用 `@{id}` 引用（§7）。路径用 `assets_dir` 拼出来，不要写死。

```python
def add_file(plan, id, name):
    plan["resources"].append({"kind": "file", "id": id, "path": f"{data['assets_dir']}/{name}"})
    return "@{" + id + "}"
```

例子一：把一个配置文件交给客户机。
- **Linux 客户机**：加载 `qemu_fw_cfg` 模块后，从 `/sys/firmware/qemu_fw_cfg/by_name/opt/com.example.line3/station.json/raw` 读取。
- **Windows 客户机**：需要 virtio-win 里的 fw_cfg 驱动。

```python
station = add_file(plan, f"{name}:station", "station.json")
args.append({"id": f"{name}:station", "flag": "-fw_cfg",
             "value": f"name=opt/com.example.line3/station.json,file={station}"})
```

例子二：给网卡换一个网络启动用的 option ROM（工厂批量装机）：

```python
set_option(find_arg(args, "net0"), "romfile", add_file(plan, f"{name}:ipxe", "ipxe.rom"))
```

差异报告：

```json
"files": [
  "recipes:station: $ASSETS/station.json",
  "recipes:ipxe: $ASSETS/ipxe.rom"
],
"args": [
  { "id": "net0",
    "before": "-device e1000e,id=net0,netdev=net0,mac=66:bd:ce:5d:0e:3f,bus=kiln-rp2",
    "after":  "-device e1000e,id=net0,netdev=net0,mac=66:bd:ce:5d:0e:3f,bus=kiln-rp2,romfile=@{recipes:ipxe}" },
  { "id": "recipes:station",
    "after": "-fw_cfg name=opt/com.example.line3/station.json,file=@{recipes:station}" }
]
```

参数里直接写路径、`file` 资源指向 `assets/` 以外，都会被拒绝（§7、§18）。

### 14.6 输出警告

警告不阻止启动，会显示在计划的提示里：

```python
if len(tag) > 32:
    warnings.append("资产标签超过 32 个字符，部分资产管理软件只显示前 32 个")
json.dump({"plan": plan, "warnings": warnings}, sys.stdout)
```

```text
warn plugin.warning: 资产标签超过 32 个字符，部分资产管理软件只显示前 32 个
```

### 14.7 报错退出

配置不对、无法继续时，把原因写到 stderr，以非 0 退出码退出。stdout 写什么都不会被采用：

```python
print('缺少 config.tag，例如 config = { tag = "LINE3-PLC-07" }', file=sys.stderr)
sys.exit(1)
```

用户在计划里看到：

```text
error 插件 asset-tag 失败：退出码 1：缺少 config.tag，例如 config = { tag = "LINE3-PLC-07" } [plugin:asset-tag]
```

错误信息要写给使用者看：说清楚哪里不对、该怎么改。只保留 stderr 的最后 16 KiB。

## 15. 多语言最小插件

### 15.1 四个示例

四个示例做同一件事：把配置里的字符串写进 SMBIOS OEM 字符串（type 11），客户机里的软件可以读到它们，比如工位号、产线号：

```toml
[[plugin]]
name = "oem-strings-rust"        # 或 oem-strings-go、oem-strings-jq
config = { strings = ["station=7", "line=3,cell=2"] }
```

| 语言 | 目录 | 入口 | 怎样得到入口 |
| :--- | :--- | :--- | :--- |
| Python | [`plugins/asset-tag`](../plugins/asset-tag/) | `asset-tag.py` | 直接运行（写的是资产标签，见 §13） |
| Rust | [`plugins/examples/oem-strings-rust`](../plugins/examples/oem-strings-rust/) | `oem-strings-rust` | `cargo build --release`，再把 `target/release/oem-strings-rust` 复制进插件目录 |
| Go | [`plugins/examples/oem-strings-go`](../plugins/examples/oem-strings-go/) | `oem-strings-go` | `CGO_ENABLED=0 go build -o oem-strings-go .` |
| shell + jq | [`plugins/examples/oem-strings-jq`](../plugins/examples/oem-strings-jq/) | `oem-strings.sh` | 直接运行，需要 `/usr/bin/jq` |

- **三个测试用例**：每个示例都有 `basic`（值里带逗号）、`empty`（空列表，只给警告）、`missing`（缺少配置，报错退出），结果互相一致。
- **CI**：示例都由 CI 运行，所以文档里的代码一定能跑通。完整代码见附录，每一步都有注释。

各语言的要点：
- **Python**：用 `json.load(sys.stdin)` 读入整份数据，改完 `json.dump` 写出。只用标准库。
- **Rust**：用 `serde_json::Value` 整体读写，不要反序列化成自己定义的结构体。否则自己没定义的字段会丢掉，kilnd 会因为缺少字段拒绝结果。
- **Go**：用 `map[string]any`，并调用 `Decoder.UseNumber()`，让数字保持原样。
- **jq**：一条 jq 程序就能完成修改。参数检查用 `jq -e` 先做，失败时由 shell 写 stderr 并退出。

### 15.2 运行环境的注意事项

- **解释器的位置**：插件运行时环境变量被清空，`PATH` 只有 `/usr/local/bin:/usr/bin:/bin`，也没有 `HOME`。
  - 脚本的解释器（`python3`、`jq`、`sh`……）必须装在这几个目录里。
  - 装在用户目录里的解释器和库（pyenv、conda、`pip install --user`、nvm）都用不了。
- **第三方库**：Python 等脚本语言最好只用标准库。确实需要第三方库时，把它放进插件目录，用相对于 `KILN_PLUGIN_DIR` 的路径加载。插件运行时的工作目录就是插件目录。
- **编译型语言**：打包成单个可执行文件最稳妥。
  - Go：`CGO_ENABLED=0` 得到静态链接的程序。
  - Rust：用 `x86_64-unknown-linux-musl` 目标可以得到完全静态的程序；默认目标只依赖系统的 glibc，一般也没问题。
- **没有网络**：插件运行时没有网络（§8），所有数据从输入、`config` 或 `assets/` 获得。

## 16. 开发流程

### 16.1 从零开始写一个插件

1. **建目录**：目录名就是插件名。

   ```bash
   mkdir -p my-plugin/tests/basic
   ```

2. **写清单**：

   ```bash
   printf 'name = "my-plugin"\nversion = "0.1.0"\nplan_version = 2\nentry = "run.py"\n' > my-plugin/plugin.toml
   ```

3. **准备测试用例**：可以从示例开始，把 `[[plugin]]` 的 `name` 改成 `my-plugin`。

   ```bash
   cp docs/plugin-examples/vm.toml docs/plugin-examples/host.json my-plugin/tests/basic/
   ```

4. **写入口程序**：参考 §14 和附录，然后加上可执行权限。

   ```bash
   chmod +x my-plugin/run.py
   ```

### 16.2 本地调试

`kiln plugin input` 打印插件在某个用例下会读到的完整输入，和 kilnd 实际交给插件的一模一样。它不需要 kilnd，也不需要 root：

```bash
kiln plugin input my-plugin --fixture my-plugin/tests/basic > input.json
```

然后直接用管道喂给插件，看它写出什么：

```bash
./my-plugin/run.py < input.json | jq '.warnings, [.plan.qemu.args[] | select(.id | startswith("my-plugin:"))]'
```

这样手工运行时没有沙箱：有网络，环境变量也没有清空。以沙箱里的行为为准，用 `kiln plugin test` 确认。

### 16.3 测试

第一次运行，确认差异报告正确后写入 `expect.json`：

```bash
kiln plugin test my-plugin --bless
```

之后每次修改都跑一遍，结果与 `expect.json` 不同就失败，并打印预期和实际的报告：

```bash
kiln plugin test my-plugin
```

只跑一个用例：

```bash
kiln plugin test my-plugin --fixture my-plugin/tests/basic
```

`--json` 输出机器可读的结果，适合放进插件自己仓库的 CI：

```bash
kiln --json plugin test my-plugin
```

- **用例覆盖**：成功、只有警告、应当失败的情况，都写成用例（参考示例的 `basic`、`empty`、`missing`）。
- **确定性检查**：`kiln plugin test` 会把每个用例运行两次，两次结果不同就算失败（§17）。

### 16.4 安装、启用、预览

1. **安装**：需要 root。安装时会检查清单和入口，复制到 `/usr/lib/kiln/plugins/my-plugin/`。

   ```bash
   sudo kiln plugin install my-plugin
   ```

2. **确认安装**：确认 kilnd 能接受它。

   ```bash
   kiln plugin list
   ```

3. **启用**：在虚拟机配置里加上 `[[plugin]]`，然后保存配置。

   ```bash
   kiln vm apply line3-hmi.toml
   ```

4. **预览**：看插件改了什么。

   ```bash
   kiln plan line3-hmi
   ```

5. **只看命令行**：

   ```bash
   kiln plan line3-hmi --argv
   ```

更新插件时重新执行 `sudo kiln plugin install my-plugin` 即可。不需要重启 kilnd，下一次生成计划就会用新版本。

## 17. 规范与约定

### ID 命名

- **自己新加的项**：参数和宿主机改动的 ID 都用 `<插件名>:<名字>`，例如 `asset-tag:type3`、`oem-strings-go:type11`。这样不会和 Kiln 或其他插件冲突，看到 ID 就知道是谁加的。
- **Kiln 占用的 ID**，插件不要使用：
  - 以 `kiln-` 开头的；
  - 带种类前缀的：`netdev:`、`blockdev:`、`chardev:`、`tpmdev:`、`object:`、`global:`、`extra:`；
  - 用选项名作 ID 的：`machine`、`cpu`、`smp`、`m`、`rtc` 等；
  - 用户在配置里给设备起的 ID：`disk0`、`net0` 等。
- **QEMU 设备 ID**：`-device` 里的 `id=` 不能有冒号，写成 `<插件名>-<名字>`（§14.2）。
- **插件名**：不要用 `kiln`、`netdev` 这类容易和上面混淆的名字。

### 确定性与最小修改

- **确定性**：同样的输入必须得到同样的输出。不读时间、不用随机数、不访问网络、不读插件目录以外的文件、不依赖上一次运行留下的状态。
  - 原因：计划会被多次生成，预览一次、启动一次，两次必须一致，用户预览看到的才是真正执行的。
  - `kiln plugin test` 会把每个用例运行两次来检查这一点。
- **只改需要改的部分**：
  - 用 ID 找参数，不要按下标；
  - 整份读入、整份写出，自己不认识的字段原样保留；
  - 不要重新排序整个参数列表。
- **计划可能已经被改过**：插件可能运行在已经被改过的计划上，比如前面的插件、或用户 `extra_args` 里已经写了同样的东西。这时插件的结果也应当正确，或者明确报错。asset-tag 在已有资产标签时先删掉旧的再写，并给出警告，就是这个原因。
- **速度**：插件在每次预览时都会运行，应在 100 毫秒量级内完成。`timeout_ms` 设成实际需要的几倍即可，不要用最大值。

### 计划格式版本（plan_version）

- **声明**：插件在 `plugin.toml` 里声明 `plan_version`。和 Kiln 使用的版本不一致的插件不会运行，`kiln plugin list` 会显示原因。
- **启动时检查**：程序启动时也要检查输入里的 `plan_version`，遇到不认识的版本就报错退出，不要猜。
- **版本内的变化**：同一版本内 Kiln 只会增加可选字段。所以插件应当整份读写，不要假设字段是一个固定集合。
- **升级到新版本**：Kiln 升级到新的计划格式时，会在更新日志里说明变化和迁移方法。插件修改代码后，提高清单里的 `plan_version` 和自己的版本号。

### 插件版本号

`version` 用 `主版本.次版本.修订号`：

| 变化 | 增加 | 例子 |
| :--- | :--- | :--- |
| 已有虚拟机的计划会变，或 `config` 写法不再兼容 | 主版本 | 改了默认写入的 SMBIOS 类型；删除一个配置项 |
| 增加新功能，已有配置的结果不变 | 次版本 | 新增可选配置项 `types` |
| 修复问题，不改变正确配置下的结果 | 修订号 | 改进错误提示 |
| 改用新的 `plan_version` | 至少次版本 | 迁移到计划格式 v2 |

## 18. 常见错误与排查

插件出错时，计划里的提示统一是 `插件 <名称> 失败：<原因>`。下表按原因分类，左列是原因部分的写法。

### 安装与加载

| 报错 | 原因 | 处理 |
| :--- | :--- | :--- |
| `没有安装（/usr/lib/kiln/plugins/x 不存在）` | 配置里写了插件，但没有安装 | `sudo kiln plugin install <目录>`；或检查名字拼写 |
| `… 可被其他用户写入` | 安装目录里有组或其他用户可写的文件 | 用 `kiln plugin install` 重新安装，不要手工复制 |
| `… 的所有者不是 root` | 文件不属于 root | 同上 |
| `… 不是普通文件或目录（不允许符号链接）` | 安装目录里有符号链接 | 把链接换成实际文件 |
| `entry … 不是可执行文件` | 入口没有可执行权限，或者不存在 | `chmod +x`；编译型语言先构建再安装 |
| `插件目录名必须与 name（x）相同` | 目录名和清单里的 `name` 不一致 | 改成一致 |
| `插件使用计划格式 v1，这个版本的 Kiln 使用 v2` | 清单的 `plan_version` 与 Kiln 不符 | 见 §17 |
| `plugin.toml 格式错误：unknown field …` | 清单里有拼错或不支持的字段 | 对照 §3 |
| `无法启动 …：No such file or directory` | 脚本的解释器不存在，或不在 `/usr/local/bin:/usr/bin:/bin` 里 | 见 §15.2 |
| `没有可用的插件用户（kilnd 的 --plugin-user）` | 系统里没有 `kiln-plugin` 用户 | `sudo systemd-sysusers`，安装 `packaging/sysusers.d/kiln.conf` |

### 运行

| 报错 | 原因 | 处理 |
| :--- | :--- | :--- |
| `退出码 1：…` | 插件自己报错退出，后面是它的 stderr | 按插件给出的提示修改配置 |
| `被信号终止（…）` | 插件崩溃或被杀掉 | 用 §16.2 的方法手工运行，看具体原因 |
| `2000 毫秒内没有结束` | 超过清单里的 `timeout_ms` | 检查是否在等待网络或标准输入以外的东西；确实需要时调大 `timeout_ms`（最多 60000） |
| `输出超过 1 MiB` | stdout 太大 | 只输出 `{plan, warnings}`，调试信息写到 stderr |
| `插件退出后仍有进程占用它的输出` | 插件启动的后台进程脱离了进程组，还拿着 stdout | 不要在插件里启动后台进程 |
| `输出不是有效的插件结果：expected value at line 1 column 1` | stdout 不是 JSON，比如混进了调试输出 | 调试信息写到 stderr |
| `` 输出不是有效的插件结果：unknown field `sorce`, expected one of `id`, `flag`, `value`, `source` … `` | 字段名拼错，或多写了字段 | 对照 schema；kilnd 不会忽略未知字段 |
| `输出不是有效的插件结果：missing field …` | 少了必需字段：通常是用固定结构体反序列化，丢掉了不认识的字段 | 整份读写（§15） |
| `` 输出不是有效的插件结果：unknown variant `write_file` … `` | 宿主机改动用了 Kiln 不认识的 `kind` | 只能用 §5 表格里的种类 |

### 被规则拒绝

| 报错 | 原因 | 处理 |
| :--- | :--- | :--- |
| `插件不能修改 placement`（或 `identity`、`helpers`、`plugins`、`vm`、`qemu.binary`、`qemu.env`、`qemu.qmp`、`qemu.vnc`、`plan_version`） | 改了不允许插件改的部分 | 这些部分原样交回（§5） |
| `返回的计划格式是 v1，Kiln 使用 v2` | 输出的 `plan_version` 不是 2 | 原样交回 |
| `插件不能修改资源 image:disk0`、`插件不能删除资源 …` | 动了已有的资源 | 已有资源原样交回 |
| `插件只能添加 file 资源（自己 assets/ 里的文件），不能添加 …` | 添加了别的种类 | 只声明 `file` |
| `参数 qmp 由 Kiln 管理，插件不能修改（kilnd 控制虚拟机的唯一通道）` | 改动或删除了受保护参数 | 见 §12 规则二 |
| `插件不能使用 -monitor（会多开一条控制通道，绕过 kilnd）` | 用了禁止的选项 | 见 §12 规则一 |
| `参数 x 用了 JSON 形式，插件只能用 key=value 形式` | 值以 `{` 开头 | 改成 `key=value,…` |
| `-fw_cfg 里的 file=/etc/hostname：插件不能在参数里写文件路径…` | 参数里直接写了路径（包括相对路径） | 声明 `file` 资源，参数里写 `@{id}`（§7） |
| `-chardev 里的 path=@{socket:qmp}：插件只能引用 file 资源…` | 引用了 Kiln 的资源 | 只引用自己声明的 `file` 资源 |
| `资源 x 的路径 /etc/hostname：不在插件自己的 assets/（…）里` | `file` 资源越界：包括 `..` 或符号链接指到外面 | 把文件放进插件的 `assets/`，用 `assets_dir` 拼路径（§7） |
| `资源 x 的路径 …：插件没有 assets 目录，只能引用自己 assets/ 里的文件` | 声明了文件，但插件没有 `assets/` | 建 `assets/` 并把文件放进去 |
| `资源 x 的路径 …：必须是绝对路径，且在插件自己的 assets/ 里` | 用了相对路径 | 用 `assets_dir` 拼出绝对路径 |
| `资源 x 的路径 …：无法访问（No such file or directory …）` | 文件不存在 | 检查文件名；重新安装插件 |
| `参数 ID「x」为空或重复` | 新加的参数和已有参数 ID 相同 | 按 §17 起名 |
| `「x」不是 QEMU 选项` | `flag` 没有以 `-` 开头，或包含空格 | 写成 `-smbios` 这样的形式 |

### 其他现象

| 现象 | 原因 |
| :--- | :--- |
| `kiln plan` 有警告 `plugin.sandbox` | 普通用户运行 kilnd，系统不允许创建用户命名空间，插件这次没有断网（§8）。正式安装（root）不会出现 |
| `kiln plugin test` 报「同样的输入两次得到不同结果」 | 插件不是确定的，见 §17 |
| 计划里多了提示 `plugin.removed` | 插件删除了参数或宿主机改动，属于正常提示 |
| 插件改动的参数显示 `changed by …`，但自己没改它 | 检查是否改动了这个参数的 `value` 写法，比如键的顺序或空格。kilnd 比较的是 QEMU 实际读到的内容 |

## 附录：示例插件完整代码

以下代码与仓库里的文件完全相同（测试会检查这一点）。

### A. Python：asset-tag

`plugins/asset-tag/plugin.toml`：

```toml
name = "asset-tag"
version = "1.1.0"
plan_version = 2
entry = "asset-tag.py"
timeout_ms = 5000
description = "Writes an SMBIOS asset tag (chassis and optionally board) from the VM config"
```

`plugins/asset-tag/asset-tag.py`：

```python
#!/usr/bin/env python3
"""Kiln 示例插件（Python）：把资产标签写进虚拟机的 SMBIOS 表。

客户机里的资产管理软件可以读到这个标签，用来识别是哪一台工控机。

配置（写在虚拟机的 TOML 里）：

    [[plugin]]
    name = "asset-tag"
    config = { tag = "LINE3-PLC-07", types = [3, 2] }

tag    必填；1–64 个可打印 ASCII 字符
types  可选；要写的 SMBIOS 类型：3 = 机箱（默认），2 = 主板

只用 Python 标准库。宿主机上要有 python3（插件运行时 PATH 只有
/usr/local/bin:/usr/bin:/bin）。
"""

import json
import sys


def fail(message):
    # 出错：原因写到 stderr，以非 0 退出码退出。
    # Kiln 会拒绝启动这台虚拟机，并把 stderr 显示给用户。
    print(message, file=sys.stderr)
    sys.exit(1)


def escape(value):
    # QEMU 选项里，值中的逗号要写成两个逗号。
    return value.replace(",", ",,")


def main():
    # 1. 从 stdin 读入全部输入：plan_version、plugin、config、host、plan、assets_dir。
    data = json.load(sys.stdin)

    # 2. 只处理自己认识的计划格式版本。
    if data["plan_version"] != 2:
        fail(f"不支持的计划格式版本：{data['plan_version']}")

    # 3. 读取并检查配置。没写 config 时它是 null，这里当作空表。
    config = data.get("config") or {}
    plan = data["plan"]
    warnings = []

    tag = config.get("tag")
    if not isinstance(tag, str) or not tag:
        fail('缺少 config.tag，例如 config = { tag = "LINE3-PLC-07" }')
    if len(tag) > 64 or not all(" " <= c <= "~" for c in tag):
        fail("config.tag 只能是 1–64 个可打印 ASCII 字符")
    types = config.get("types", [3])
    if not types or any(t not in (2, 3) for t in types):
        fail("config.types 只能包含 2（主板）和 3（机箱）")

    # 4. 修改计划。qemu.args 是参数列表，每项有 id、flag、value。
    args = plan["qemu"]["args"]
    for t in types:
        # Kiln 已经为每个类型写了一个 -smbios 参数（放序列号），ID 是
        # smbios-type2 / smbios-type3：有就在它后面追加 asset=…，
        # Kiln 会把它的来源标成 kiln+plugin:asset-tag。
        arg = next((a for a in args if a["id"] == f"smbios-type{t}"), None)
        if arg is None:
            # 没有就新加一个。自己的参数 ID 以「插件名:」开头；
            # 不用写 source，Kiln 会比对前后差异，自己标注来源。
            arg = {"id": f"asset-tag:type{t}", "flag": "-smbios", "value": f"type={t}"}
            args.append(arg)
        # value 是 QEMU 的 key=value,… 写法。先去掉已有的 asset=，再追加新的。
        parts = [p for p in arg["value"].split(",") if not p.startswith("asset=")]
        if len(parts) != len(arg["value"].split(",")):
            # 警告不阻止启动，会显示在计划里。
            warnings.append(f"替换了 SMBIOS 类型 {t} 里原有的资产标签")
        arg["value"] = ",".join(parts + ["asset=" + escape(tag)])

    # 5. 把完整的计划和警告写到 stdout，然后正常退出（退出码 0）。
    json.dump({"plan": plan, "warnings": warnings}, sys.stdout)


if __name__ == "__main__":
    main()
```

### B. Rust：oem-strings-rust

`plugins/examples/oem-strings-rust/Cargo.toml`：

```toml
# 示例插件的 Cargo.toml。在仓库外单独开发时，只需要 [package] 和
# [dependencies] 两节；[dev-dependencies] 只用于在 Kiln 仓库里跑测试。
[package]
name = "oem-strings-rust"
version = "1.1.0"
edition = "2024"
rust-version = "1.88"
publish = false

[dependencies]
serde_json = "1"

[dev-dependencies]
kiln-plugin = { path = "../../../crates/kiln-plugin" }
tempfile = "3"

# 只在 Kiln 仓库里需要：说明这个示例不继承工作区的 lint 设置，
# 和在仓库外单独开发时一样。
[lints]
```

`plugins/examples/oem-strings-rust/src/main.rs`：

```rust
//! Kiln 示例插件（Rust）：把配置里的字符串写进 SMBIOS OEM 字符串（type 11），
//! 客户机里的软件可以读到它们，比如工位号、产线号。
//!
//! 配置：
//!
//! ```toml
//! [[plugin]]
//! name = "oem-strings-rust"
//! config = { strings = ["station=7", "line=3"] }
//! ```

use std::io::Read;

use serde_json::{Value, json};

fn main() {
    // 出错时把原因写到 stderr，并以非 0 退出码退出：
    // Kiln 会拒绝启动这台虚拟机，并把 stderr 显示给用户。
    if let Err(message) = run() {
        eprintln!("{message}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    // 1. 从 stdin 读入全部输入。用 serde_json::Value 整体读写，
    //    这样计划里插件不关心的字段会原样保留、原样交回。
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| format!("读取输入失败：{e}"))?;
    let mut input: Value =
        serde_json::from_str(&text).map_err(|e| format!("输入不是 JSON：{e}"))?;

    // 2. 只处理自己认识的计划格式版本。
    if input["plan_version"] != 2 {
        return Err(format!("不支持的计划格式版本：{}", input["plan_version"]));
    }

    // 3. 读取并检查配置。插件名用来给自己新加的参数起 ID。
    let name = input["plugin"]["name"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let strings = input["config"]["strings"]
        .as_array()
        .ok_or("config.strings 必须是字符串列表，例如 config = { strings = [\"station=7\"] }")?;
    let mut values = Vec::new();
    for s in strings {
        let s = s.as_str().ok_or("config.strings 里只能是字符串")?;
        if s.is_empty() || s.len() > 64 || !s.chars().all(|c| (' '..='~').contains(&c)) {
            return Err(format!("「{s}」不合法：只能是 1–64 个可打印 ASCII 字符"));
        }
        // QEMU 选项里，值中的逗号要写成两个逗号。
        values.push(format!("value={}", s.replace(',', ",,")));
    }

    // 4. 修改计划：取出 plan，在 qemu.args 里插入一个新参数。
    let mut plan = input["plan"].take();
    let mut warnings: Vec<String> = Vec::new();
    if values.is_empty() {
        // 不是错误，只提醒用户：虚拟机照常启动。
        warnings.push("config.strings 是空的，没有写入 OEM 字符串".into());
    } else {
        let args = plan["qemu"]["args"]
            .as_array_mut()
            .ok_or("计划里没有 qemu.args")?;
        // 新参数的 ID 以「插件名:」开头，不会和 Kiln 或其他插件冲突。
        // 不用写 source：Kiln 会比对前后差异，自己标注来源。
        let arg = json!({
            "id": format!("{name}:type11"),
            "flag": "-smbios",
            "value": format!("type=11,{}", values.join(",")),
        });
        // 插在最后一个 -smbios 后面，让命令行更好读；没有就放到最后。
        let at = args
            .iter()
            .rposition(|a| a["flag"] == "-smbios")
            .map_or(args.len(), |i| i + 1);
        args.insert(at, arg);
    }

    // 5. 把完整的计划和警告写到 stdout，然后正常退出（退出码 0）。
    let output = json!({ "plan": plan, "warnings": warnings });
    serde_json::to_writer(std::io::stdout().lock(), &output)
        .map_err(|e| format!("写出结果失败：{e}"))?;
    Ok(())
}
```toml
//! [[plugin]]
//! name = "oem-strings-rust"
//! config = { strings = ["station=7", "line=3"] }
//! ```

use std::io::Read;

use serde_json::{Value, json};

fn main() {
    // 出错时把原因写到 stderr，并以非 0 退出码退出：
    // Kiln 会拒绝启动这台虚拟机，并把 stderr 显示给用户。
    if let Err(message) = run() {
        eprintln!("{message}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    // 1. 从 stdin 读入全部输入。用 serde_json::Value 整体读写，
    //    这样计划里插件不关心的字段会原样保留、原样交回。
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| format!("读取输入失败：{e}"))?;
    let mut input: Value =
        serde_json::from_str(&text).map_err(|e| format!("输入不是 JSON：{e}"))?;

    // 2. 只处理自己认识的计划格式版本。
    if input["plan_version"] != 1 {
        return Err(format!("不支持的计划格式版本：{}", input["plan_version"]));
    }

    // 3. 读取并检查配置。插件名用来给自己新加的参数起 ID。
    let name = input["plugin"]["name"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let strings = input["config"]["strings"]
        .as_array()
        .ok_or("config.strings 必须是字符串列表，例如 config = { strings = [\"station=7\"] }")?;
    let mut values = Vec::new();
    for s in strings {
        let s = s.as_str().ok_or("config.strings 里只能是字符串")?;
        if s.is_empty() || s.len() > 64 || !s.chars().all(|c| (' '..='~').contains(&c)) {
            return Err(format!("「{s}」不合法：只能是 1–64 个可打印 ASCII 字符"));
        }
        // QEMU 选项里，值中的逗号要写成两个逗号。
        values.push(format!("value={}", s.replace(',', ",,")));
    }

    // 4. 修改计划：取出 plan，在 qemu.args 里插入一个新参数。
    let mut plan = input["plan"].take();
    let mut warnings: Vec<String> = Vec::new();
    if values.is_empty() {
        // 不是错误，只提醒用户：虚拟机照常启动。
        warnings.push("config.strings 是空的，没有写入 OEM 字符串".into());
    } else {
        let args = plan["qemu"]["args"]
            .as_array_mut()
            .ok_or("计划里没有 qemu.args")?;
        // 新参数的 ID 以「插件名:」开头，不会和 Kiln 或其他插件冲突。
        // 不用写 source：Kiln 会比对前后差异，自己标注来源。
        let arg = json!({
            "id": format!("{name}:type11"),
            "flag": "-smbios",
            "value": format!("type=11,{}", values.join(",")),
        });
        // 插在最后一个 -smbios 后面，让命令行更好读；没有就放到最后。
        let at = args
            .iter()
            .rposition(|a| a["flag"] == "-smbios")
            .map_or(args.len(), |i| i + 1);
        args.insert(at, arg);
    }

    // 5. 把完整的计划和警告写到 stdout，然后正常退出（退出码 0）。
    let output = json!({ "plan": plan, "warnings": warnings });
    serde_json::to_writer(std::io::stdout().lock(), &output)
        .map_err(|e| format!("写出结果失败：{e}"))?;
    Ok(())
}
```

### C. Go：oem-strings-go

`plugins/examples/oem-strings-go/go.mod`：

```text
module example.com/kiln/oem-strings-go

go 1.22
```

`plugins/examples/oem-strings-go/main.go`：

```go
// Kiln 示例插件（Go）：把配置里的字符串写进 SMBIOS OEM 字符串（type 11），
// 客户机里的软件可以读到它们，比如工位号、产线号。
//
// 配置：
//
//	[[plugin]]
//	name = "oem-strings-go"
//	config = { strings = ["station=7", "line=3"] }
//
// 只用标准库。构建：go build -o oem-strings-go .
package main

import (
	"encoding/json"
	"fmt"
	"os"
	"strings"
)

func main() {
	// 出错时把原因写到 stderr，并以非 0 退出码退出：
	// Kiln 会拒绝启动这台虚拟机，并把 stderr 显示给用户。
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func run() error {
	// 1. 从 stdin 读入全部输入。用 map[string]any 整体读写，
	//    这样计划里插件不关心的字段会原样保留、原样交回。
	//    UseNumber 让数字保持原样，不被转成 float64。
	dec := json.NewDecoder(os.Stdin)
	dec.UseNumber()
	var input map[string]any
	if err := dec.Decode(&input); err != nil {
		return fmt.Errorf("输入不是 JSON：%v", err)
	}

	// 2. 只处理自己认识的计划格式版本。
	if fmt.Sprint(input["plan_version"]) != "2" {
		return fmt.Errorf("不支持的计划格式版本：%v", input["plan_version"])
	}

	// 3. 读取并检查配置。插件名用来给自己新加的参数起 ID。
	name, _ := input["plugin"].(map[string]any)["name"].(string)
	config, _ := input["config"].(map[string]any)
	list, ok := config["strings"].([]any)
	if !ok {
		return fmt.Errorf(`config.strings 必须是字符串列表，例如 config = { strings = ["station=7"] }`)
	}
	var values []string
	for _, item := range list {
		s, ok := item.(string)
		if !ok {
			return fmt.Errorf("config.strings 里只能是字符串")
		}
		if !printable(s) {
			return fmt.Errorf("「%s」不合法：只能是 1–64 个可打印 ASCII 字符", s)
		}
		// QEMU 选项里，值中的逗号要写成两个逗号。
		values = append(values, "value="+strings.ReplaceAll(s, ",", ",,"))
	}

	// 4. 修改计划：在 qemu.args 里插入一个新参数。
	plan := input["plan"].(map[string]any)
	qemu := plan["qemu"].(map[string]any)
	args := qemu["args"].([]any)
	warnings := []string{}
	if len(values) == 0 {
		// 不是错误，只提醒用户：虚拟机照常启动。
		warnings = append(warnings, "config.strings 是空的，没有写入 OEM 字符串")
	} else {
		// 新参数的 ID 以「插件名:」开头，不会和 Kiln 或其他插件冲突。
		// 不用写 source：Kiln 会比对前后差异，自己标注来源。
		arg := map[string]any{
			"id":    name + ":type11",
			"flag":  "-smbios",
			"value": "type=11," + strings.Join(values, ","),
		}
		// 插在最后一个 -smbios 后面，让命令行更好读；没有就放到最后。
		at := len(args)
		for i, a := range args {
			if a.(map[string]any)["flag"] == "-smbios" {
				at = i + 1
			}
		}
		args = append(args[:at], append([]any{arg}, args[at:]...)...)
		qemu["args"] = args
	}

	// 5. 把完整的计划和警告写到 stdout，然后正常退出（退出码 0）。
	enc := json.NewEncoder(os.Stdout)
	enc.SetEscapeHTML(false)
	return enc.Encode(map[string]any{"plan": plan, "warnings": warnings})
}

// 1–64 个可打印 ASCII 字符。
func printable(s string) bool {
	if len(s) == 0 || len(s) > 64 {
		return false
	}
	for _, c := range s {
		if c < ' ' || c > '~' {
			return false
		}
	}
	return true
}
```

### D. shell + jq：oem-strings-jq

`plugins/examples/oem-strings-jq/plugin.toml`：

```toml
name = "oem-strings-jq"
version = "1.1.0"
plan_version = 2
entry = "oem-strings.sh"
timeout_ms = 2000
description = "Writes SMBIOS OEM strings (type 11) from the VM config (shell + jq example)"
```

`plugins/examples/oem-strings-jq/oem-strings.sh`：

```sh
#!/bin/sh
# Kiln 示例插件（shell + jq）：把配置里的字符串写进 SMBIOS OEM 字符串
# （type 11），客户机里的软件可以读到它们，比如工位号、产线号。
#
# 配置：
#   [[plugin]]
#   name = "oem-strings-jq"
#   config = { strings = ["station=7", "line=3"] }
#
# 需要宿主机上有 /usr/bin/jq。插件运行时环境变量被清空，PATH 只有
# /usr/local/bin:/usr/bin:/bin，所以只能用这几个目录里的程序。

# 任何命令失败都立即退出（退出码非 0，Kiln 拒绝启动并显示 stderr）。
set -eu

# 1. 读入全部输入，存进变量，后面要用两次。
input=$(cat)

# 2. 只处理自己认识的计划格式版本。
if [ "$(printf '%s' "$input" | jq '.plan_version')" != 2 ]; then
    echo "不支持的计划格式版本" >&2
    exit 1
fi

# 3. 检查配置：strings 必须是列表，每一项是 1–64 个可打印 ASCII 字符。
#    jq -e 在结果为 false 时返回非 0 退出码。
if ! printf '%s' "$input" | jq -e '
    (.config.strings | type) == "array"
    and all(.config.strings[]; type == "string" and test("^[ -~]{1,64}$"))
' >/dev/null; then
    echo 'config.strings 必须是字符串列表，每一项是 1–64 个可打印 ASCII 字符，例如 config = { strings = ["station=7"] }' >&2
    exit 1
fi

# 4. 修改计划并写出 {plan, warnings}。整份计划原样交回，只改需要的部分。
printf '%s' "$input" | jq -c '
  # 每个字符串写成 value=…，值里的逗号要写成两个逗号（QEMU 的转义规则）
  [.config.strings[] | "value=" + gsub(","; ",,")] as $values
  | .plugin.name as $name
  | if ($values | length) == 0 then
      # 不是错误，只提醒用户：虚拟机照常启动
      {plan: .plan, warnings: ["config.strings 是空的，没有写入 OEM 字符串"]}
    else
      # 新参数的 ID 以「插件名:」开头；不用写 source，Kiln 会自己标注
      {id: ($name + ":type11"), flag: "-smbios", value: ("type=11," + ($values | join(",")))} as $arg
      # 插在最后一个 -smbios 后面；没有就放到最后
      | (.plan.qemu.args | map(.flag) | rindex("-smbios")) as $last
      | (if $last == null then (.plan.qemu.args | length) else $last + 1 end) as $at
      | .plan.qemu.args |= (.[:$at] + [$arg] + .[$at:])
      | {plan: .plan, warnings: []}
    end
'
```
