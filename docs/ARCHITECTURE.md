# Kiln 架构

[文档导航](INDEX.md) · [现行规范](PROJECT_SPEC.md) · [进程与权限](#1-进程与信任边界已实现) · [依赖方向](#依赖方向) · [前后端契约](#4-前后端契约)

本文说明当前系统由哪些进程和模块组成，以及它们如何协作。重构前的问题和设计取舍见[重构记录](REDESIGN.md)，完成情况见[路线图](ROADMAP.md)。

---

## 1. 进程与信任边界（已实现）

```text
浏览器 ──HTTP 127.0.0.1:8730──▶ kiln-gateway（普通用户）
                                  │ ① Host 校验（防 DNS 重绑定）
                                  │ ② 令牌登录 → 会话 Cookie / Bearer
                                  │ ③ Origin 校验（防跨站请求伪造）
                                  │ ④ 去掉网关自己的凭据后转发 /api/*
                                  ▼
kiln（普通用户）──Unix socket──▶ kilnd（root）
               /run/kiln/kilnd.sock
               0660 root:kiln     │ ⑤ SO_PEERCRED + 附加组二次校验
                                  ▼
                       QEMU · sysfs · cgroup · /dev/vfio（M2 起）
```

- **唯一的特权进程**：只有 `kilnd` 以 root 运行，而且它不监听网络。
- **默认运行身份**。系统服务模式下，QEMU 和 swtpm 以专用用户 `kiln-qemu` 运行，并开着 QEMU 自带的 seccomp 沙箱。需要权限的事由 kilnd 替它做：打开磁盘文件、建 tap 后把打开的文件交给它，直通和 USB 设备只在运行期间交给它。运行身份和沙箱选项见[宿主机配置](CONFIG.md#宿主机配置hosttoml)。
- **kilnd 自己也被关在 systemd 沙箱里**：只留它用得到的能力，系统目录只读；这些限制也压在 QEMU 身上（子进程继承），所以不收紧到会影响虚拟机的程度（见 `packaging/systemd/kilnd.service` 的注释）。
- **有据可查**：每个会改东西的请求、每次远程画面连接、每个被拒绝的调用者，都以调用者的 uid（来自 socket）记进审计日志 `/var/log/kiln/audit.log` 和 journal。
- **网关和命令行都是普通调用者**：`kilnd` 只认内核报告的对端身份，不认请求内容里声称的身份。
- **两道权限关卡**：
  - 第一道是 socket 文件本身的权限和属组；
  - 第二道是每个连接的对端凭据检查。

  即使 socket 权限被改松，陌生用户也进不来。
- **网关不做授权**：它只负责「这个浏览器是不是这台机器的这个用户」，能做什么由 `kilnd` 决定。
- **能连上 kilnd 就等于 root**：配置里可以写任意磁盘路径、指定直通设备、追加受规则约束的 QEMU 参数。所以 `kiln` 组只给可以信任为管理员的用户。插件也一样，只有 root 才能安装。
- **插件是第三方代码，单独隔离**：以专用用户 `kiln-plugin` 运行、没有网络、拿不到特权，只能通过 stdout 交回一份计划。kilnd 按规则检查后才采用：控制通道受保护，文件路径只能指向插件自己的 `assets/`。详见 [PLUGINS.md](PLUGINS.md)。

## 2. crate 划分与依赖方向

### 已实现

| crate | 职责 | 引入于 |
| :--- | :--- | :--- |
| `kiln-api` | 网络上传输的数据类型（serde + OpenAPI schema）；配置、宿主机信息、计划的类型从下面三个 crate 引出 | M0 |
| `kiln-client` | Unix socket 上的 HTTP 客户端 | M0 |
| `kilnd` | 守护进程：socket、对端校验、API 路由、配置存储 | M0 |
| `kiln-gateway` | Web 网关 | M0 |
| `kiln-cli` | 命令行，可执行文件名为 `kiln` | M0 |
| `xtask` | 项目任务（`cargo xtask codegen`） | M0 |
| `kiln-spec` | TOML 配置结构、校验、版本迁移（纯数据） | M1 |
| `kiln-hostinfo` | 只读宿主机探测：CPU 拓扑 / L3 / 首选核、IOMMU、PCI / USB、KVM、固件描述文件 | M1 |
| `kiln-plan` | 计划引擎：配置 + 宿主机信息 → 计划；纯函数，不依赖 tokio，不需要 root，用快照测试；插件协议与插件结果的检查规则 | M1 |
| `kiln-plugin` | 插件的清单、文件信任检查、沙箱运行、资源路径规范化、安装、测试用例；kilnd 和 `kiln plugin` 命令共用 | v0.1.1 |
| `kiln-qmp` | 异步 QMP 客户端：按 ID 对应回复、事件流；一次只服务一个客户端，前一个离开后新的可以接管 | M2 |
| `kiln-exec` | 宿主机改动的执行与回滚日志：VFIO 绑定、调频、中断迁移、KVM 参数、systemd 单元的 `AllowedCPUs`、虚拟机的 scope、配置里的宿主机服务 | M3 |

`kilnd` 负责 API 路由、配置索引、启动编排、进程监督、存储迁移和生命周期策略。

### 依赖方向

只能从左往右依赖，禁止反向：

```text
kilnd ──▶ kiln-exec · kiln-qmp · kiln-plugin · kiln-plan · kiln-hostinfo · kiln-spec · kiln-api
kiln-plugin ──▶ kiln-plan（规则）· kiln-spec · kiln-hostinfo
kiln-plan ──▶ kiln-spec、kiln-hostinfo 的数据类型
kiln-exec ──▶ kiln-plan · kiln-spec · kiln-hostinfo
kiln-cli ──▶ kiln-plugin · kiln-plan · kiln-spec · kiln-hostinfo · kiln-api
kiln-gateway ──▶ kiln-api
kiln-api ──▶ kiln-spec · kiln-hostinfo · kiln-plan（只用数据类型）
kiln-gateway · kiln-cli ──▶ kiln-client ──▶ kiln-api
```

- `kiln-spec`、`kiln-hostinfo`、`kiln-plan` 不依赖 `kilnd`，也不依赖任何异步运行时。这样它们能在普通用户、无 root 的 CI 里完整测试。
- 网关和命令行只通过 `kiln-client` 访问守护进程，不直接依赖 `kilnd`（测试除外）。

## 3. 启动数据流：配置 → 计划 → 应用

```text
vms/<名字>.toml ──解析/校验/迁移──▶ VmSpec            (kiln-spec, M1 ✅)
宿主机 sysfs/proc ──只读探测──────▶ HostInfo          (kiln-hostinfo, M1 ✅)
VmSpec + HostInfo ──纯函数────────▶ Plan              (kiln-plan, M1 ✅)
                                     ├─ QEMU 参数
                                     ├─ 宿主机改动列表（每项带原值与还原方式）
                                     └─ 提醒
Plan ──可选插件（隔离的独立进程，整份计划进/出，按差异标注来源）──▶ Plan'  (kiln-plugin ✅)
Plan' ──逐项执行并写回滚日志──▶ 宿主机状态           (kiln-exec, M3)
      ──pre_exec 启动 QEMU（-S 暂停）──▶ 绑核 ──▶ QMP cont   (kiln-qmp, M2)
进程退出 / 启动失败且进程已结束 ──▶ 释放资源，按回滚日志还原
kilnd 重启 ──▶ 核对进程身份 ──▶ 接管，或失联并保留资源
```

- `kilnd::vms` 维护名称和 ID 的唯一索引。生命周期、退出事件、CPU 占用和虚拟机日志按 ID 关联，名称用于查询和显示。
- 手工启动、开机自启和崩溃重启共用 `kilnd::start`，按 ID 串行决定是否启动并更新期望状态。执行器按计划 v2 的资源表交付镜像、设备、文件和 socket。
- QMP 断开后，只要进程还在就保留资源。运行中断线与重启接管共用重连逻辑，详见 [项目规范 §4](PROJECT_SPEC.md#4-kilnd)。
- 计划是纯数据：可以在开机前完整预览（`kiln plan <vm>`、网页的「启动计划预览」），可以导出 JSON，也可以写成快照测试。
- QEMU 参数在计划里是结构化的：每个参数有唯一 ID 和来源（`kiln`、`config`、`plugin:<名称>`、`kiln+plugin:<名称>`），插件按 ID 修改；渲染成 argv 是最后一步。宿主机改动同样带 ID 和来源。
- 宿主机改动在计划里只是「要做什么」和「规划时看到的当前值」。真正执行时，`kiln-exec` 会再读一次当前值，写进回滚日志后才修改（M3）。
- 硬件身份的随机种子存在配置里，因此同一份配置永远生成同一套身份。

## 4. 前后端契约

- 守护进程的 API 用 utoipa 在代码里声明，`cargo xtask codegen` 生成 `api/openapi.json`（已实现）。
- 前端放在 `web/`（Svelte 5 + Vite 单页应用，TypeScript，npm 管理依赖）。`cargo xtask codegen` 由 OpenAPI 文档生成 `web/src/lib/api/types.ts`（xtask 里用 Rust 直接翻译，不需要 Node）；遇到不认识的 JSON Schema 写法会报错，而不是悄悄生成 `unknown`。
- 测试和 CI 都会检查生成文件是否和代码一致，API 改动不会悄悄偏离前端。
- 网关在编译时嵌入 `web/dist`，所以发布构建要先在 `web/` 里 `npm ci && npm run build`，再 `cargo build --release`；没有构建产物时使用网关自带的临时页面。前端不用 SvelteKit：它的静态输出带内联启动脚本，会被网关的 CSP（`script-src` 只允许 `self`）拦下；Vite 单页应用的脚本都在 `assets/` 下，文件名带哈希，网关按长期缓存返回。
- 开发：先运行 kilnd 和网关，再在 `web/` 里 `npm run dev`；开发服务器把 `/api`、`/auth` 转发给网关（默认 `127.0.0.1:8730`，`KILN_GATEWAY` 可改），并把 Origin 改成网关自己的，通过网关的来源检查。

## 5. 目录布局

```text
crates/        各 crate（见第 2 节）
api/           OpenAPI 与插件 v2 Schema（生成文件，纳入版本库）
plugins/       asset-tag 及多语言示例
web/           前端（M4）
packaging/     systemd 单元、sysusers 配置、显卡切换服务；arch/PKGBUILD
docs/          项目说明、更新日志、项目规划、架构
.cargo/        cargo xtask 别名
```
