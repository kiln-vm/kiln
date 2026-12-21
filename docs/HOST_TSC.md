# 宿主机 TSC 不同步：确认与修复

[文档导航](INDEX.md) · [确认问题](#2-确认是不是这个问题) · [处理步骤](#3-修复tscsync) · [时钟配置](CONFIG.md#clock)

Kiln 在宿主机检查（`kiln host --advice`、`GET /v1/host/advice`，提示代码 `bios.tsc_unstable`）和虚拟机计划的时钟说明（`clock.invtsc_off`、`clock.tsc_unstable`）里发现宿主机 TSC 不稳定时，会指向这份文档。

Kiln 只负责检测和提示，不安装、不下载任何修复工具，也不改启动配置。下面的修复都在 Kiln 之外，由你自己决定、自己执行。

---

## 1. 这是什么问题

TSC 是每个 CPU 核里的时间戳计数器，读取只要几纳秒。Linux 开机时会检查各核的 TSC 是否一致；不一致就判定 TSC 不稳定，改用 HPET 等慢得多的时钟源。

部分笔记本的 BIOS 有缺陷：开机时没把各核的 TSC 对齐，某个核（通常是 CPU 0）和其他核差出几秒。结果是：

- **宿主机**：时钟源退成 HPET，读时间变慢，功耗和发热也会上升；
- **虚拟机**：KVM 没有可靠的 TSC，就不能给客户机提供快速时钟（Windows 的 Hyper-V 参考 TSC 页、Linux 的 kvmclock 稳定模式）。客户机每次读时间都要退出到宿主机，CPU 密集、频繁读时间的负载（游戏、实时控制）会明显变慢。

这个问题不在客户机里，也不能靠虚拟机配置解决：

- `clock.source = "tsc"` 不行：客户机开机检查发现 TSC 不可靠时，会退回 ACPI 定时器，退出更多；
- 隐藏虚拟机身份让客户机直接读 TSC，Kiln 不做；而且宿主机 TSC 不稳定时，KVM 会在 vCPU 换核时重新调整 TSC，客户机仍可能时间跳变；
- 内核参数 `tsc=reliable` 只是跳过检查、强行信任 TSC，各核实际仍差几秒，不建议用。

---

## 2. 确认是不是这个问题

```bash
cat /sys/devices/system/clocksource/clocksource0/current_clocksource
```

```bash
journalctl -k -b | grep -iE "tsc|clocksource"
```

以下三条同时成立，就是这个问题：

- 当前时钟源是 `hpet` 或 `acpi_pm`，不是 `tsc`；
- 内核日志里有 `Measured … cycles TSC warp between CPUs, turning off TSC clock` 或 `Marking TSC unstable due to check_tsc_sync_source failed`；
- `/proc/cpuinfo` 的 flags 里有 `constant_tsc` 和 `nonstop_tsc`（CPU 本身支持恒定 TSC，只是开机时没对齐）。

先更新 BIOS，看厂商是否已经修好；没修好再看下一节。

---

## 3. 修复：tscsync

[tscsync](https://github.com/Zanasin/tscsync)（MIT 许可）是第三方开源的 UEFI 程序，由引导程序在 Linux 之前运行：

- 测量每个核的 TSC 和启动核（BSP）的差；
- 对齐模式下写各核的 TSC 寄存器（MSR 0x10），让它们一致，再用和内核同样的方法验证；
- 只改 CPU 寄存器，断电即失效，每次开机重做一次；不写 BIOS、闪存和 NVRAM；
- 大幅调整只往前调；往回调每次最多 100 万个周期，超过就放着不动；
- 开机时卡住会被检测到，下次开机自动跳过并停用；
- 支持的 CPU：AMD 17h、19h、1Ah 系列和 Hygon 18h；它的 `docs/HARDWARE.md` 列出了已验证的机型。

它改的是开机引导链，在 Kiln 的改动记录和回滚范围之外。安装前请自己读它的 README 和安装脚本。

### 3.1 安装

tscsync 的 `scripts/install.sh` 支持 GRUB、systemd-boot 和 rEFInd。用其他引导程序（如 Limine）时，可以装一个 0 秒等待的 systemd-boot，由它加载 tscsync，再转到原来的引导程序；原来的 UEFI 启动项保留，作为备用。

一定要分两步：

1. **测量模式**（`mode=measure`，默认）：只读不写。装好后**彻底关机再开机**，然后运行：

   ```bash
   tscsync-status
   ```

   看报告：各核相对 BSP 的偏移（offset）、谁快谁慢、有几个核不同步。
2. **对齐模式**：确认报告正常，再运行：

   ```bash
   sudo scripts/set-mode.sh sync
   ```

   重启后运行 `tscsync-status`。看到 `RESULT: all APs in sync`、`current clocksource : tsc`，就修好了。

### 3.2 出问题时

- 开机停在 tscsync 超过 30 秒：长按电源键强制关机再开，它会自动跳过并停用自己；
- 进不了系统：开机时打开 UEFI 启动菜单，选原来的启动项；
- 暂时关掉：`sudo scripts/set-mode.sh off`；
- 完全移除：`sudo scripts/uninstall.sh`，再删掉为它新增的引导程序和 UEFI 启动项。

### 3.3 修好之后

不用改虚拟机配置。`[clock]` 全部用 `auto`，Kiln 会重新检测宿主机：

- Windows 客户机：用 Hyper-V 参考时钟（`hv-time`），开 invtsc；
- 计划里不再有 `clock.invtsc_off` 和 `clock.tsc_unstable`；
- `kiln host --advice` 不再有 `bios.tsc_unstable`。

每次开机都要靠 tscsync 对齐。BIOS 更新后，或者想确认它是否还在起作用，再运行一次 `tscsync-status`。

---

## 4. 修复记录：Legion R9000P ARX8（2026-12-18）

Kiln M3 真机验收用的这台电脑上的完整过程。

**机器**：Lenovo Legion R9000P ARX8（82WM），Ryzen 9 7945HX（16 核 32 线程，两块 CCD），CachyOS（内核 7.3.8），引导程序 Limine 12.11.3，安全启动关闭。

**现象**

- 直通 RTX 4060 的 Win11 跑游戏只有约 100 帧；
- 打游戏时 KVM 每秒约 80 万次退出，几乎全是读时间；
- 宿主机时钟源是 `hpet`，内核日志 `Measured … cycles TSC warp between CPUs, turning off TSC clock`。

**排查**

1. 写了一个小程序，在两个核之间来回读 TSC，看有没有时间倒退：CPU 1–31 互相一致；CPU 0 和其他核差几秒，每次开机都不一样（测到过 2.2、3.5、8.3 秒）。
2. BIOS 从 LPCN59WW 更新到 LPCN65WW（2026-03-25），没有修好。
3. 试过 `clock.source = "tsc"`（invtsc 开、hv-time 关）：Windows 不信任 TSC，退回 ACPI 定时器（端口 0x608），每次读时间都退出到用户态 QEMU。退出变成每秒约 76 万次 I/O，帧率仍约 100。已撤回。
4. 结论：根源是 BIOS 开机时没对齐 CPU 0 的 TSC，只能在 Linux 启动前修。

**修复**

1. 审过 tscsync 2.2.4 的安装脚本、源码中写寄存器的部分和自动停用机制。
2. 引导程序是 Limine，tscsync 不直接支持，所以：
   - 在 ESP 上装 systemd-boot，0 秒等待，默认转到 `/EFI/limine/limine_x64.efi`；
   - 用 tscsync 的 `install.sh --loader systemd-boot --esp /boot --no-sign` 装成 systemd-boot 驱动，测量模式；
   - 新增 UEFI 启动项「CachyOS (tscsync)」并排在第一，原来的 Boot0000 保留作为备用。
3. 冷启动后测量：CPU 1–31 互相最多差 40 个周期；CPU 0（BSP）落后它们约 56 亿个周期（约 2.2 秒）。tscsync 判定 31 个核都不同步，时钟源仍是 `hpet`。
4. 切到对齐模式并重启：tscsync 把 BSP 往前调约 50.9 亿个周期，调完只差 1 个周期；31 个核全部通过验证，总共用时 0.6 秒。内核随后保留 TSC，时钟源是 `tsc`。
5. 用同一个小程序复测：CPU 0 和 1、2、16、31 之间没有任何时间倒退。

**结果**

Win11 用 Kiln 默认配置，没有加任何时钟方面的写法：

- 16 个 vCPU 绑在 CPU 0–15（一整块 CCD），QEMU 其他线程和宿主机放在 16–31；
- Hyper-V 参考时钟、invtsc、Hyper-V 定时器全部打开；
- 待机时每秒约 3.6 万次退出（修复前同样待机约 14 万次）；
- 打游戏时每秒约 4 万次退出（修复前约 80 万次）；
- 帧率从约 100 提高到 600 以上，同一台电脑上直接装的 Windows 都没跑到这么高。

**回滚方法**：运行 tscsync 的 `scripts/uninstall.sh`，删除「CachyOS (tscsync)」启动项，删掉 `/boot/EFI/systemd` 和为它写的 `loader.conf`、启动条目。
