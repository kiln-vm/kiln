# Kiln 项目说明

本文档只记录 Kiln **当前已经实现并验证过**的事实。计划中的内容见 [ROADMAP.md](ROADMAP.md)，版本变化见 [CHANGELOG.md](CHANGELOG.md)。

当前版本：**v0.0.2**（里程碑 M0：骨架）

---

## 1. 定位

| 项 | 内容 |
| :--- | :--- |
| 是什么 | 面向工控与工作站场景的 Linux KVM/VFIO 虚拟机管理平台，vm-studio 的重写版 |
| 执行引擎 | [qemu-next](https://github.com/Renolis-Lyle/qemu-next)，通过 QMP 直接驱动，不使用 libvirt |
| 当前能力 | 守护进程、Web 网关、命令行三者已打通，包含认证与 API 描述；**尚不能创建或启动虚拟机** |

## 2. 技术栈

| 层 | 选型 |
| :--- | :--- |
| 语言 | Rust 2024 edition，最低版本 1.88 |
| 异步与 HTTP | tokio、axum 0.8、hyper 1 |
| API 描述 | utoipa 6，生成 OpenAPI 3.1（`api/openapi.json`） |
| 系统调用 | nix（用户组、chown、fcntl） |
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
| `crates/kiln-api` | 库 | — | 三方共用的数据类型 |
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
- 子命令：`status`（健康状态 + 版本 + 调用者身份）、`version`、`whoami`。
- 通用参数：`--socket`（或环境变量 `KILN_SOCKET`）、`--json`。
- 连接失败时给出原因提示：socket 不存在、没有权限（需要加入 `kiln` 组）、socket 已失效。

## 7. API（kilnd，经网关时前缀为 `/api`）

| 方法与路径 | 返回 |
| :--- | :--- |
| `GET /v1/health` | `{"status":"ok"}` |
| `GET /v1/version` | `{"name":"kilnd","version":…,"api_version":"v1"}` |
| `GET /v1/whoami` | `{"uid","gid","pid","authorized_by"}`，其中 `authorized_by` 取 `root` / `daemon_user` / `allowed_user` / `group` |
| 其他路径 | 404 `{"code":"not_found","message":…}` |

所有错误的格式都是 `{"code","message"}`。`api/openapi.json` 由 `cargo xtask codegen` 从代码生成；它与代码不一致时，测试和 CI 都会失败。

## 8. 文件与路径

| 路径 | 说明 |
| :--- | :--- |
| `/run/kiln/kilnd.sock` | 守护进程 socket（0660 root:kiln） |
| `~/.config/kiln/gateway-token` | 网关令牌（600） |
| `packaging/systemd/kilnd.socket` / `kilnd.service` | 系统单元，由 socket 激活 |
| `packaging/systemd/kiln-gateway.service` | 用户单元 |
| `packaging/sysusers.d/kiln.conf` | 创建 `kiln` 组 |

## 9. 验证

- **自动化测试 31 项**：
  - 调用者校验规则；
  - 真实 Unix socket 上的健康 / 版本 / 身份查询、403 和 404；
  - socket 文件替换规则与权限；
  - 令牌文件的创建、权限与轮换；
  - 会话过期与数量上限；
  - Host / Origin 规则；
  - 网关对接真实 kilnd 的完整登录与转发流程；
  - OpenAPI 一致性。
- **手工验证**（CachyOS，Rust 1.100）：
  - 用 `systemd-socket-activate` 启动 kilnd，命令行能连通；
  - 网关真实进程下的登录链接、401 / 403、Cookie 与 Bearer 访问、安全响应头，都和预期一致。

## 10. 尚未实现

- 虚拟机配置、启动、停止，以及一切对宿主机的改动；
- Svelte 前端（目前只有网关自带的临时页面）；
- 许可证尚未确定。
