# 不注销桌面，把显卡交给虚拟机

[文档导航](INDEX.md) · [设置](#2-设置) · [没成功时](#3-没成功时) · [自己写服务](CONFIG.md#lifecycle)

外接屏插在要直通的显卡上时，桌面一直占着它，虚拟机启动不了，只能先注销。Kiln 附带一个服务 `kiln-gpu-handoff.service`：启动虚拟机前让桌面放开显卡，虚拟机关机后再还给桌面，全程不用注销。

它随 Kiln 一起安装，默认不起作用。只有写进某台虚拟机的配置，启动那台虚拟机时才会运行。

---

## 1. 适用条件

- KDE Plasma，Wayland 会话；
- 要直通的是 NVIDIA 显卡，用 NVIDIA 官方驱动；
- 桌面由另一张显卡（一般是核显）画，而且那张显卡上有一块亮着的屏幕，比如笔记本自己的屏幕。

其他桌面和显卡没有做。可以照着自己写一个服务，写法见 [lifecycle](CONFIG.md#lifecycle)。

---

## 2. 设置

**第 1 步：让桌面只用核显画图。** 不做这一步，桌面会一直占着 NVIDIA 显卡。查核显的地址：

```bash
lspci | grep -Ei "vga|display|3d"
```

新建 `~/.config/systemd/user/plasma-kwin_wayland.service.d/kiln-gpu.conf`，把 `05\\:00.0` 换成核显的地址，冒号前的 `\\` 不能省：

```ini
[Service]
Environment=KWIN_DISABLE_VULKAN=1
Environment=__EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json
Environment="KWIN_RENDER_NODES=/dev/dri/by-path/pci-0000\\:05\\:00.0-render"
```

然后注销，再登录。

**第 2 步：试一次。** 外接屏会黑几秒再回来，中途按 Ctrl-C 也会还回来：

```bash
sudo kiln-gpu-handoff test
```

**第 3 步：写进虚拟机的配置。**

```toml
[lifecycle]
services = ["kiln-gpu-handoff.service"]
```

以后照常 `kiln vm start <名称>`：外接屏先变黑，再显示虚拟机的画面。虚拟机关机后，外接屏回到桌面。

要撤销，删掉第 1 步的文件，注销再登录。桌面进不去时，按 Ctrl+Alt+F3 登录后删除，再重启。

---

## 3. 没成功时

这个服务只是帮手。它没装、出错或不适合这台电脑时，Kiln 在事件日志里记一条警告，继续启动。能不能启动，由 Kiln 换驱动前自己看显卡决定：

- 显卡空着：照常启动；
- 显卡还被占着：不启动，写明是谁占着，以及这个服务为什么没成功。这时硬抢可能卡死桌面。

| 提示 | 怎么办 |
| :--- | :--- |
| 有其他程序在用显卡 | 关掉列出的程序。这个服务不会替你关 |
| 没有别的屏幕亮着 | 打开笔记本自己的屏幕 |
| 桌面还没设置成只用核显画图 | 做上面的第 1 步，注销再登录 |
| 有多张 NVIDIA 显卡 | 运行 `sudo systemctl edit kiln-gpu-handoff`，写 `[Service]` 和 `Environment=GPU=0000:01:00.0`（换成要直通的地址） |
| 外接屏没有自动恢复 | 拔插一次外接屏的线，不行就注销再登录 |
| 显卡没有回到 Linux | 重启电脑 |

完整记录：

```bash
journalctl -u kiln-gpu-handoff
```

---

## 4. 原理

1. 向显卡的每个设备节点发一个 `remove` 事件，KWin、Xwayland 和 systemd-logind 会以为显卡被拔掉，自己放手。
2. NVIDIA 的画图驱动在进程里用过一次，就不再放开 `/dev/nvidia*`，所以要第 1 步的三行设置，让 KWin 从一开始就不加载它。只关 Vulkan 不够。
3. 停掉 `nvidia-powerd`，再依次卸下 `nvidia_uvm`、`nvidia_drm`、`nvidia_modeset`、`nvidia`。之后由 Kiln 把显卡换到 `vfio-pci`。
4. 虚拟机停止、Kiln 还原全部改动之后，重新加载模块，KWin 自动接回外接屏。中途任何一步失败，也会走到这里。

代价：外接屏的画面由核显画好再搬过去，全屏视频、快速拖动窗口可能不如以前顺。笔记本自己的屏幕和虚拟机里的性能不受影响。

2026-12-29 在真机上验收过（Plasma 6.8.4、内核 7.3.8、NVIDIA 驱动 620.85.02）：Kiln 启动 Win11 时，桌面 1.5 秒放开显卡；在 Windows 里关机后，外接屏 7 秒回到桌面。连续多次来回切换还没有测。

参考：[KDE Bug 521814](https://bugs.kde.org/show_bug.cgi?id=521814)、[VFIO Dynamic Unbinding for KDE / KWin](https://www.whizanth.com/blog/dynamic-unbinding/)、[dynamic_unbind](https://github.com/ProgrammedInsanity/dynamic_unbind)。
