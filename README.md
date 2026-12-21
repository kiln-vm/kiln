# Kiln

Kiln 是 vm-studio 的重写版：一个面向工控与工作站场景的 Linux KVM/VFIO 虚拟机管理平台。它不依赖 libvirt，直接驱动 [qemu-next](https://github.com/Renolis-Lyle/qemu-next)。

> 当前版本 **v0.8.1**（后端重构，开机自启待验收；M4 网页前端进行中）：可以启动、关机、暂停、接管虚拟机，热插拔 USB，运行中调整绑核和调优；启动时执行直通、隔离、中断迁移、调频等宿主机改动，停止时还原。M3 已在本机直通 RTX 4060 验收。网页（M4）已能登录、查看宿主机和虚拟机、操作电源、运行中调整、插拔 USB、编辑配置（含历史和恢复）、新建和删除虚拟机（可顺便建 qcow2 磁盘）、改宿主机设置、看宿主机和虚拟机的监控、看远程画面（默认只看）、拖动 vCPU 改绑核、关机时拍快照和回滚，有深色主题；还能在启动前确认并直接改 QEMU 命令。M5：QEMU 以专用用户 `kiln-qemu` 运行并开 seccomp 沙箱，kilnd 在 systemd 沙箱里运行，有审计日志和 `kiln bench`。v0.8.0 重构了后端：计划 v2 用资源描述 QEMU 要的宿主机上的东西，每台虚拟机有自己的 ID 并按 ID 存储，kilnd 接管时读不懂的降级管理、管不了的失联并保留一切，记下每次运行怎么结束的和它的日志，能开机自启、崩溃后按规则重启。M4 还剩路径选择和用 Win11 验收。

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
├── kiln-plan/      # 计划引擎（纯函数）、插件协议与检查规则
├── kiln-plugin/    # 插件的清单、信任检查、沙箱运行、安装与测试
├── kiln-qmp/       # 异步 QMP 客户端（M2）
├── kiln-exec/      # 宿主机改动的执行与回滚（M3）
├── kiln-client/    # Unix socket 上的 HTTP 客户端
├── kilnd/          # 守护进程
├── kiln-gateway/   # Web 网关（含 builtin/ 临时页面）
├── kiln-cli/       # 命令行，可执行文件名为 `kiln`
└── xtask/          # 项目任务：`cargo xtask codegen`
plugins/            # 仓库内的插件（asset-tag）与 examples/（Rust、Go、jq 最小插件），测试用例随 cargo test 运行
api/                # 由代码生成：openapi.json（API 描述）、plugin-*.schema.json（插件协议）；docs/plugin-examples/ 的输入输出示例也由 codegen 生成
packaging/          # systemd 单元与 sysusers 配置
docs/               # 项目说明、更新日志、项目规划、架构、配置参考、插件开发说明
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

只有自己用这台电脑时，可以加 `--no-login` 省掉登录（只能监听本机地址，这台电脑上的任何程序都能通过它管理虚拟机）。

以普通用户运行的 `kilnd` 只接受同一用户的连接，适合开发；需要 root 的功能（后续里程碑）在这种模式下不可用。

## 安装（systemd）

```bash
sudo install -Dm644 packaging/sysusers.d/kiln.conf /usr/lib/sysusers.d/kiln.conf && sudo systemd-sysusers
```

```bash
sudo usermod -aG kiln "$USER"
```

```bash
sudo install -Dm644 packaging/systemd/kilnd.{socket,service} -t /usr/lib/systemd/system/ && sudo systemctl enable --now kilnd.service
```

```bash
install -Dm644 packaging/systemd/kiln-gateway.service -t ~/.config/systemd/user/ && systemctl --user enable --now kiln-gateway
```

加入 `kiln` 组后需要重新登录才生效。`kilnd` 由 socket 激活：第一次有人连接时才启动。

## 检查

```bash
cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```

插件示例的测试需要 `python3`、`jq` 和 `go`。本机缺少 jq 或 go 时，对应的示例会被跳过；CI 里设置了 `KILN_REQUIRE_EXAMPLES=1`，缺少任何一个都会失败。`cargo xtask codegen` 会实际运行 asset-tag 插件来生成文档示例，所以也需要 `python3`。

修改了守护进程 API 或计划格式后，重新生成 `api/` 下的文件（否则测试和 CI 都会失败）：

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
| [docs/CONFIG.md](docs/CONFIG.md) | 虚拟机配置参考：全部字段、默认值 |
| [docs/HOST_TSC.md](docs/HOST_TSC.md) | 宿主机 TSC 不同步：确认、用 tscsync 修复（Kiln 只检测和提示）、这台电脑的修复记录 |
| [docs/PLUGINS.md](docs/PLUGINS.md) | 插件开发规范：协议与完整接口示例、计划格式、隔离、资源文件、限制与如何修改、操作配方、Python / Rust / Go / jq 示例、开发流程、约定、常见错误 |
