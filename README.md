# Kiln

Kiln 是面向工控和工作站的 Linux KVM/VFIO 虚拟机管理平台。它通过 QMP 直接管理 QEMU，支持启动前预览、CPU 绑核、设备直通、宿主机调优和退出后的资源还原。它是 vm-studio 的重写版，不依赖 libvirt。

**[文档导航](docs/INDEX.md)** · [配置参考](docs/CONFIG.md) · [接口与行为](docs/PROJECT_SPEC.md) · [项目进度](docs/ROADMAP.md) · [更新日志](docs/CHANGELOG.md)

最近发布的版本为 **v0.9.0**。Win11 随宿主机开机自启仍待真机验收。

## 组成

| 程序 | 运行身份 | 作用 |
| :--- | :--- | :--- |
| `kilnd` | 系统服务默认用 root | 管理配置、虚拟机和宿主机资源，通过 Unix socket 提供 API |
| `kiln` | 普通用户 | 直接连接 kilnd，查看状态、预览计划和管理虚拟机 |
| `kiln-gateway` | 普通用户 | 提供网页和登录会话，把 `/api/*` 请求转发给 kilnd |

## 开发运行（无需 root）

在 Linux 上准备 Rust 1.88 或更新版。需要完整网页时，先用 Node.js 22.12 或更新版构建前端。网关在编译时嵌入 `web/dist`，没有构建产物时会显示临时页面。

```bash
(cd web && IBM_TELEMETRY_DISABLED=true npm ci --ignore-scripts && npm run build)
cargo build --locked -p kilnd -p kiln-cli -p kiln-gateway
```

在第一个终端启动测试守护进程。使用独立的配置、状态、运行和审计目录，避免接管系统服务的虚拟机。

```bash
dev_dir=$(mktemp -d /tmp/kiln-dev.XXXXXXXX)
echo "$dev_dir/kilnd.sock"
./target/debug/kilnd --socket "$dev_dir/kilnd.sock" --socket-mode 600 \
  --config-dir "$dev_dir/etc" --state-dir "$dev_dir/state" \
  --run-dir "$dev_dir/run" --audit-log "$dev_dir/audit.log" \
  --plugins-dir "$dev_dir/plugins"
```

在第二个终端把 `KILN_SOCKET` 换成上面打印的路径，然后查询状态、保存示例配置并预览计划。这个示例只验证配置和计划，使用无磁盘的 BIOS 虚拟机，无需下载系统镜像。

```bash
export KILN_SOCKET=/tmp/kiln-dev.XXXXXXXX/kilnd.sock
./target/debug/kiln status
demo=$(mktemp /tmp/kiln-demo.XXXXXXXX.toml)
cat > "$demo" <<'TOML'
schema = 2
name = "demo"

[guest]
os = "linux"

[cpu]
cores = 1
pin = "none"

[memory]
size = "128M"

[firmware]
type = "bios"

[display]
type = "none"
TOML
./target/debug/kiln vm apply "$demo"
./target/debug/kiln plan demo
```

在具备 KVM 的测试机上，预期看到 `stored demo` 和 `plan for demo: ok`。这一步没有启动客户机。实际安装系统需要按[配置示例](docs/CONFIG.md#完整示例)添加磁盘和安装介质。

要试用网页，在第二个终端运行 `./target/debug/kiln-gateway`，再从另一个终端运行 `./target/debug/kiln-gateway login-url` 获取登录链接。默认监听 `127.0.0.1:8730`。开发环境下，涉及特权的宿主机改动不可用。

## 安装（systemd）

下面适用于从源码首次安装的系统。运行虚拟机需要 QEMU、KVM 和对应设备权限。依赖和 Arch Linux 打包方式见 [PKGBUILD](packaging/arch/PKGBUILD)。已安装发行包时，跳过编译和文件复制。

先构建网页和三个程序，再安装二进制文件、系统账户及服务单元。

```bash
(cd web && IBM_TELEMETRY_DISABLED=true npm ci --ignore-scripts && npm run build)
cargo build --release --locked -p kilnd -p kiln-cli -p kiln-gateway
sudo install -Dm755 -t /usr/bin target/release/kilnd target/release/kiln target/release/kiln-gateway
sudo install -Dm644 packaging/sysusers.d/kiln.conf /usr/lib/sysusers.d/kiln.conf
sudo systemd-sysusers /usr/lib/sysusers.d/kiln.conf
sudo install -Dm644 -t /usr/lib/systemd/system packaging/systemd/kilnd.socket packaging/systemd/kilnd.service
sudo install -Dm644 -t /usr/lib/systemd/user packaging/systemd/kiln-gateway.service
sudo systemctl daemon-reload
```

**只把可信管理员加入 `kiln` 组。** 该组可控制宿主机上的磁盘、设备和虚拟机。添加当前用户后，重新登录让组权限生效。

```bash
sudo usermod -aG kiln "$USER"
```

选择一种启动方式。

| 用途 | 命令 |
| :--- | :--- |
| 开机时启动 kilnd，并处理虚拟机的 [autostart](docs/CONFIG.md#lifecycle) | `sudo systemctl enable --now kilnd.service` |
| 仅按需激活，首次连接时启动 kilnd | 在未启用 `kilnd.service` 的系统上运行 `sudo systemctl enable --now kilnd.socket` |

登录后用 `kiln status` 检查连接。需要网页时，执行以下命令启动当前用户的网关。

```bash
systemctl --user daemon-reload
systemctl --user enable --now kiln-gateway.service
kiln-gateway login-url
```

## 检查

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo xtask codegen --check
(cd web && npm run check && npm run check:openapi && npm test && npm run build)
```

修改 API、计划格式或插件接口后，用 `cargo xtask codegen` 同步生成文件。测试依赖、可选的真实客户机测试和快照更新见 [验证说明](docs/PROJECT_SPEC.md#10-验证)。

## 文档

从[文档导航](docs/INDEX.md)按任务查找。开发者可以先读[架构](docs/ARCHITECTURE.md)，插件作者从[插件快速开始](docs/PLUGINS.md#2-快速开始)入手。
