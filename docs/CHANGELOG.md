# Kiln 更新日志

每个版本记录相对上一版本的变化，按「新增 / 修改 / 删除 / 修复」分类。版本号规则：小更新递增末位（0.0.1 → 0.0.2），大更新递增中间位（→ 0.1.0）。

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
