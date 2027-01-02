# Kiln 文档导航

[返回仓库首页](../README.zh-CN.md) · [当前进度](ROADMAP.md) · [更新日志](CHANGELOG.md)

首次使用从 [README 的本地运行示例](../README.zh-CN.md#开发运行无需-root)开始。查当前行为读[项目规范](PROJECT_SPEC.md)，确认某个版本是否包含一项改动查[更新日志](CHANGELOG.md)。

## 配置与使用

| 我想做什么 | 从这里开始 |
| :--- | :--- |
| 安装系统服务、设置按需激活 | [systemd 安装](../README.zh-CN.md#安装systemd) · [访问权限](ARCHITECTURE.md#1-进程与信任边界已实现) |
| 编写虚拟机配置、选择 QEMU | [完整示例](CONFIG.md#完整示例) · [宿主机配置](CONFIG.md#宿主机配置hosttoml) |
| 设置绑核、调整运行中的虚拟机 | [CPU 分配](CONFIG.md#cpupin) · [运行中调整](CONFIG.md#运行中调整) |
| 偶尔带几条额外的 QEMU 参数启动 | [带参数启动](CONFIG.md#带参数启动参数组) |
| 启动虚拟机时自动切换显卡，不注销桌面 | [显卡切换](GPU_HANDOFF.md) · [自己写服务](CONFIG.md#lifecycle) |
| 设置自启、排查崩溃重启 | [lifecycle 配置](CONFIG.md#lifecycle) · [期望状态与退出原因](PROJECT_SPEC.md#生命周期) |
| 看客户机的电脑型号和序列号、换一整套、换回以前的 | [身份](CONFIG.md#身份) |
| 理解 ID、迁移和同名重建 | [虚拟机 ID](CONFIG.md#虚拟机-id) · [存储与迁移](PROJECT_SPEC.md#存储与迁移) |
| 使用命令行或直接调用 API | [命令行](PROJECT_SPEC.md#6-kiln命令行) · [接口分组](PROJECT_SPEC.md#7-api) · [OpenAPI](../api/openapi.json) |

## 排查问题

| 现象 | 先看什么 |
| :--- | :--- |
| 显示 `lost`，QEMU 还在 | [接管与失联](PROJECT_SPEC.md#接管与失联)。核对进程身份、QMP 重试和资源保留规则 |
| 显卡没有切给虚拟机，或没有还给桌面 | [没成功时](GPU_HANDOFF.md#3-没成功时) |
| USB 插回后没有恢复 | [设备匹配与回插](CONFIG.md#usb-设备) · [事件监听与重试](PROJECT_SPEC.md#usb-热插拔) |
| 虚拟机启动失败或意外停止 | [进程日志接口](PROJECT_SPEC.md#运行与设备) · [事件日志](PROJECT_SPEC.md#日志) · [文件位置](PROJECT_SPEC.md#9-文件与路径) |
| 宿主机时钟源异常 | [TSC 问题确认](HOST_TSC.md#2-确认是不是这个问题) · [时钟配置](CONFIG.md#clock) |
| 插件结果被拒绝 | [选项与资源限制](PLUGINS.md#12-插件限制与如何修改) · [常见错误](PLUGINS.md#18-常见错误与排查) |

## 开发与维护

- [架构](ARCHITECTURE.md)解释进程边界、crate 依赖和启动数据流。[验证说明](PROJECT_SPEC.md#10-验证)列出测试条件和可选的真实客户机测试。
- [插件开发](PLUGINS.md)包含快速开始、协议 v2、隔离、测试和完整源码。对照生成的[输入](plugin-examples/input.json)与[输出](plugin-examples/output.json)检查插件行为。
- [路线图](ROADMAP.md)记录当前状态和待验收项。[重构记录](REDESIGN.md)解释原设计、实现差异和取舍。[里程碑记录](MILESTONES.md)保留当时的测试环境和历史决策。

维护时把现行行为写进项目规范，配置和插件细节分别放入对应参考页。版本差异写进更新日志，计划与当前进度写进路线图。API、插件 Schema 和示例 JSON 由 `cargo xtask codegen` 同步生成。
