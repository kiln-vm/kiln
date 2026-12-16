# Kiln 项目规划

本文档记录 Kiln 的设计原则、里程碑、目标工程结构与待决事项。已经实现的内容以 [PROJECT_SPEC.md](PROJECT_SPEC.md) 为准。

---

## 1. 设计原则

- **不用 libvirt**：直接通过 QMP 驱动 qemu-next。
- **客户机零侵入**：所有功能只在宿主机侧完成，不在客户机里安装、下载任何东西。需要客户机配合的功能（SSH 终端、客户机代理、Looking Glass 等）一律可选、默认关闭。
- **权限分离**：只有 `kilnd` 是 root 且不联网；网关和命令行都是普通用户进程。
- **配置 → 计划 → 应用**：
  - 启动前由纯函数把虚拟机配置（TOML）算成执行计划，包括 QEMU 参数和每一项宿主机改动；
  - 计划可以预览，并用快照测试固定下来；
  - 应用时每一项宿主机改动都写入回滚日志，虚拟机退出、启动失败或守护进程重启后，按逆序自动还原。
- **硬件身份即隐私**：每台虚拟机的序列号、UUID、MAC、磁盘 ID 独立随机生成、互不重复，默认不克隆宿主机。
- **扩展点**：生成的计划可以交给独立进程的插件处理（JSON 进、JSON 出），插件做的修改在计划里逐项标注来源。Kiln 本身不内置隐藏虚拟化特征的功能。
- **前后端契约**：前端 TypeScript 类型由 `api/openapi.json` 生成（`cargo xtask codegen`）。

## 2. 里程碑

| 里程碑 | 状态 | 内容 | 验收标准 |
| :--- | :--- | :--- | :--- |
| **M0 骨架** | ✅ v0.0.1 | 守护进程 / 网关 / 命令行、socket 与令牌认证、OpenAPI、CI；依赖统一管理、xtask、格式规范 | — |
| **M1 配置与计划引擎（纯计算）** | 计划中 | TOML 配置结构、字段级校验、版本迁移；只读宿主机探测；计划引擎；硬件身份随机生成（配置里存种子）；计划插件扩展点；`kiln plan <vm>` | 多组配置的快照测试；输出与现有 Win11 虚拟机的实际参数基本一致 |
| **M2 QEMU 生命周期与 QMP** | 计划中 | 异步 QMP；用 `pre_exec` 启动；`-S` 暂停启动并取得 vCPU 线程 ID；swtpm 与 OVMF；状态机；电源操作；USB 热插拔；kilnd 重启后接管；SSE 事件推送 | Linux 虚拟机能完整开关机；kilnd 被杀后重启能接管 |
| **M3 宿主机改动执行与回滚** | 计划中 | VFIO 绑定；cgroup（通过 zbus 调 systemd scope）；中断迁移；调频；`halt_poll_ns`；拒绝高危设备直通；回滚日志放在 `/var/lib/kiln/journal/`，各种退出路径都按倒序还原；多台虚拟机的冲突检测；绑核与优先级 | 直通 RTX 4060 的 Win11 能开机；故障注入测试证明能完全还原 |
| **M4 前端与远程画面** | 计划中 | Svelte 5，按设计稿实现；深浅色自适应；WebSocket 转发 + noVNC；实时监控；快照与配置历史 | 可以完全替代旧版 vm-studio |
| **M5 安全加固** | 计划中 | systemd 沙箱；seccomp；QEMU 以非 root 运行；审计日志；PKGBUILD | — |

## 3. 目标工程结构

为避免 `kilnd` 变成一个大单体，从 M1 第一步开始按领域拆分 crate：

| crate | 职责 | 何时建立 |
| :--- | :--- | :--- |
| `kiln-spec` | TOML 配置结构、校验、版本迁移（纯数据） | M1 |
| `kiln-hostinfo` | 只读宿主机探测：CPU 拓扑 / CCD / CPPC、IOMMU、PCI / USB、KVM 能力 | M1 |
| `kiln-plan` | 计划引擎：配置 + 宿主机信息 → 计划。纯函数，不依赖 tokio，不需要 root，用快照测试 | M1 |
| `kiln-qmp` | QMP 客户端 | M2 |
| `kiln-exec` | 宿主机改动的执行与回滚日志 | M3 |
| `kilnd` | 只负责组装：API 路由、进程管理、调用以上 crate | 已有 |
| `kiln-api` / `kiln-client` / `kiln-gateway` / `kiln-cli` / `xtask` | 保持现有职责 | 已有 |

**依赖方向**（只能从左往右，禁止反向依赖）：

```text
kilnd ──▶ kiln-exec · kiln-qmp · kiln-plan · kiln-hostinfo · kiln-spec · kiln-api
kiln-plan ──▶ kiln-spec、kiln-hostinfo 的数据类型
```

**前端**：放在 `web/`（Svelte 5）。由 OpenAPI 生成的类型放在 `web/src/lib/api/`，由 `cargo xtask codegen` 一并生成；构建产物 `web/dist` 编译时嵌入网关。

## 4. 前端设计

- 第一版设计稿已完成三屏（宿主机总览、单机工作台、启动计划预览），沿用 vm-studio 的单侧栏结构，重做细节；深浅色跟随系统，也可以手动切换。
- 设计稿暂停，等后端推进后再继续，在 M4 落地。

## 5. 暂不做

- 虚拟机内省（memflow）。
- Looking Glass：保留在路线上，延后。

## 6. 待决事项

- 项目许可证（vm-studio 使用 GPL-2.0-or-later）。确定后再加入 cargo-deny 的 `deny.toml`。
