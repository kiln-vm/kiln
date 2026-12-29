//! `packaging/gpu-handoff/kiln-gpu-handoff` on a pretend PC: a `/sys` and
//! `/proc` of its own, stand-ins for the commands that change the system,
//! and a desktop that lets go of the card when it is told the card is gone.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../packaging/gpu-handoff/kiln-gpu-handoff"
);
const CARD: &str = "sys/bus/pci/devices/0000:01:00.0";
const SCREEN: &str = "drm/card0/card0-HDMI-A-1";
const KWIN: &str = "proc/1001/fd/20";

/// Stands in for every command that asks or changes the system, and logs
/// those that change it.
const COMMAND: &str = r#"#!/bin/bash
me=${0##*/} card=$PC/sys/bus/pci/devices/0000:01:00.0 module=$PC/sys/module/${1:-}
case "$me ${1:-}" in
  systemd-notify*) echo "${1#--status=}" > "$PC/said"; exit ;;
  systemctl\ is-system-running) cat "$PC/system"; exit ;;
  systemctl\ is-* | modinfo*) exit 0 ;;
esac
echo "$me $*" >> "$PC/log"
case "$me ${1:-}" in
  rmmod*)
    [ ! -e "$PC/stuck-$1" ] || exit 1
    rmdir "$module"
    [ "$1" != nvidia_drm ] || rm -r "$card/drm"
    [ "$1" != nvidia ] || rm "$card/driver" ;;
  modprobe*)
    mkdir -p "$module"
    [ "$1" != nvidia ] || ln -sfn ../../drivers/nvidia "$card/driver"
    [ "$1" != nvidia_drm ] || bash "$PC/nodes" ;;
esac
"#;

/// The card's device node and its connector appear.
const NODES: &str = r#"
card=$PC/sys/bus/pci/devices/0000:01:00.0/drm/card0
mkdir -p "$card/card0-HDMI-A-1"
echo connected > "$card/card0-HDMI-A-1/status"
echo disabled > "$card/card0-HDMI-A-1/enabled"
echo add > "$card/uevent"
"#;

struct Pc {
    dir: tempfile::TempDir,
    on: Arc<AtomicBool>,
    desktop: Option<std::thread::JoinHandle<()>>,
}

impl Pc {
    /// The desktop shows its picture on the laptop's own screen and on one
    /// at the NVIDIA card.
    fn new() -> Pc {
        let dir = tempfile::tempdir().unwrap();
        let on = Arc::new(AtomicBool::new(true));
        let mut pc = Pc {
            dir,
            on,
            desktop: None,
        };
        pc.put("system", "running");
        pc.put("nodes", NODES);
        pc.put("bin/command", COMMAND);
        let bin = pc.path("bin");
        fs::set_permissions(bin.join("command"), fs::Permissions::from_mode(0o755)).unwrap();
        for name in [
            "systemctl",
            "systemd-notify",
            "rmmod",
            "modprobe",
            "modinfo",
        ] {
            symlink("command", bin.join(name)).unwrap();
        }
        pc.put(&format!("{CARD}/vendor"), "0x10de");
        pc.put(&format!("{CARD}/class"), "0x030000");
        pc.link(&format!("{CARD}/driver"), "../../drivers/nvidia");
        pc.put(&format!("{CARD}/{SCREEN}/status"), "connected");
        pc.put(&format!("{CARD}/{SCREEN}/enabled"), "enabled");
        pc.put(&format!("{CARD}/drm/card0/uevent"), "");
        for module in ["nvidia", "nvidia_modeset", "nvidia_drm", "nvidia_uvm"] {
            fs::create_dir_all(pc.path(&format!("sys/module/{module}"))).unwrap();
        }
        let own = "sys/bus/pci/devices/0000:05:00.0";
        pc.put(&format!("{own}/vendor"), "0x1002");
        pc.put(&format!("{own}/class"), "0x030000");
        pc.put("sys/class/drm/card1-eDP-1/status", "connected");
        pc.put("sys/class/drm/card1-eDP-1/enabled", "enabled");
        pc.program(1001, "kwin_wayland", "/dev/dri/card0");
        pc.put("proc/1001/environ", "A=1\0KWIN_RENDER_NODES=/dev/dri/x\0");
        pc.desktop = Some(pc.desktop());
        pc
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    fn put(&self, rel: &str, text: &str) {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{text}\n")).unwrap();
    }

    fn link(&self, rel: &str, to: &str) {
        let _ = fs::remove_file(self.path(rel));
        symlink(to, self.path(rel)).unwrap();
    }

    /// A program that has `file` open.
    fn program(&self, pid: u32, name: &str, file: &str) {
        self.put(&format!("proc/{pid}/comm"), name);
        self.put(&format!("proc/{pid}/maps"), "");
        fs::create_dir_all(self.path(&format!("proc/{pid}/fd"))).unwrap();
        self.link(&format!("proc/{pid}/fd/20"), file);
    }

    /// What KWin does when the card's node says `remove` or `add`.
    fn desktop(&self) -> std::thread::JoinHandle<()> {
        let (on, root) = (self.on.clone(), self.dir.path().to_path_buf());
        std::thread::spawn(move || {
            let card = root.join(CARD);
            while on.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
                let node = card.join("drm/card0/uevent");
                let told = fs::read_to_string(&node).unwrap_or_default();
                if told.trim().is_empty() || root.join("deaf").exists() {
                    continue;
                }
                fs::write(node, "").unwrap();
                let _ = fs::remove_file(root.join(KWIN));
                let screen = card.join(SCREEN).join("enabled");
                if told.trim() == "add" {
                    fs::write(screen, "enabled\n").unwrap();
                    symlink("/dev/dri/card0", root.join(KWIN)).unwrap();
                } else {
                    fs::write(screen, "disabled\n").unwrap();
                }
            }
        })
    }

    /// Runs the script as the service does: whether it succeeded and what
    /// it told Kiln. `wait` is how long it gives the desktop.
    fn run(&self, what: &str, wait: &str) -> (bool, String) {
        let state = self.path("run");
        fs::create_dir_all(&state).unwrap();
        let _ = fs::remove_file(self.path("said"));
        let done = Command::new("bash")
            .args([SCRIPT, what])
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.path("bin").display()),
            )
            .env("PC", self.dir.path())
            .env("SYS", self.path("sys"))
            .env("PROC", self.path("proc"))
            .env("RUNTIME_DIRECTORY", &state)
            .env("NOTIFY_SOCKET", "stand-in")
            .envs([("LET_GO", wait), ("COME_BACK", wait)])
            .output()
            .unwrap();
        if what == "restore" {
            fs::remove_dir_all(state).unwrap();
        }
        let said = fs::read_to_string(self.path("said")).unwrap_or_default();
        (done.status.success(), said.trim().to_string())
    }

    /// The changes made since the last question.
    fn log(&self) -> Vec<String> {
        let text = fs::read_to_string(self.path("log")).unwrap_or_default();
        let _ = fs::remove_file(self.path("log"));
        text.lines().map(str::to_string).collect()
    }

    /// The desktop has the card and shows its picture there.
    fn in_use(&self) -> bool {
        let lit = fs::read_to_string(self.path(&format!("{CARD}/{SCREEN}/enabled")));
        self.path(&format!("{CARD}/driver")).is_symlink()
            && lit.is_ok_and(|l| l.trim() == "enabled")
            && self.path(KWIN).is_symlink()
    }
}

impl Drop for Pc {
    fn drop(&mut self) {
        self.on.store(false, Ordering::Relaxed);
        let _ = self.desktop.take().unwrap().join();
    }
}

fn no(why: &str) -> (bool, String) {
    (false, why.to_string())
}

fn yes(what: &str) -> (bool, String) {
    (true, what.to_string())
}

#[test]
fn the_desktop_hands_the_card_over_and_gets_it_back() {
    assert!(Path::new(SCRIPT).exists());
    let pc = Pc::new();
    for _ in 0..2 {
        assert_eq!(pc.run("release", "30"), yes("显卡已空出来"));
        assert_eq!(
            pc.log(),
            [
                "systemctl stop nvidia-powerd",
                "rmmod nvidia_uvm",
                "rmmod nvidia_drm",
                "rmmod nvidia_modeset",
                "rmmod nvidia"
            ]
        );
        assert!(!pc.path(&format!("{CARD}/driver")).is_symlink());

        assert_eq!(pc.run("restore", "30"), yes("显卡已还给 Linux"));
        assert_eq!(
            pc.log(),
            [
                "modprobe nvidia",
                "modprobe nvidia_modeset",
                "modprobe nvidia_drm",
                "modprobe nvidia_uvm",
                "systemctl reset-failed nvidia-powerd",
                "systemctl start nvidia-powerd"
            ]
        );
        assert!(pc.in_use());
    }
}

/// What is in the way is told, and nothing is touched.
#[test]
fn it_refuses_before_it_begins() {
    type Case = (fn(&Pc), &'static str);
    let cases: [Case; 6] = [
        (
            |pc| pc.program(1005, "blender", "/dev/nvidia0"),
            "有其他程序在用显卡，先关掉它们：blender",
        ),
        (
            |pc| pc.put("sys/class/drm/card1-eDP-1/enabled", "disabled"),
            "没有别的屏幕亮着，放开显卡后就看不到画面了，先打开笔记本屏幕",
        ),
        (
            |pc| pc.put("proc/1001/environ", "A=1\0"),
            "桌面还没设置成只用核显画图，设置方法见 Kiln 的 docs/GPU_HANDOFF.md",
        ),
        (
            |pc| pc.link(&format!("{CARD}/driver"), "../../drivers/nouveau"),
            "显卡 0000:01:00.0 现在由 nouveau 使用",
        ),
        (
            |pc| pc.put(&format!("{CARD}/vendor"), "0x8086"),
            "没有找到 NVIDIA 显卡",
        ),
        (
            |pc| {
                let second = "sys/bus/pci/devices/0000:09:00.0";
                pc.put(&format!("{second}/vendor"), "0x10de");
                pc.put(&format!("{second}/class"), "0x030200");
            },
            "有多张 NVIDIA 显卡（0000:01:00.0 0000:09:00.0），先写明用哪张：\
             sudo systemctl edit kiln-gpu-handoff，写 [Service] 和 Environment=GPU=<地址>",
        ),
    ];
    for (change, why) in cases {
        let pc = Pc::new();
        change(&pc);
        assert_eq!(pc.run("release", "30"), no(why));
        assert!(pc.run("restore", "30").0, "{why}");
        assert_eq!(pc.log(), Vec::<String>::new(), "{why}");
        assert!(pc.in_use(), "{why}");
    }
}

/// The desktop gets the card back, and the first reason stays the answer.
#[test]
fn a_failure_half_way_is_undone() {
    let pc = Pc::new();
    pc.put("stuck-nvidia_modeset", "");
    let why = "没有程序占着显卡，但驱动模块 nvidia_modeset 卸不下来";
    assert_eq!(pc.run("release", "30"), no(why));
    assert!(!pc.in_use());
    assert_eq!(pc.run("restore", "30"), yes(why));
    assert!(pc.in_use());

    let pc = Pc::new();
    pc.put("deaf", "");
    let why = "等了 1 秒，还有程序没放开显卡：kwin_wayland";
    assert_eq!(pc.run("release", "1"), no(why));
    assert_eq!(pc.run("restore", "1"), yes(why));
    assert!(pc.log().iter().all(|l| !l.starts_with("rmmod")));
}

#[test]
fn what_it_gives_back() {
    // A card that was free already goes to Linux, too.
    let pc = Pc::new();
    pc.run("release", "30");
    assert!(pc.run("restore", "30").0);
    fs::remove_file(pc.path(&format!("{CARD}/driver"))).unwrap();
    fs::remove_dir_all(pc.path(&format!("{CARD}/drm"))).unwrap();
    pc.log();
    assert_eq!(pc.run("release", "30"), yes("显卡空着，不用放开"));
    assert_eq!(pc.log(), Vec::<String>::new());
    fs::remove_dir(pc.path("sys/module/nvidia_drm")).unwrap();
    assert_eq!(pc.run("restore", "30"), yes("显卡已还给 Linux"));
    assert!(pc.in_use());

    // The desktop does not take it again.
    pc.run("release", "30");
    pc.put("deaf", "");
    let why = "外接屏没有自动恢复。先拔插一次 HDMI 线，不行就注销再登录";
    assert_eq!(pc.run("restore", "1"), no(why));

    // The VM still has it; the PC is about to be off anyway.
    let pc = Pc::new();
    pc.run("release", "30");
    pc.log();
    pc.link(&format!("{CARD}/driver"), "../../drivers/vfio-pci");
    let why = "虚拟机还在用显卡，没有收回。它关机后运行 sudo kiln-gpu-handoff test 可以收回";
    assert_eq!(pc.run("restore", "30"), no(why));
    let pc = Pc::new();
    pc.run("release", "30");
    pc.log();
    pc.put("system", "stopping");
    assert!(pc.run("restore", "30").0);
    assert_eq!(pc.log(), Vec::<String>::new());
}
