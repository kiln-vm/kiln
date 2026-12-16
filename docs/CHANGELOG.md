# Kiln 更新日志

每个版本记录相对上一版本的变化，按「新增 / 修改 / 删除 / 修复」分类。版本号规则：小更新递增末位（0.0.1 → 0.0.2），大更新递增中间位（→ 0.1.0）。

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
