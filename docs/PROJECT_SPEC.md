# Kiln 项目说明

本文档只记录 Kiln **当前已经实现并验证过**的事实。计划中的内容见 [ROADMAP.md](ROADMAP.md)，系统设计见 [ARCHITECTURE.md](ARCHITECTURE.md)，配置写法见 [CONFIG.md](CONFIG.md)，插件开发见 [PLUGINS.md](PLUGINS.md)，版本变化见 [CHANGELOG.md](CHANGELOG.md)。

当前版本：**v0.1.1**（M0 骨架 + M1 配置与计划引擎 + 插件机制重做）

---

## 1. 定位

| 项 | 内容 |
| :--- | :--- |
| 是什么 | 面向工控与工作站场景的 Linux KVM/VFIO 虚拟机管理平台，vm-studio 的重写版 |
| 执行引擎 | [qemu-next](https://github.com/Renolis-Lyle/qemu-next)，通过 QMP 直接驱动，不使用 libvirt |
| 当前能力 | 守护进程、Web 网关、命令行已打通，包含认证与 API 描述；可以保存虚拟机配置、探测宿主机、生成并预览启动计划；**还不能真正启动虚拟机** |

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
| 生成文件 | `cargo xtask codegen` 生成 `api/openapi.json`（`--check` 只检查不写入） |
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
| `plugins/asset-tag` | 示例插件 | — | 把资产标签写进 SMBIOS（Python，只用标准库） |
| `plugins/examples/oem-strings-{rust,go,jq}` | 示例插件 | — | 同一个最小插件的 Rust、Go、shell + jq 版本：把配置里的字符串写进 SMBIOS OEM 字符串；Rust 版是工作区成员 |
| `crates/xtask` | `cargo xtask` | — | 项目任务（目前只有 `codegen`） |

```text
浏览器 ──HTTP 127.0.0.1:8730──▶ kiln-gateway（普通用户）
                                  │ 令牌登录 / 会话 Cookie / Host 与 Origin 校验
                                  ▼
kiln（普通用户）──Unix socket──▶ kilnd（root）
               /run/kiln/kilnd.sock  0660 root:kiln，按 SO_PEERCRED 二次校验
```

## 4. kilnd

- **socket 来源**：优先使用 systemd socket 激活（读取后立即清除 `LISTEN_*` 环境变量，描述符设为 close-on-exec）；否则自己绑定 `--socket`（默认 `/run/kiln/kilnd.sock`），权限 `--socket-mode`（默认 660），属组 `--socket-group`（默认 `kiln`，组不存在时给出警告并跳过）。
- **旧 socket 文件处理**：已有进程在监听时报错退出；确认失效的 socket 会被替换；不是 socket 的文件一律不删。自己绑定的 socket 在退出时删除。
- **调用者校验**：每个连接在接受时读取对端 uid、gid、pid，并从 `/proc/<pid>/status` 读取附加组。放行以下调用者：
  - root；
  - 与守护进程相同的用户；
  - `--allow-uid` 列出的用户；
  - socket 属组成员。

  其他调用者的所有请求都返回 403。
- **退出**：收到 SIGTERM 或 SIGINT 后优雅退出。
- **子命令**：`kilnd openapi` 打印 OpenAPI 文档。
- **路径与程序参数**：

  | 参数 | 默认值 | 用途 |
  | :--- | :--- | :--- |
  | `--config-dir`（`KILN_CONFIG_DIR`） | `/etc/kiln` | 下有 `vms/` |
  | `--plugins-dir`（`KILN_PLUGINS_DIR`） | `/usr/lib/kiln/plugins` | 已安装的插件，每个一个目录 |
  | `--state-dir` | `/var/lib/kiln` | 每台虚拟机的持久状态（UEFI 变量、TPM） |
  | `--run-dir` | `/run/kiln` | 每台虚拟机的 socket |
  | `--qemu`（`KILN_QEMU`） | `/usr/bin/qemu-system-x86_64` | QEMU 程序 |
  | `--swtpm` | `/usr/bin/swtpm` | 软件 TPM 程序 |
  | `--plugin-user` | `kiln-plugin` | 插件以这个专用用户运行（kilnd 为 root 时）；用户不存在时插件不运行 |

- **配置存储**：
  - 写入时先写临时文件再改名，权限 644。
  - 缺少身份种子时，用 getrandom 生成并写入 `[identity]`，其余文本和注释不变。
  - 旧格式版本的文件迁移后再保存。
  - 文件名与 `name` 不一致的文件按无效处理。
- **插件运行**（细节见 [PLUGINS.md](PLUGINS.md) §8）：
  - 安装目录及插件目录里的所有文件必须属于 root（或守护进程自己的用户），不能被组或其他用户写入，不能有符号链接；入口程序必须可执行。
  - kilnd 为 root 时：切换到插件用户（清空附加组），进入新的网络命名空间（没有网络）。
  - 普通用户运行时：以当前用户运行，通过用户命名空间断网；系统不允许时照常运行并给出警告（`plugin.sandbox`）。
  - 所有情况：设置 `no_new_privs`，独立进程组，清空环境变量（只留 `PATH`、`LANG`、`KILN_PLUGIN_DIR`），工作目录为插件目录。
  - 按清单里的 `timeout_ms` 超时（默认 10 秒，最多 60 秒），stdout 上限 1 MiB，stderr 保留 16 KiB 用于报错；插件退出或超时后整个进程组被杀掉。
  - 插件失败时计划带上错误（`plugin.failed`），后面的插件不再运行。

## 5. kiln-gateway

- **监听**：默认 `127.0.0.1:8730`。非回环地址需要 `--allow-remote`，以 root 运行需要 `--allow-root`，否则拒绝启动。
- **令牌**：32 字节随机数（URL 安全的 base64），存于 `$XDG_CONFIG_HOME/kiln/gateway-token`（默认 `~/.config/kiln/gateway-token`），文件权限 600。文件对其他用户可读时拒绝启动。令牌比较采用常量时间。
- **子命令**：
  - `serve`：默认子命令，提供网页和 API；
  - `login-url`：打印 `http://<地址>/#token=<令牌>` 形式的登录链接；
  - `rotate-token`：更换令牌。
- **登录**：
  - `POST /auth/login` 校验令牌，成功后发放会话 Cookie（`kiln_session`，`HttpOnly; SameSite=Strict`，有效 12 小时，存在内存中，最多 64 个）；失败时延迟 400 ms 再返回 401。
  - `POST /auth/logout` 注销会话，`GET /auth/session` 查询登录状态。
  - 脚本可以直接带 `Authorization: Bearer <令牌>` 访问 API。
- **请求检查**（对所有请求生效）：
  - `Host` 必须是网关自己的名字：监听地址本身，回环时另加 `127.0.0.1` / `localhost` / `[::1]`，以及 `--allow-host` 指定的名字。
  - 会改状态（非 GET/HEAD/OPTIONS）或要求协议升级、并且依赖 Cookie 认证的请求，必须带同源 `Origin`。
  - 带 `Sec-Fetch-Site: cross-site` 的 `/api/`、`/auth/` 请求一律拒绝。
- **转发**：`/api/<路径>` 转发为 kilnd 的 `/<路径>`。转发时去掉逐跳头以及 `Cookie`、`Authorization`，`Host` 改为 `kilnd`，请求体上限 1 MiB。kilnd 不可达时返回 502（`daemon_unavailable`）。
- **网页**：
  - 编译时嵌入 `web/dist`；该目录不存在时，使用自带的临时页面（`builtin/`），可以登录并查看守护进程状态。
  - 没有扩展名的路径回退到 `index.html`。
- **安全响应头**：所有响应都带 CSP（`default-src 'self'`，`frame-ancestors 'none'` 等）、`X-Frame-Options: DENY`、`X-Content-Type-Options: nosniff`、`Referrer-Policy: no-referrer`；`/api/`、`/auth/` 的响应另加 `Cache-Control: no-store`。

## 6. kiln（命令行）

- 源码在 `crates/kiln-cli`，生成的可执行文件名为 `kiln`。
- 子命令：
  - `status`（健康状态 + 版本 + 调用者身份）、`version`、`whoami`；
  - `host`：宿主机信息摘要（CPU 与 L3 域、内存、KVM、IOMMU、PCI、USB、固件）；
  - `vm list`、`vm show <名称>`、`vm apply <文件>`（名称取自文件）；
  - `plan <名称>` / `plan --file <文件>`：显示启动计划，`--argv` 只输出 QEMU 命令行；插件新增或修改的参数和宿主机改动单独标出；计划有错误时退出码为 2；
  - `plugin list` / `plugin install <目录>` / `plugin test <目录> [--fixture <用例>] [--bless]` / `plugin input <目录> --fixture <用例>`：直接操作插件目录，不经过 kilnd；默认安装位置需要 root；`test` 把每个用例运行两次，结果不同即失败；`input` 打印插件在该用例下读到的完整输入。
- 通用参数：`--socket`（或环境变量 `KILN_SOCKET`）、`--json`。
- 连接失败时给出原因提示：socket 不存在、没有权限（需要加入 `kiln` 组）、socket 已失效。

## 7. API（kilnd，经网关时前缀为 `/api`）

| 方法与路径 | 返回 |
| :--- | :--- |
| `GET /v1/health` | `{"status":"ok"}` |
| `GET /v1/version` | `{"name":"kilnd","version":…,"api_version":"v1"}` |
| `GET /v1/whoami` | `{"uid","gid","pid","authorized_by"}`，其中 `authorized_by` 取 `root` / `daemon_user` / `allowed_user` / `group` |
| `GET /v1/host` | 宿主机信息（`HostInfo`） |
| `GET /v1/vms` | 配置列表：名称、描述、是否有效 |
| `GET /v1/vms/{name}` | 配置原文、解析结果、问题列表；不存在时 404 `vm_not_found` |
| `PUT /v1/vms/{name}` | 请求体为 TOML。校验通过后保存并返回；不通过时返回 422 `invalid_config`，不保存 |
| `GET /v1/vms/{name}/plan` | 已保存配置的启动计划（插件已执行） |
| `POST /v1/plan` | 请求体为 TOML，返回未保存配置的计划，用于预览修改 |
| 其他路径 | 404 `{"code":"not_found","message":…}` |

所有错误的格式都是 `{"code","message"}`，配置校验失败时另有 `issues: [{"path","message"}]`。`api/openapi.json` 由 `cargo xtask codegen` 从代码生成；它与代码不一致时，测试和 CI 都会失败。

## 8. 配置与计划

### 配置（kiln-spec）

- **写法**：见 [CONFIG.md](CONFIG.md)。
- **解析流程**：读取 `schema` → 逐级迁移（目前只有版本 1）→ 反序列化（拒绝未知字段）→ 字段校验（一次报出所有问题，带字段路径）。
- **只检查字段本身**，与宿主机有关的检查由计划引擎负责。字段校验包括：
  - 名称、ID、序列号、MAC、PCI 地址、USB ID、端口转发、分辨率的格式；
  - vCPU 上限 255、内存下限 128M；
  - 绑核数量与 vCPU 数一致；
  - 设备 ID 唯一，且不能以 `kiln-` 开头；
  - 选项之间的冲突，如 BIOS 不能开安全启动、`aio = "native"` 需要 `cache = "none"`。

### 宿主机探测（kiln-hostinfo）

- **读取来源**：`/proc`、`/sys`、`/dev/kvm`、QEMU 固件描述文件（`/usr/share/qemu/firmware`，可被 `/etc/qemu/firmware` 同名文件覆盖，空文件表示屏蔽）和 `/etc/qemu/bridge.conf`。
- **读取内容**：
  - CPU：厂商、型号、关键标志、每个逻辑 CPU 的核、SMT 兄弟、L3 域、首选核排名、调频策略；
  - 内存与 2M 大页；
  - KVM 模块参数；
  - IOMMU 组；
  - PCI 设备（类别、驱动、IOMMU 组、是否为启动显卡）；
  - USB 设备；
  - 内核版本和少数相关的内核启动参数。
- **不记录的内容**：USB 序列号；内核启动参数里与虚拟机无关的项（如根分区）。
- **读不到的项留空**，原因记在 `problems` 里，探测本身不会失败。可以指定根目录，测试用假目录树。

### 计划引擎（kiln-plan）

- **纯函数**：配置 + 宿主机信息 + 守护进程路径 → 计划。不读文件、不取时间、不用随机数。
- **计划内容**：
  - QEMU 参数（结构化，每个参数有唯一 ID 和来源）；
  - 渲染好的 argv；
  - 辅助进程（swtpm）；
  - 启动前准备（建目录、从模板复制 UEFI 变量文件）；
  - 宿主机改动（带规划时看到的当前值）；
  - 绑核；
  - 解析后的身份；
  - 待运行的插件；
  - 提示（info / warn / error，带稳定代码）。
- **可启动条件**：有 error 级提示时 `ok = false`。
- **主要规则**：
  - **QEMU 启动方式**：始终 `-S` 暂停启动、`-nodefaults`、`-display none`，QMP 和 VNC 都走 `<run_dir>/vms/<名称>/` 下的 Unix socket。
  - **设备布局**：每个 PCIe 设备独占一个 root port（从 0x02 槽起，每槽 8 个功能），另留 2 个空端口供热插拔；同一物理槽的直通功能合成一个多功能设备。
  - **固件**：按固件描述文件挑选：要安全启动时选带 `secure-boot` 的；模板未预置密钥时给出警告；需要 SMM 时开启 `smm=on`。
  - **Hyper-V**：使用 QEMU 推荐的 Windows 优化项；宿主机开启 AVIC/APICv 时加 `hv-avic`；排除某一项时，依赖它的项一并排除。
  - **CPU 选项**：`host` 型号加 `migratable=off`；`invtsc` 仅在宿主机有恒定 TSC 时开启；AMD 且客户机有超线程时开启 `topoext`。
  - **直通检查**：设备不存在、IOMMU 未开启、同组设备没有全部列出、桥设备，都报错；启动显卡给出警告；驱动不是 vfio-pci 的设备列为 `vfio_bind` 改动。
  - **宿主机调优**：已经是目标值的项（如 halt_poll_ns、调频策略）不列为改动，只给出提示。
  - **身份**：每个值由 SHA-256(种子 ‖ `kiln-identity-v1:` ‖ 标签) 派生，配置里写明的值优先。
- **计划格式**：带 `plan_version`（当前为 1）；每个 QEMU 参数和每项宿主机改动都有唯一 ID 和来源；所有计划类型拒绝未知字段。
- **插件协议**（详见 [PLUGINS.md](PLUGINS.md)）：
  - 插件从 stdin 读入 `{plan_version, plugin, config, host, plan, assets_dir}`，向 stdout 写出 `{plan, warnings}`，即修改后的完整计划。
  - kilnd 比对前后差异，自动标注来源（`plugin:<名称>`、`kiln+plugin:<名称>`），插件删除的项记为提示。
  - 插件只能改 QEMU 参数和宿主机改动（只限已知种类），计划的其他部分必须原样交回。
  - 默认安全规则：受保护参数（`name`、`S`、`nodefaults`、`no-user-config`、`qmp`、`vnc`）、禁止的选项（`-qmp`、`-monitor`、`-daemonize`、`-set` 等）、不接受 JSON 形式的值、新加的文件路径只能指向插件自己的 `assets/`（规范化后检查）。
  - 违反任何一条，这个插件的结果整体被拒绝。
  - 协议的 JSON Schema 由 `cargo xtask codegen` 生成：`api/plugin-input.v1.schema.json`、`api/plugin-output.v1.schema.json`。
  - 文档用的接口示例 `docs/plugin-examples/input.json`、`output.json` 也由 `cargo xtask codegen` 生成：用示例配置和宿主机生成计划，再实际运行 asset-tag 插件（需要 python3）。

## 9. 文件与路径

| 路径 | 说明 |
| :--- | :--- |
| `/run/kiln/kilnd.sock` | 守护进程 socket（0660 root:kiln） |
| `/etc/kiln/vms/<名称>.toml` | 虚拟机配置 |
| `/usr/lib/kiln/plugins/<名称>/` | 已安装的计划插件（`plugin.toml`、入口程序、`assets/`） |
| `/var/lib/kiln/vms/<名称>/` | 每台虚拟机的 UEFI 变量文件、TPM 状态（计划里列出，M2 起创建） |
| `/run/kiln/vms/<名称>/` | 每台虚拟机的 QMP、VNC、swtpm socket（同上） |
| `~/.config/kiln/gateway-token` | 网关令牌（600） |
| `packaging/systemd/kilnd.socket` / `kilnd.service` | 系统单元，由 socket 激活 |
| `packaging/systemd/kiln-gateway.service` | 用户单元 |
| `packaging/sysusers.d/kiln.conf` | 创建 `kiln` 组和插件专用用户 `kiln-plugin` |

## 10. 验证

- **自动化测试 85 项**，M0 的 31 项之外新增：
  - 配置：解析、默认值、未知字段、逐字段校验、格式迁移、保留注释写入种子；
  - 宿主机探测：在假目录树上验证 CPU 拓扑、KVM、IOMMU、PCI、USB、固件描述文件的读取与覆盖规则；
  - 计划：Win11、最小 Linux 两份配置在本机宿主机快照上的计划快照，Win11 在小型 Intel 宿主机上的错误清单，与旧版 vm-studio 实际启动参数的对照，计划可重复性；
  - 插件规则：按差异标注来源、受保护参数、禁止的选项、`-set`、JSON 形式、资源路径越界、不可修改的计划部分、未知的宿主机改动种类；
  - 插件运行：清单校验、文件信任检查（可写、符号链接）、环境变量、断网（只剩回环接口）、失败与超时、输出超限、残留子进程被清理、资源路径规范化（`..`、符号链接）；
  - 仓库内插件：`plugins/` 下每个插件的全部测试用例，以及安装后按 kilnd 的方式运行；
  - 示例插件：Rust 版由自己的测试运行，Go 版在测试中现场构建，jq 版直接运行，三者结果一致；CI 中设置 `KILN_REQUIRE_EXAMPLES=1`，缺少 python3、jq 或 go 时失败而不是跳过；不确定的插件会被测试识别；`docs/PLUGINS.md` 附录里的代码与仓库文件逐字一致；
  - 守护进程：真实 socket 上的配置保存、校验失败 422、计划与预览、宿主机信息。
- **M0 已有的测试 31 项**：
  - 调用者校验规则；
  - 真实 Unix socket 上的健康 / 版本 / 身份查询、403 和 404；
  - socket 文件替换规则与权限；
  - 令牌文件的创建、权限与轮换；
  - 会话过期与数量上限；
  - Host / Origin 规则；
  - 网关对接真实 kilnd 的完整登录与转发流程；
  - OpenAPI 一致性。
- **M1 手工验证**（CachyOS，Rust 1.100）：
  - 以普通用户运行 kilnd，`kiln vm apply` 保存 Win11 配置（自动加种子），`kiln plan win11` 输出的计划与快照一致；
  - 两份临时配置（Windows：UEFI + 安全启动 + TPM + Hyper-V + NVMe + 光驱 + 绑核；Linux：BIOS + virtio）生成的完整参数交给 QEMU 11.1.4 和 qemu-next 启动，均无报错和警告，停在暂停状态；通过 QMP 能查到 vCPU 线程 ID、各 PCIe 端口和 TPM。
- **M0 手工验证**（CachyOS，Rust 1.100）：
  - 用 `systemd-socket-activate` 启动 kilnd，命令行能连通；
  - 网关真实进程下的登录链接、401 / 403、Cookie 与 Bearer 访问、安全响应头，都和预期一致。

## 11. 尚未实现

- 启动、停止虚拟机（M2）；
- 执行计划里的宿主机改动与回滚（M3）；
- 含 PCI 直通的计划尚未在真实 QEMU 中验证，需要 root，M3 验收；
- Svelte 前端（目前只有网关自带的临时页面）；
- 许可证尚未确定。
