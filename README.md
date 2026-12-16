# Kiln

Kiln 是 vm-studio 的重写版：一个面向工控与工作站场景的 Linux KVM/VFIO 虚拟机管理平台。它不依赖 libvirt，直接驱动 [qemu-next](https://github.com/Renolis-Lyle/qemu-next)。

> 当前版本 **v0.1.0**（M1 配置与计划引擎）：可以保存虚拟机配置、探测宿主机、预览完整的启动计划；还不能真正启动虚拟机（M2）。

## 组成

| 组件 | 运行身份 | 作用 |
| :--- | :--- | :--- |
| `kilnd` | root | 守护进程。只监听 Unix socket（`/run/kiln/kilnd.sock`），按对端凭据（`SO_PEERCRED`）判断调用者 |
| `kiln-gateway` | 普通用户 | Web 网关。提供网页、令牌登录，并把 `/api/*` 转发给 `kilnd` |
| `kiln` | 普通用户 | 命令行，直接连 `kilnd` 的 socket（源码目录是 `crates/kiln-cli`，生成的可执行文件名为 `kiln`） |

```text
crates/
├── kiln-api/       # 网络上传输的数据类型（serde + OpenAPI schema）
├── kiln-spec/      # 虚拟机配置：TOML 结构、校验、版本迁移
├── kiln-hostinfo/  # 只读宿主机探测
├── kiln-plan/      # 计划引擎（纯函数）与插件协议
├── kiln-client/    # Unix socket 上的 HTTP 客户端
├── kilnd/          # 守护进程
├── kiln-gateway/   # Web 网关（含 builtin/ 临时页面）
├── kiln-cli/       # 命令行，可执行文件名为 `kiln`
└── xtask/          # 项目任务：`cargo xtask codegen`
api/openapi.json    # 由代码生成的 API 描述，前端 TS 类型从它生成
packaging/          # systemd 单元与 sysusers 配置
docs/               # 项目说明、更新日志、项目规划、架构、配置参考
```

## 开发运行（无需 root）

```bash
cargo build
```

```bash
./target/debug/kilnd --socket /tmp/kiln/kilnd.sock
```

```bash
./target/debug/kiln --socket /tmp/kiln/kilnd.sock status
```

```bash
./target/debug/kilnd --socket /tmp/kiln/kilnd.sock --config-dir /tmp/kiln/etc --state-dir /tmp/kiln/state --run-dir /tmp/kiln/run
```

开发时把配置、状态、运行目录都指到 `/tmp/kiln`，上面这条命令可以代替第一条 `kilnd`。

```bash
./target/debug/kiln --socket /tmp/kiln/kilnd.sock vm apply crates/kiln-plan/tests/fixtures/specs/win11.toml
```

```bash
./target/debug/kiln --socket /tmp/kiln/kilnd.sock plan win11
```

```bash
./target/debug/kiln-gateway --daemon-socket /tmp/kiln/kilnd.sock
```

```bash
./target/debug/kiln-gateway login-url
```

以普通用户运行的 `kilnd` 只接受同一用户的连接，适合开发；需要 root 的功能（后续里程碑）在这种模式下不可用。

## 安装（systemd）

```bash
sudo install -Dm644 packaging/sysusers.d/kiln.conf /usr/lib/sysusers.d/kiln.conf && sudo systemd-sysusers
```

```bash
sudo usermod -aG kiln "$USER"
```

```bash
sudo install -Dm644 packaging/systemd/kilnd.{socket,service} -t /usr/lib/systemd/system/ && sudo systemctl enable --now kilnd.socket
```

```bash
install -Dm644 packaging/systemd/kiln-gateway.service -t ~/.config/systemd/user/ && systemctl --user enable --now kiln-gateway
```

加入 `kiln` 组后需要重新登录才生效。`kilnd` 由 socket 激活：第一次有人连接时才启动。

## 检查

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

修改了守护进程 API 后，重新生成 `api/openapi.json`（否则测试和 CI 都会失败）：

```bash
cargo xtask codegen
```

计划引擎的输出用快照测试固定（`crates/kiln-plan/tests/snapshots/`）。有意修改了计划时，先确认差异，再接受新快照：

```bash
INSTA_UPDATE=always cargo test -p kiln-plan
```

依赖版本统一写在根目录 `Cargo.toml` 的 `[workspace.dependencies]` 里，各 crate 用 `xxx.workspace = true` 引用。格式规则见 `rustfmt.toml` 与 `.editorconfig`。

## 文档

| 文档 | 内容 |
| :--- | :--- |
| [docs/PROJECT_SPEC.md](docs/PROJECT_SPEC.md) | 项目说明：当前已实现的客观事实 |
| [docs/CHANGELOG.md](docs/CHANGELOG.md) | 更新日志：每个版本的变化 |
| [docs/ROADMAP.md](docs/ROADMAP.md) | 项目规划：设计原则、里程碑、待决事项 |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | 架构：进程与信任边界、crate 划分与依赖方向、启动数据流 |
| [docs/CONFIG.md](docs/CONFIG.md) | 虚拟机配置参考：全部字段、默认值、插件协议 |
