# Kiln 项目规划

本文档记录 Kiln 的设计原则、里程碑与待决事项。已经实现的内容以 [PROJECT_SPEC.md](PROJECT_SPEC.md) 为准，系统设计见 [ARCHITECTURE.md](ARCHITECTURE.md)。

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
- **扩展点**：生成的计划可以交给隔离的独立进程插件处理（整份计划进、整份计划出），kilnd 比对差异、逐项标注来源，并按默认安全规则检查。插件开发说明见 [PLUGINS.md](PLUGINS.md)。Kiln 本身不内置隐藏虚拟化特征的功能。
- **前后端契约**：前端 TypeScript 类型由 `api/openapi.json` 生成（`cargo xtask codegen`）。

## 2. 里程碑

| 里程碑 | 状态 | 内容 | 验收标准 |
| :--- | :--- | :--- | :--- |
| **M0 骨架** | ✅ v0.0.1 | 守护进程 / 网关 / 命令行、socket 与令牌认证、OpenAPI、CI；依赖统一管理、xtask、格式规范 | — |
| **M1 配置与计划引擎（纯计算）** | ✅ v0.1.0 | TOML 配置结构、字段级校验、版本迁移；只读宿主机探测；计划引擎；硬件身份随机生成（配置里存种子）；计划插件扩展点；`kiln plan <vm>` | 多组配置的快照测试；输出与现有 Win11 虚拟机的实际参数基本一致 |
| **M2 QEMU 生命周期与 QMP** | 计划中 | 异步 QMP；用 `pre_exec` 启动；`-S` 暂停启动并取得 vCPU 线程 ID；swtpm 与 OVMF；状态机；电源操作；USB 热插拔；kilnd 重启后接管；SSE 事件推送 | Linux 虚拟机能完整开关机；kilnd 被杀后重启能接管 |
| **M3 宿主机改动执行与回滚** | 计划中 | VFIO 绑定；cgroup（通过 zbus 调 systemd scope）；中断迁移；调频；`halt_poll_ns`；拒绝高危设备直通；回滚日志放在 `/var/lib/kiln/journal/`，各种退出路径都按倒序还原；多台虚拟机的冲突检测；绑核与优先级 | 直通 RTX 4060 的 Win11 能开机；故障注入测试证明能完全还原 |
| **M4 前端与远程画面** | 计划中 | Svelte 5，按设计稿实现；深浅色自适应；WebSocket 转发 + noVNC；实时监控；快照与配置历史 | 可以完全替代旧版 vm-studio |
| **M5 安全加固** | 计划中 | systemd 沙箱；seccomp；QEMU 以非 root 运行；审计日志；PKGBUILD | — |

## 3. 目标工程结构

按领域拆分 crate：`kiln-spec`、`kiln-hostinfo`、`kiln-plan` 已在 M1 建立，`kiln-plugin` 在 M1 之后的插件重做中建立，`kiln-qmp`（M2）和 `kiln-exec`（M3）待建，`kilnd` 只负责组装。crate 职责、依赖方向和启动数据流见 [ARCHITECTURE.md](ARCHITECTURE.md)。

**M1 验收结果**：
- **快照测试**：三组配置和宿主机组合的计划快照已固定。
- **与旧版对照**：Win11 计划与旧版 vm-studio 最后一次实际启动参数的对照测试通过。一致的部分：
  - 拓扑 16 vCPU，绑在 CCD0，其余线程放在 CCD1；
  - 内存预分配、固件、NVMe 与缓存模式、显卡直通的多功能布局、SSH 转发、TPM；
  - 宿主机隔离与中断迁移。

  有意不同的部分：
  - **新增 Hyper-V 优化**：旧版因为隐藏 hypervisor 位，实际没有启用 Hyper-V 优化，Kiln 启用了推荐的一组；
  - **不内置的部分**：隐藏虚拟化特征、仿冒厂商型号、伪装设备 ID、假电池 ACPI 表、USB 鼠标输入注入，Kiln 都不内置，需要时可以用插件实现。

**插件机制重做（v0.1.1）**：按确认的设计替换 v0.1.0 的插件协议。
- **协议**：插件交回整份计划，由 kilnd 比对差异、标注来源。
- **打包**：插件是带 `plugin.toml` 清单的目录，可以附带 `assets/` 资源文件。
- **隔离**：以专用用户运行，没有网络。
- **命令**：新增 `kiln plugin install` / `kiln plugin test`。
- **示例与测试**：示例插件 `plugins/asset-tag`，以及 Rust、Go、shell + jq 的最小插件 `plugins/examples/`，都随 CI 测试。
- **开发规范**：`docs/PLUGINS.md` 写成完整的插件开发规范，包括真实的输入输出示例、操作配方、开发流程、约定和常见错误。
- **协议 schema**：由代码生成。
- **真实 QEMU 验证**：生成的参数在 QEMU 11.1.4 和 qemu-next 上能正常启动到暂停状态。含 PCI 直通的计划需要 root，留到 M3 验收。

## 4. 前端设计

- 第一版设计稿已完成三屏（宿主机总览、单机工作台、启动计划预览），沿用 vm-studio 的单侧栏结构，重做细节；深浅色跟随系统，也可以手动切换。
- 设计稿暂停，等后端推进后再继续，在 M4 落地。

## 5. 暂不做

- 虚拟机内省（memflow）。
- Looking Glass：保留在路线上，延后。

## 6. 待决事项

- 项目许可证（vm-studio 使用 GPL-2.0-or-later）。确定后再加入 cargo-deny 的 `deny.toml`。
