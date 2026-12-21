//! Host USB devices coming and going, from the kernel's device events.
//!
//! kilnd listens on the kernel's uevent netlink socket. When a USB device
//! is plugged in, it waits until udev has set the device file up (udev
//! writes `/run/udev/data/c<major>:<minor>` once it has applied its rules,
//! which may change the owner) and then lets each running VM take the
//! device files it waits for ([`Machine::reconnect_usb`]). When the events
//! overflow the socket, every VM looks again.

use std::os::fd::{AsRawFd, OwnedFd};

use nix::sys::socket::{
    AddressFamily, NetlinkAddr, SockFlag, SockProtocol, SockType, bind, recvfrom, setsockopt,
    socket, sockopt,
};
use tokio::io::unix::AsyncFd;

use super::*;

/// The kernel's multicast group for uevents.
const KERNEL_GROUP: u32 = 1;
/// How long udev gets to set up a new device file.
const UDEV_WAIT: Duration = Duration::from_secs(2);
/// Where udev marks the devices it has finished with, below the host root.
const UDEV_DATA: &str = "run/udev/data";
/// How long to wait before opening the socket again after it failed.
const REOPEN_WAIT: Duration = Duration::from_secs(30);

/// A USB device event from the kernel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UsbEvent {
    pub(super) added: bool,
    /// Device number of its file, for finding udev's mark.
    pub(super) major: u32,
    pub(super) minor: u32,
}

/// Reads one kernel uevent: `add@/devices/…` then `KEY=value` lines, all
/// ended by NUL. Only whole USB devices (not their interfaces) count.
pub(super) fn parse(msg: &[u8]) -> Option<UsbEvent> {
    let mut fields = msg.split(|b| *b == 0).filter(|f| !f.is_empty());
    let head = std::str::from_utf8(fields.next()?).ok()?;
    head.split_once('@')?;
    let mut action = None;
    let (mut subsystem, mut devtype) = (None, None);
    let (mut major, mut minor) = (None, None);
    for f in fields {
        let Ok(f) = std::str::from_utf8(f) else {
            continue;
        };
        match f.split_once('=') {
            Some(("ACTION", v)) => action = Some(v),
            Some(("SUBSYSTEM", v)) => subsystem = Some(v),
            Some(("DEVTYPE", v)) => devtype = Some(v),
            Some(("MAJOR", v)) => major = v.parse().ok(),
            Some(("MINOR", v)) => minor = v.parse().ok(),
            _ => {}
        }
    }
    if subsystem != Some("usb") || devtype != Some("usb_device") {
        return None;
    }
    let added = match action? {
        "add" => true,
        "remove" => false,
        _ => return None,
    };
    Some(UsbEvent {
        added,
        major: major?,
        minor: minor?,
    })
}

/// The uevent socket, ready for reading.
fn open() -> io::Result<AsyncFd<OwnedFd>> {
    let fd = socket(
        AddressFamily::Netlink,
        SockType::Raw,
        SockFlag::SOCK_CLOEXEC | SockFlag::SOCK_NONBLOCK,
        SockProtocol::NetlinkKObjectUEvent,
    )?;
    // Bursts (a hub with many devices) fit; an overflow is noticed anyway.
    let _ = setsockopt(&fd, sockopt::RcvBuf, &(1 << 20));
    bind(fd.as_raw_fd(), &NetlinkAddr::new(0, KERNEL_GROUP))?;
    // SAFETY: an `OwnedFd` keeps its descriptor open and the same until it
    // is dropped, which only the `AsyncFd` does.
    unsafe { AsyncFd::register(fd) }.map_err(io::Error::from)
}

/// Waits until udev has finished with device `major:minor`, or a while.
/// Without udev there is nothing to wait for.
async fn udev_done(root: &Path, major: u32, minor: u32) {
    let data = root.join(UDEV_DATA);
    if !data.is_dir() {
        return;
    }
    let mark = data.join(format!("c{major}:{minor}"));
    let deadline = tokio::time::Instant::now() + UDEV_WAIT;
    while !mark.exists() && tokio::time::Instant::now() < deadline {
        sleep(Duration::from_millis(20)).await;
    }
}

impl Machines {
    /// Follows host USB devices for as long as kilnd runs; see the module
    /// documentation. Looks at every VM whenever it starts listening, for
    /// devices plugged in while it was not. When the socket fails, it says
    /// so in the event log and tries again a while later.
    pub async fn watch_usb(self: Arc<Self>) {
        loop {
            let why = match open() {
                Ok(socket) => {
                    self.reconnect_usb_all().await;
                    self.follow(&socket).await
                }
                Err(e) => e,
            };
            tracing::warn!(error = %why, "not following USB devices");
            self.log.warn(
                None,
                format!(
                    "收不到 USB 插拔事件（{why}）：这段时间拔掉再插回的 USB 设备不会自动连回，{} 秒后重试",
                    REOPEN_WAIT.as_secs()
                ),
            );
            sleep(REOPEN_WAIT).await;
        }
    }

    /// Reads device events until the socket fails; returns why.
    async fn follow(&self, socket: &AsyncFd<OwnedFd>) -> io::Error {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let got = socket.readable().await.and_then(|mut ready| {
                match ready.try_io(|fd| {
                    recvfrom::<NetlinkAddr>(fd.as_raw_fd(), &mut buf).map_err(io::Error::from)
                }) {
                    Ok(r) => r.map(Some),
                    Err(_would_block) => Ok(None),
                }
            });
            match got {
                // Only the kernel (port 0) speaks for devices.
                Ok(Some((n, Some(from)))) if from.pid() == 0 => {
                    if let Some(ev) = parse(&buf[..n]) {
                        if ev.added {
                            udev_done(&self.host_root, ev.major, ev.minor).await;
                        }
                        self.reconnect_usb_all().await;
                    }
                }
                Ok(_) => {}
                // Events were lost: look at everything.
                Err(e) if e.raw_os_error() == Some(libc::ENOBUFS) => {
                    self.reconnect_usb_all().await;
                }
                Err(e) => return e,
            }
        }
    }

    /// Lets every running VM take the USB device files it waits for. VMs
    /// on their way down are left alone: their QMP may be gone already.
    async fn reconnect_usb_all(&self) {
        for m in self.up() {
            m.check_usb().await;
        }
    }
}

impl Machine {
    /// A USB add event may have been missed while QMP was disconnected.
    /// Never hold up the process supervisor on a USB query.
    pub(super) fn check_usb_after_reconnect(self: &Arc<Self>) {
        let machine = self.clone();
        tokio::spawn(async move { machine.check_usb().await });
    }

    async fn check_usb(self: &Arc<Self>) {
        if !matches!(self.state(), State::Running | State::Paused) {
            return;
        }
        for w in self.reconnect_usb().await {
            self.log.warn(
                Some((&self.id, &self.name)),
                format!("USB 设备没能交给 QEMU：{w}"),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(lines: &[&str]) -> Vec<u8> {
        lines
            .iter()
            .flat_map(|l| [l.as_bytes(), b"\0"].concat())
            .collect()
    }

    #[test]
    fn only_whole_usb_devices_count() {
        let add = msg(&[
            "add@/devices/pci0000:00/0000:00:14.0/usb1/1-2",
            "ACTION=add",
            "DEVPATH=/devices/pci0000:00/0000:00:14.0/usb1/1-2",
            "SUBSYSTEM=usb",
            "MAJOR=189",
            "MINOR=5",
            "DEVNAME=bus/usb/001/006",
            "DEVTYPE=usb_device",
            "PRODUCT=1a86/7523/264",
            "SEQNUM=4242",
        ]);
        assert_eq!(
            parse(&add),
            Some(UsbEvent {
                added: true,
                major: 189,
                minor: 5
            })
        );
        let remove = String::from_utf8(add.clone())
            .unwrap()
            .replace("add", "remove");
        assert!(!parse(remove.as_bytes()).unwrap().added);

        let interface = msg(&[
            "add@/devices/pci0000:00/0000:00:14.0/usb1/1-2/1-2:1.0",
            "ACTION=add",
            "SUBSYSTEM=usb",
            "DEVTYPE=usb_interface",
        ]);
        assert_eq!(parse(&interface), None);
        let bind = String::from_utf8(add)
            .unwrap()
            .replace("ACTION=add", "ACTION=bind");
        assert_eq!(parse(bind.as_bytes()), None);
        // udev's own messages start differently.
        assert_eq!(parse(b"libudev\0\xfe\xed\xca\xfe"), None);
    }
}
