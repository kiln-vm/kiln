//! What QEMU may touch when it does not run as root.
//!
//! QEMU and its helpers run as a dedicated user (`--qemu-user`, default
//! `kiln-qemu`) when kilnd is root. kilnd does what needs more than that:
//!
//! - opens disk images, ISOs and firmware files and passes the open files
//!   to QEMU (`-add-fd`, `filename=/dev/fdset/<n>`), so their owner and
//!   mode stay as they are;
//! - creates the tap of a bridged network, attaches it to the bridge and
//!   passes it to QEMU; it goes away when QEMU exits;
//! - copies ACPI tables and option ROMs into the run directory;
//! - hands the device files of passed-through PCI and USB devices to the
//!   QEMU user while the VM runs ([`Grant`]), and gives them back after.
//!
//! QEMU's own seccomp sandbox (`-sandbox`, in the plan) then keeps it from
//! changing its identity, starting programs or setting its own scheduling.

use std::ffi::CString;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

use kiln_plan::qemu::{Arg, Opts, render};

use super::*;

/// Who QEMU and its helpers run as.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RunAs {
    /// As kilnd itself: kilnd is not root, or `--qemu-user root`.
    #[default]
    Kilnd,
    /// Switch to this user before starting.
    User {
        name: String,
        uid: u32,
        gid: u32,
        groups: Vec<u32>,
    },
    /// kilnd is root but the user does not exist: VMs do not start.
    Missing(String),
}

impl RunAs {
    /// The user named `name`, when kilnd is root.
    pub fn resolve(name: &str) -> Result<RunAs, String> {
        if !nix::unistd::geteuid().is_root() || name == "root" {
            return Ok(RunAs::Kilnd);
        }
        let user =
            nix::unistd::User::from_name(name).map_err(|e| format!("查找用户 {name}：{e}"))?;
        let Some(u) = user else {
            return Ok(RunAs::Missing(name.to_string()));
        };
        if u.uid.is_root() {
            return Ok(RunAs::Kilnd);
        }
        let cname = CString::new(name).map_err(|e| e.to_string())?;
        let groups = nix::unistd::getgrouplist(&cname, u.gid)
            .map_err(|e| format!("查找用户 {name} 所在的组：{e}"))?
            .into_iter()
            .map(|g| g.as_raw())
            .collect();
        Ok(RunAs::User {
            name: name.to_string(),
            uid: u.uid.as_raw(),
            gid: u.gid.as_raw(),
            groups,
        })
    }

    /// The uid and gid to give files and devices to; `None` when QEMU runs
    /// as kilnd.
    pub fn ids(&self) -> Option<(u32, u32)> {
        match self {
            RunAs::User { uid, gid, .. } => Some((*uid, *gid)),
            _ => None,
        }
    }

    /// Refuses to start anything when the user is missing.
    pub fn check(&self) -> Result<(), String> {
        match self {
            RunAs::Missing(name) => Err(format!(
                "QEMU 要以专用用户 {name} 运行，但宿主机上没有这个用户。重新安装 Kiln 会建好它（sysusers.d），或运行 sudo systemd-sysusers；确实要让 QEMU 以 root 运行，用 kilnd --qemu-user root 启动"
            )),
            _ => Ok(()),
        }
    }

    /// What runs in the child between fork and exec: drop to the user,
    /// keep `keep` open across exec. Everything it needs is computed here,
    /// before the fork.
    pub(super) fn child_setup(
        &self,
        keep: Vec<RawFd>,
    ) -> impl FnMut() -> io::Result<()> + Send + Sync + 'static {
        let root = nix::unistd::geteuid().is_root();
        let user = match self {
            RunAs::User {
                uid, gid, groups, ..
            } => Some((
                nix::unistd::Uid::from_raw(*uid),
                nix::unistd::Gid::from_raw(*gid),
                groups
                    .iter()
                    .map(|g| nix::unistd::Gid::from_raw(*g))
                    .collect::<Vec<_>>(),
            )),
            _ => None,
        };
        move || {
            let io = |e: nix::Error| io::Error::from_raw_os_error(e as i32);
            nix::unistd::setsid().map_err(io)?;
            for fd in &keep {
                // SAFETY: fcntl on a descriptor number; no memory involved.
                if unsafe { libc::fcntl(*fd, libc::F_SETFD, 0) } == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
            if root {
                // VFIO pins all guest memory, which counts as locked memory.
                use nix::sys::resource::{RLIM_INFINITY, Resource, setrlimit};
                setrlimit(Resource::RLIMIT_MEMLOCK, RLIM_INFINITY, RLIM_INFINITY).map_err(io)?;
            }
            if let Some((uid, gid, groups)) = &user {
                nix::unistd::setgroups(groups).map_err(io)?;
                nix::unistd::setgid(*gid).map_err(io)?;
                nix::unistd::setuid(*uid).map_err(io)?;
            }
            Ok(())
        }
    }
}

/// A file or device handed to the QEMU user, with what it was before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Grant {
    pub(super) path: String,
    pub(super) uid: u32,
    pub(super) gid: u32,
    pub(super) mode: u32,
    /// The user it was given to.
    pub(super) to: u32,
    /// The QEMU device it is for, when it was plugged in while running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) device: Option<String>,
}

/// Gives `path` to `to` (uid, gid) with mode 0600; `None` when it is
/// already theirs.
pub(super) fn grant(path: &str, to: (u32, u32)) -> Result<Option<Grant>, String> {
    let m = fs::metadata(path).map_err(|e| format!("{path}：{e}"))?;
    if m.uid() == to.0 {
        return Ok(None);
    }
    let g = Grant {
        path: path.to_string(),
        uid: m.uid(),
        gid: m.gid(),
        mode: m.mode() & 0o7777,
        to: to.0,
        device: None,
    };
    nix::unistd::chown(
        path,
        Some(nix::unistd::Uid::from_raw(to.0)),
        Some(nix::unistd::Gid::from_raw(to.1)),
    )
    .map_err(io::Error::from)
    .and_then(|_| fs::set_permissions(path, fs::Permissions::from_mode(0o600)))
    .map_err(|e| format!("无法把 {path} 交给 QEMU 的用户：{e}"))?;
    Ok(Some(g))
}

/// Gives a granted file back, unless it is gone or someone else changed it
/// meanwhile (a device node that came back is a new one). Returns what went
/// wrong.
pub(super) fn restore(g: &Grant) -> Option<String> {
    let m = fs::metadata(&g.path).ok()?;
    if m.uid() != g.to {
        return None;
    }
    nix::unistd::chown(
        g.path.as_str(),
        Some(nix::unistd::Uid::from_raw(g.uid)),
        Some(nix::unistd::Gid::from_raw(g.gid)),
    )
    .map_err(io::Error::from)
    .and_then(|_| fs::set_permissions(&g.path, fs::Permissions::from_mode(g.mode)))
    .err()
    .map(|e| format!("{} 没能还原权限：{e}", g.path))
}

pub(super) fn restore_all(grants: &[Grant]) -> Vec<String> {
    grants.iter().rev().filter_map(restore).collect()
}

/// QEMU's command line as kilnd starts it, with the files it opened for it.
pub(super) struct Prepared {
    pub(super) argv: Vec<String>,
    /// Open files QEMU inherits; dropped once it runs.
    pub(super) fds: Vec<OwnedFd>,
    pub(super) grants: Vec<Grant>,
    /// For the event log, e.g. which tap a bridge got.
    pub(super) notes: Vec<String>,
}

impl Prepared {
    pub(super) fn keep(&self) -> Vec<RawFd> {
        self.fds.iter().map(|f| f.as_raw_fd()).collect()
    }
}

/// Rewrites the plan's QEMU command line so QEMU, running as `run_as`, gets
/// what it needs from kilnd. On error, what was granted is given back.
pub(super) fn prepare_qemu(
    binary: &str,
    args: &[Arg],
    run_dir: &Path,
    run_as: &RunAs,
) -> Result<Prepared, String> {
    let mut p = Prepared {
        argv: Vec::new(),
        fds: Vec::new(),
        grants: Vec::new(),
        notes: Vec::new(),
    };
    match rewrite(args, run_dir, run_as, &mut p) {
        Ok(args) => {
            p.argv = render(binary, &args);
            Ok(p)
        }
        Err(e) => {
            restore_all(&p.grants);
            Err(e)
        }
    }
}

fn rewrite(
    args: &[Arg],
    run_dir: &Path,
    run_as: &RunAs,
    p: &mut Prepared,
) -> Result<Vec<Arg>, String> {
    let root = nix::unistd::geteuid().is_root();
    let sandboxed = args
        .iter()
        .find(|a| a.id == "sandbox")
        .and_then(|a| a.value.as_ref())
        .is_some_and(|v| v.get("spawn") == Some("deny"));
    let mut fdsets: Vec<Arg> = Vec::new();
    let mut sets = 0;
    // File nodes already passed as open files: node name → (path, options).
    let mut files: std::collections::HashMap<String, (String, Opts)> =
        std::collections::HashMap::new();
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        let mut a = a.clone();
        let Some(v) = a.value.as_mut() else {
            out.push(a);
            continue;
        };
        let head =
            v.0.first()
                .filter(|o| o.key.is_none())
                .map(|o| o.value.clone());
        match a.flag.as_str() {
            "-blockdev" => {
                let driver = v.get("driver").unwrap_or_default();
                if let Some(path) = v.get("filename").map(str::to_string)
                    && matches!(driver, "file" | "host_device" | "host_cdrom")
                    && path.starts_with('/')
                    && !path.starts_with("/dev/fdset/")
                {
                    let ro = v.get("read-only") == Some("on");
                    let set = add_fdset(&path, ro, &a.id, &mut sets, &mut fdsets, p)?;
                    v.set("filename", &format!("/dev/fdset/{set}"));
                    if let Some(node) = v.get("node-name") {
                        files.insert(node.to_string(), (path, v.clone()));
                    }
                } else if driver == "qcow2"
                    && v.get("backing").is_none()
                    && let Some(node) = v.get("node-name").map(str::to_string)
                    && let Some((path, file_opts)) =
                        v.get("file").and_then(|f| files.get(f)).cloned()
                {
                    // QEMU would open the backing chain itself, by the
                    // paths in the image headers, which QEMU's user may
                    // not be allowed to read: open it here, read-only.
                    let chain = backing_chain(&path)?;
                    let mut levels: Vec<(String, Arg, Opts)> = Vec::new();
                    for (i, (bpath, format)) in chain.iter().enumerate() {
                        let name = format!("{node}-backing{}", i + 1);
                        let set = add_fdset(bpath, true, &name, &mut sets, &mut fdsets, p)?;
                        let mut file = file_opts.clone();
                        file.set("node-name", &format!("{name}-file"));
                        file.set("filename", &format!("/dev/fdset/{set}"));
                        file.set("read-only", "on");
                        file.remove("discard");
                        file.remove("detect-zeroes");
                        let mut fmt = Opts::empty()
                            .kv("driver", format)
                            .kv("node-name", &name)
                            .kv("file", format!("{name}-file"))
                            .kv("read-only", "on");
                        for key in ["cache.direct", "cache.no-flush"] {
                            if let Some(val) = v.get(key) {
                                fmt.set(key, val);
                            }
                        }
                        levels.push((
                            name.clone(),
                            Arg::new(format!("{name}-file"), "-blockdev", Some(file)),
                            fmt,
                        ));
                    }
                    for i in 0..levels.len().saturating_sub(1) {
                        let below = levels[i + 1].0.clone();
                        levels[i].2.set("backing", &below);
                    }
                    if let Some((top, _, _)) = levels.first() {
                        v.set("backing", top);
                        p.notes.push(format!(
                            "磁盘 {node} 的底层盘由 kilnd 只读打开后交给 QEMU：{}",
                            chain
                                .iter()
                                .map(|(b, _)| b.as_str())
                                .collect::<Vec<_>>()
                                .join(" → ")
                        ));
                    }
                    // The bottom first: a node must exist before it is used.
                    for (name, file, fmt) in levels.into_iter().rev() {
                        out.push(file);
                        out.push(Arg::new(name, "-blockdev", Some(fmt)));
                    }
                }
            }
            "-netdev" if head.as_deref() == Some("bridge") => {
                let br = v.get("br").unwrap_or_default().to_string();
                let id = v.get("id").unwrap_or_default().to_string();
                if root {
                    let (allow, deny, _) = kiln_hostinfo::bridge_acl(Path::new("/"));
                    if !kiln_hostinfo::acl_allows(&allow, &deny, &br) {
                        return Err(format!(
                            "/etc/qemu/bridge.conf 不允许虚拟机接到网桥 {br}（需要一行 allow {br}，且没有被 deny）"
                        ));
                    }
                    let (fd, name) = open_tap(None)?;
                    attach_to_bridge(&name, &br)?;
                    p.notes
                        .push(format!("网卡 {id} 用 tap {name}，已接到网桥 {br}"));
                    *v = Opts::head("tap").kv("id", &id).kv("fd", fd.as_raw_fd());
                    p.fds.push(fd);
                } else if sandboxed {
                    return Err(format!(
                        "网卡 {id} 接网桥 {br} 要 kilnd 以 root 运行（kilnd 替 QEMU 建 tap）。开发时可以在 host.toml 里关掉沙箱（[qemu] sandbox = false），让 QEMU 自己用 qemu-bridge-helper"
                    ));
                }
            }
            "-netdev"
                if head.as_deref() == Some("tap")
                    && root
                    && v.get("fd").is_none()
                    && v.get("ifname").is_some() =>
            {
                let ifname = v.get("ifname").unwrap_or_default().to_string();
                let (fd, _) = open_tap(Some(&ifname))?;
                v.remove("ifname");
                v.remove("script");
                v.remove("downscript");
                v.set("fd", &fd.as_raw_fd().to_string());
                p.fds.push(fd);
            }
            "-acpitable" => {
                if run_as.ids().is_some()
                    && let Some(file) = v.get("file").map(str::to_string)
                {
                    let copy = copy_for_qemu(&file, run_dir, &a.id, run_as)?;
                    v.set("file", &copy);
                }
            }
            "-device" => {
                let Some(ids) = run_as.ids() else {
                    out.push(a);
                    continue;
                };
                if let Some(rom) = v.get("romfile").map(str::to_string)
                    && rom.starts_with('/')
                {
                    let copy = copy_for_qemu(&rom, run_dir, &a.id, run_as)?;
                    v.set("romfile", &copy);
                }
                match head.as_deref() {
                    Some("vfio-pci") => {
                        if let Some(addr) = v.get("host") {
                            let node = vfio_group_node(addr)?;
                            p.grants.extend(grant(&node, ids)?);
                        }
                    }
                    Some("usb-host") => {
                        for node in usb_nodes(v) {
                            p.grants.extend(grant(&node, ids)?);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        out.push(a);
    }
    // Before everything else, so the sets exist when the drives open.
    fdsets.extend(out);
    Ok(fdsets)
}

/// Opens `path` the ways QEMU may ask for it and adds the open files as a
/// new fd set (`-add-fd`); returns the set's number.
fn add_fdset(
    path: &str,
    read_only: bool,
    opaque: &str,
    sets: &mut u32,
    fdsets: &mut Vec<Arg>,
    p: &mut Prepared,
) -> Result<u32, String> {
    *sets += 1;
    let set = *sets;
    for fd in open_image(path, read_only)? {
        fdsets.push(Arg::new(
            format!("add-fd:{set}:{}", fd.as_raw_fd()),
            "-add-fd",
            Some(
                Opts::empty()
                    .kv("fd", fd.as_raw_fd())
                    .kv("set", set)
                    .kv("opaque", opaque),
            ),
        ));
        p.fds.push(fd);
    }
    Ok(set)
}

/// The backing files below a qcow2 image, top first, each with its format
/// (`qcow2` or `raw`), read from the image headers. Relative names are
/// relative to the image that names them. Stops at an image without a
/// backing file or one QEMU would not take as a plain path (`json:`).
fn backing_chain(path: &str) -> Result<Vec<(String, String)>, String> {
    let mut chain = Vec::new();
    let mut cur = PathBuf::from(path);
    while let Some((name, format)) = qcow2_backing(&cur)? {
        if name.starts_with("json:") || name.contains("://") {
            break;
        }
        let next = match Path::new(&name) {
            p if p.is_absolute() => p.to_path_buf(),
            p => cur.parent().unwrap_or(Path::new("/")).join(p),
        };
        let format = match format {
            Some(f) => f,
            None if is_qcow2(&next) => "qcow2".to_string(),
            None => "raw".to_string(),
        };
        if chain.len() == 16 {
            return Err(format!("{path} 的底层盘超过 16 层"));
        }
        chain.push((next.display().to_string(), format.clone()));
        if format != "qcow2" {
            break;
        }
        cur = next;
    }
    Ok(chain)
}

fn is_qcow2(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    fs::File::open(path)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic))
        .is_ok()
        && &magic == b"QFI\xfb"
}

/// A qcow2 image's backing file name and, when the header names it, the
/// backing format. `None` when the image is not qcow2 or has no backing.
fn qcow2_backing(path: &Path) -> Result<Option<(String, Option<String>)>, String> {
    use std::os::unix::fs::FileExt;
    let err = |e: std::io::Error| format!("读不了 {} 的文件头：{e}", path.display());
    let f = fs::File::open(path).map_err(err)?;
    let mut h = [0u8; 104];
    let n = f.read_at(&mut h, 0).map_err(err)?;
    if n < 72 || &h[..4] != b"QFI\xfb" {
        return Ok(None);
    }
    let be32 = |b: &[u8]| u32::from_be_bytes(b[..4].try_into().unwrap());
    let be64 = |b: &[u8]| u64::from_be_bytes(b[..8].try_into().unwrap());
    let version = be32(&h[4..]);
    let (offset, size) = (be64(&h[8..]), be32(&h[16..]) as usize);
    if offset == 0 || size == 0 {
        return Ok(None);
    }
    if size > 1023 {
        return Err(format!("{} 的底层盘名字太长", path.display()));
    }
    let mut name = vec![0u8; size];
    f.read_exact_at(&mut name, offset).map_err(err)?;
    let name = String::from_utf8(name)
        .map_err(|_| format!("{} 的底层盘名字不是 UTF-8", path.display()))?;
    // Header extensions follow the header; 0xE2792ACA names the format.
    let mut pos = if version >= 3 && n >= 104 {
        u64::from(be32(&h[100..]))
    } else {
        72
    };
    let mut format = None;
    for _ in 0..64 {
        let mut e = [0u8; 8];
        if f.read_exact_at(&mut e, pos).is_err() {
            break;
        }
        let (kind, len) = (be32(&e), be32(&e[4..]) as u64);
        if kind == 0 || len > 65536 {
            break;
        }
        if kind == 0xE279_2ACA {
            let mut v = vec![0u8; len as usize];
            f.read_exact_at(&mut v, pos + 8).map_err(err)?;
            format = String::from_utf8(v).ok();
        }
        pos += 8 + len.div_ceil(8) * 8;
    }
    Ok(Some((name, format)))
}

/// Opens an image the ways QEMU may ask for it: QEMU picks the open file
/// whose access mode and O_DIRECT match what it wants.
fn open_image(path: &str, read_only: bool) -> Result<Vec<OwnedFd>, String> {
    let mut fds = Vec::new();
    let modes: &[bool] = if read_only { &[false] } else { &[true, false] };
    for &write in modes {
        for direct in [false, true] {
            let mut o = fs::OpenOptions::new();
            o.read(true).write(write);
            if direct {
                o.custom_flags(libc::O_DIRECT);
            }
            match o.open(path) {
                Ok(f) => fds.push(OwnedFd::from(f)),
                // Some file systems (tmpfs) have no O_DIRECT.
                Err(e) if direct && e.raw_os_error() == Some(libc::EINVAL) => {}
                Err(e) if !write || fds.is_empty() => {
                    return Err(format!(
                        "打不开 {path}{}：{e}",
                        if write { "（读写）" } else { "" }
                    ));
                }
                Err(_) => {}
            }
        }
    }
    Ok(fds)
}

#[repr(C)]
struct IfReq {
    name: [libc::c_char; libc::IFNAMSIZ],
    flags: libc::c_short,
    _pad: [u8; 22],
}

/// Opens a tap: `name` when given (an existing one), else a new `kiln<n>`.
/// A new tap lives as long as the file is open.
fn open_tap(name: Option<&str>) -> Result<(OwnedFd, String), String> {
    let f = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/net/tun")
        .map_err(|e| format!("打不开 /dev/net/tun：{e}"))?;
    let want = name.unwrap_or("kiln%d");
    if want.len() >= libc::IFNAMSIZ {
        return Err(format!("网卡名 {want} 太长"));
    }
    let mut req = IfReq {
        name: [0; libc::IFNAMSIZ],
        flags: (libc::IFF_TAP | libc::IFF_NO_PI | libc::IFF_VNET_HDR) as libc::c_short,
        _pad: [0; 22],
    };
    for (d, s) in req.name.iter_mut().zip(want.bytes()) {
        *d = s as libc::c_char;
    }
    // SAFETY: TUNSETIFF reads and writes one struct ifreq, which IfReq
    // lays out (name, flags, padding to the union's size).
    if unsafe { libc::ioctl(f.as_raw_fd(), libc::TUNSETIFF, &mut req) } == -1 {
        return Err(format!(
            "无法打开 tap {want}：{}",
            io::Error::last_os_error()
        ));
    }
    let got: Vec<u8> = req
        .name
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    Ok((OwnedFd::from(f), String::from_utf8_lossy(&got).into_owned()))
}

fn attach_to_bridge(tap: &str, bridge: &str) -> Result<(), String> {
    let out = std::process::Command::new("ip")
        .args(["link", "set", "dev", tap, "master", bridge, "up"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("无法运行 ip：{e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "无法把 {tap} 接到网桥 {bridge}：{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

/// `/dev/vfio/<group>` of a PCI function.
fn vfio_group_node(address: &str) -> Result<String, String> {
    let link = fs::read_link(format!("/sys/bus/pci/devices/{address}/iommu_group"))
        .map_err(|e| format!("找不到 {address} 的 IOMMU 组：{e}"))?;
    let group = link
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{address} 的 IOMMU 组名不对"))?;
    Ok(format!("/dev/vfio/{group}"))
}

/// The device files of the host USB devices a `usb-host` matches now.
pub(super) fn usb_nodes(v: &Opts) -> Vec<String> {
    let num = |k: &str| {
        v.get(k).and_then(|s| match s.strip_prefix("0x") {
            Some(h) => u32::from_str_radix(h, 16).ok(),
            None => s.parse().ok(),
        })
    };
    let (bus, addr) = (num("hostbus"), num("hostaddr"));
    let (vendor, product) = (num("vendorid"), num("productid"));
    let Ok(entries) = fs::read_dir("/sys/bus/usb/devices") else {
        return Vec::new();
    };
    let read = |dir: &Path, f: &str, hex: bool| {
        let s = fs::read_to_string(dir.join(f)).ok()?;
        let s = s.trim();
        if hex {
            u32::from_str_radix(s, 16).ok()
        } else {
            s.parse().ok()
        }
    };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let dir = e.path();
        let (Some(b), Some(d)) = (read(&dir, "busnum", false), read(&dir, "devnum", false)) else {
            continue;
        };
        let by_address = bus.is_some() && bus == Some(b) && addr == Some(d);
        let by_ids = vendor.is_some()
            && vendor == read(&dir, "idVendor", true)
            && (product.is_none() || product == read(&dir, "idProduct", true));
        if by_address || by_ids {
            out.push(format!("/dev/bus/usb/{b:03}/{d:03}"));
        }
    }
    out.sort();
    out
}

/// Copies a file QEMU reads by name into the run directory, readable by the
/// QEMU user; returns the copy's path.
fn copy_for_qemu(src: &str, run_dir: &Path, id: &str, run_as: &RunAs) -> Result<String, String> {
    let dir = run_dir.join("files");
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建 {}：{e}", dir.display()))?;
    let base = Path::new(src)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let safe_id: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let to = dir.join(format!("{safe_id}-{base}"));
    fs::copy(src, &to).map_err(|e| format!("无法复制 {src}：{e}"))?;
    if let Some((uid, gid)) = run_as.ids() {
        nix::unistd::chown(
            &to,
            Some(nix::unistd::Uid::from_raw(uid)),
            Some(nix::unistd::Gid::from_raw(gid)),
        )
        .map_err(|e| format!("{}：{e}", to.display()))?;
    }
    fs::set_permissions(&to, fs::Permissions::from_mode(0o400))
        .map_err(|e| format!("{}：{e}", to.display()))?;
    Ok(to.display().to_string())
}

/// Gives `dir` to the QEMU user.
pub(super) fn own_dir(dir: &str, run_as: &RunAs) -> Result<(), String> {
    let Some((uid, gid)) = run_as.ids() else {
        return Ok(());
    };
    nix::unistd::chown(
        dir,
        Some(nix::unistd::Uid::from_raw(uid)),
        Some(nix::unistd::Gid::from_raw(gid)),
    )
    .map_err(|e| format!("无法把 {dir} 交给 QEMU 的用户：{e}"))?;
    own_contents(Path::new(dir), uid, gid, 0)
}

/// Hands what is already inside a QEMU directory to QEMU's user too: TPM
/// state written while QEMU still ran as root (Kiln before 0.7) or copied
/// in by hand. Only plain files and directories with a single link are
/// changed, never through a symbolic link, so QEMU's user cannot plant a
/// link that makes kilnd hand over some other file.
fn own_contents(dir: &Path, uid: u32, gid: u32, depth: u32) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    if depth > 8 {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|e| format!("读不了 {}：{e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let kind = meta.file_type();
        if !(kind.is_file() || kind.is_dir()) || (kind.is_file() && meta.nlink() != 1) {
            continue;
        }
        if meta.uid() != uid || meta.gid() != gid {
            nix::unistd::fchownat(
                nix::fcntl::AT_FDCWD,
                &path,
                Some(nix::unistd::Uid::from_raw(uid)),
                Some(nix::unistd::Gid::from_raw(gid)),
                nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW,
            )
            .map_err(|e| format!("无法把 {} 交给 QEMU 的用户：{e}", path.display()))?;
        }
        if kind.is_dir() {
            own_contents(&path, uid, gid, depth + 1)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_passed_as_open_files() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("a.img");
        fs::write(&img, [0u8; 4096]).unwrap();
        let ro = dir.path().join("b.iso");
        fs::write(&ro, [0u8; 4096]).unwrap();
        let blockdev = |id: &str, path: &Path, ro: &str| {
            Arg::new(
                id,
                "-blockdev",
                Some(
                    Opts::empty()
                        .kv("driver", "file")
                        .kv("node-name", id)
                        .kv("filename", path.display())
                        .kv("read-only", ro),
                ),
            )
        };
        let args = vec![
            Arg::new("S", "-S", None),
            blockdev("disk0-file", &img, "off"),
            blockdev("cd0-file", &ro, "on"),
        ];
        let p = prepare_qemu("/q", &args, dir.path(), &RunAs::Kilnd).unwrap();
        let argv = p.argv.join(" ");
        assert!(argv.contains("filename=/dev/fdset/1"), "{argv}");
        assert!(argv.contains("filename=/dev/fdset/2"), "{argv}");
        assert!(!argv.contains("a.img") && !argv.contains("b.iso"), "{argv}");
        // Read-write and read-only, each with and without O_DIRECT where the
        // file system has it; the ISO read-only only.
        let sets: Vec<&str> = p
            .argv
            .iter()
            .filter(|a| a.starts_with("fd="))
            .map(|a| a.rsplit_once("set=").unwrap().1.split(',').next().unwrap())
            .collect();
        assert!(sets.iter().filter(|s| **s == "1").count() >= 2, "{sets:?}");
        assert!((1..=2).contains(&sets.iter().filter(|s| **s == "2").count()));
        assert_eq!(p.fds.len(), sets.len());
        assert_eq!(p.argv[1], "-add-fd", "file sets come first");
    }

    #[test]
    fn backing_files_are_passed_as_open_files_too() {
        let Some(qemu_img) = ["/usr/bin/qemu-img"]
            .into_iter()
            .find(|p| Path::new(p).exists())
        else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.img");
        let mid = dir.path().join("mid.qcow2");
        let top = dir.path().join("top.qcow2");
        fs::write(&base, [0u8; 65536]).unwrap();
        let run = |args: &[&str]| {
            assert!(
                std::process::Command::new(qemu_img)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        // Absolute with a format, then relative without one.
        run(&[
            "create",
            "-q",
            "-f",
            "qcow2",
            "-F",
            "raw",
            "-b",
            base.to_str().unwrap(),
            mid.to_str().unwrap(),
        ]);
        run(&[
            "create",
            "-q",
            "-f",
            "qcow2",
            "-F",
            "qcow2",
            "-b",
            "mid.qcow2",
            top.to_str().unwrap(),
        ]);
        let chain = backing_chain(top.to_str().unwrap()).unwrap();
        assert_eq!(
            chain,
            [
                (mid.display().to_string(), "qcow2".to_string()),
                (base.display().to_string(), "raw".to_string()),
            ]
        );
        let args = vec![
            Arg::new(
                "disk0-file",
                "-blockdev",
                Some(
                    Opts::empty()
                        .kv("driver", "file")
                        .kv("node-name", "disk0-file")
                        .kv("filename", top.display())
                        .kv("read-only", "off"),
                ),
            ),
            Arg::new(
                "disk0-fmt",
                "-blockdev",
                Some(
                    Opts::empty()
                        .kv("driver", "qcow2")
                        .kv("node-name", "disk0-fmt")
                        .kv("file", "disk0-file"),
                ),
            ),
        ];
        let p = prepare_qemu("/q", &args, dir.path(), &RunAs::Kilnd).unwrap();
        let argv = p.argv.join(" ");
        assert!(
            !argv.contains("base.img") && !argv.contains("mid.qcow2"),
            "{argv}"
        );
        let pos = |s: &str| argv.find(s).unwrap_or_else(|| panic!("{s} in {argv}"));
        // Bottom first, each node before the one that uses it.
        assert!(
            pos("driver=raw,node-name=disk0-fmt-backing2,") < pos("node-name=disk0-fmt-backing1,")
        );
        assert!(pos("backing=disk0-fmt-backing2") < pos("driver=qcow2,node-name=disk0-fmt,"));
        assert!(
            argv.contains("node-name=disk0-fmt,file=disk0-file,backing=disk0-fmt-backing1"),
            "{argv}"
        );
        assert!(
            argv.contains("filename=/dev/fdset/2,read-only=on"),
            "{argv}"
        );
        assert!(
            argv.contains("filename=/dev/fdset/3,read-only=on"),
            "{argv}"
        );
    }

    #[test]
    fn a_missing_image_is_an_error() {
        let args = vec![Arg::new(
            "d",
            "-blockdev",
            Some(
                Opts::empty()
                    .kv("driver", "file")
                    .kv("filename", "/nonexistent/x.qcow2"),
            ),
        )];
        let e = prepare_qemu("/q", &args, Path::new("/tmp"), &RunAs::Kilnd)
            .err()
            .unwrap();
        assert!(e.contains("/nonexistent/x.qcow2"), "{e}");
    }

    #[test]
    fn a_missing_user_stops_the_start() {
        let e = RunAs::Missing("kiln-qemu".into()).check().unwrap_err();
        assert!(e.contains("kiln-qemu") && e.contains("--qemu-user root"));
        assert!(RunAs::Kilnd.check().is_ok());
    }
}
