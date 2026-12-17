# Kiln 更新日志

每个版本记录相对上一版本的变化，按「新增 / 修改 / 删除 / 修复」分类。版本号规则：小更新递增末位（0.0.1 → 0.0.2），大更新递增中间位（→ 0.1.0）。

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
