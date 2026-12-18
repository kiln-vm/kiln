//! The remote screen: a VM's VNC socket, piped to a viewer.
//!
//! Everything QEMU sends goes to the viewer unchanged. What the viewer sends
//! is read message by message (RFB, RFC 6143, plus QEMU's own client
//! messages): requests for the picture pass; keyboard, pointer, clipboard
//! and resolution changes pass only when the viewer took control, which the
//! VM's configuration must allow (`display.input`). Anything this filter
//! does not understand ends the connection, so nothing unknown reaches the
//! guest.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The protocol name in `Upgrade:` for a piped VNC connection.
pub const UPGRADE: &str = "kiln-vnc";

/// The VNC socket of a running VM, when its plan has one.
pub fn socket(plan: &kiln_plan::Plan) -> Option<std::path::PathBuf> {
    let arg = plan.qemu.args.iter().find(|a| a.id == "vnc")?;
    let head = arg.value.as_ref()?.0.first()?;
    head.key
        .is_none()
        .then(|| head.value.strip_prefix("unix:"))
        .flatten()
        .map(std::path::PathBuf::from)
}

/// Pipes `viewer` and QEMU's VNC socket until either side closes.
pub async fn pipe<V>(viewer: V, qemu: tokio::net::UnixStream, control: bool) -> io::Result<Filtered>
where
    V: AsyncRead + AsyncWrite + Unpin,
{
    let (vr, mut vw) = tokio::io::split(viewer);
    let (qr, qw) = qemu.into_split();
    let mut qr = qr;
    let down = async move {
        tokio::io::copy(&mut qr, &mut vw).await?;
        vw.shutdown().await
    };
    tokio::select! {
        r = viewer_to_qemu(vr, qw, control) => r,
        r = down => r.map(|_| Filtered::default()),
    }
}

/// Longest clipboard text passed on.
const MAX_CUT_TEXT: usize = 1024 * 1024;

/// What happened to the viewer's messages, for the event log.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Filtered {
    /// Input messages dropped because the viewer only watches.
    pub dropped: u64,
}

/// Copies the viewer's side (`from`) to QEMU (`to`), dropping input unless
/// `control`. Returns when the viewer closes; an error for anything outside
/// the protocol.
pub async fn viewer_to_qemu<R, W>(mut from: R, mut to: W, control: bool) -> io::Result<Filtered>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut out = Filtered::default();
    // ProtocolVersion: "RFB 003.008\n".
    let mut version = [0u8; 12];
    from.read_exact(&mut version).await?;
    if &version[..4] != b"RFB " || version[11] != b'\n' {
        return Err(bad("不是 RFB 协议"));
    }
    let minor: u32 = std::str::from_utf8(&version[8..11])
        .ok()
        .and_then(|m| m.parse().ok())
        .ok_or_else(|| bad("RFB 版本号不对"))?;
    to.write_all(&version).await?;
    // From 3.7 on the viewer picks the security type; Kiln's sockets
    // offer None (1) only.
    if minor >= 7 {
        let pick = from.read_u8().await?;
        if pick != 1 {
            return Err(bad("只支持无密码的 VNC（socket 只有 kilnd 能连）"));
        }
        to.write_u8(pick).await?;
    }
    // ClientInit: always shared, so a second viewer does not cut off the
    // first.
    from.read_u8().await?;
    to.write_u8(1).await?;
    to.flush().await?;

    let mut buf = Vec::with_capacity(64);
    loop {
        let kind = match from.read_u8().await {
            Ok(k) => k,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(out),
            Err(e) => return Err(e),
        };
        buf.clear();
        buf.push(kind);
        let input = match kind {
            // SetPixelFormat
            0 => {
                take(&mut from, &mut buf, 19).await?;
                false
            }
            // SetEncodings
            2 => {
                take(&mut from, &mut buf, 3).await?;
                let n = u16::from_be_bytes([buf[2], buf[3]]) as usize;
                take(&mut from, &mut buf, 4 * n).await?;
                false
            }
            // FramebufferUpdateRequest
            3 => {
                take(&mut from, &mut buf, 9).await?;
                false
            }
            // KeyEvent
            4 => {
                take(&mut from, &mut buf, 7).await?;
                true
            }
            // PointerEvent
            5 => {
                take(&mut from, &mut buf, 5).await?;
                true
            }
            // ClientCutText: the length is signed; negative is the extended
            // clipboard format, whose payload is its absolute value.
            6 => {
                take(&mut from, &mut buf, 7).await?;
                let len =
                    i32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]).unsigned_abs() as usize;
                if len > MAX_CUT_TEXT {
                    return Err(bad("剪贴板内容太长"));
                }
                take(&mut from, &mut buf, len).await?;
                true
            }
            // EnableContinuousUpdates
            150 => {
                take(&mut from, &mut buf, 9).await?;
                false
            }
            // ClientFence
            248 => {
                take(&mut from, &mut buf, 8).await?;
                let len = buf[8] as usize;
                take(&mut from, &mut buf, len).await?;
                false
            }
            // xvp (shutdown, reboot, reset): power goes through kilnd, never
            // through the screen.
            250 => {
                take(&mut from, &mut buf, 3).await?;
                out.dropped += 1;
                continue;
            }
            // SetDesktopSize: changes the guest's resolution.
            251 => {
                take(&mut from, &mut buf, 7).await?;
                let screens = buf[6] as usize;
                take(&mut from, &mut buf, 16 * screens).await?;
                true
            }
            // QEMU's messages: extended key events and audio.
            255 => {
                let sub = from.read_u8().await?;
                buf.push(sub);
                match sub {
                    0 => {
                        take(&mut from, &mut buf, 10).await?;
                        true
                    }
                    1 => {
                        take(&mut from, &mut buf, 2).await?;
                        let op = u16::from_be_bytes([buf[2], buf[3]]);
                        match op {
                            0 | 1 => {}
                            2 => take(&mut from, &mut buf, 6).await?,
                            _ => return Err(bad("不认识的 QEMU 音频消息")),
                        }
                        false
                    }
                    _ => return Err(bad("不认识的 QEMU 消息")),
                }
            }
            other => return Err(bad(&format!("不认识的 RFB 消息类型 {other}"))),
        };
        if input && !control {
            out.dropped += 1;
            continue;
        }
        to.write_all(&buf).await?;
        to.flush().await?;
    }
}

async fn take<R: AsyncRead + Unpin>(from: &mut R, buf: &mut Vec<u8>, n: usize) -> io::Result<()> {
    let start = buf.len();
    buf.resize(start + n, 0);
    from.read_exact(&mut buf[start..]).await?;
    Ok(())
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A viewer's whole session: handshake, then one of each message.
    fn session() -> Vec<u8> {
        let mut s = b"RFB 003.008\n".to_vec();
        s.push(1); // security: None
        s.push(0); // ClientInit: exclusive (made shared)
        s.extend([0u8; 20]); // SetPixelFormat
        s.extend([2, 0, 0, 2, 0, 0, 0, 7, 0xff, 0xff, 0xfe, 0xfe]); // SetEncodings ×2
        s.extend([3, 1, 0, 0, 0, 0, 4, 0, 3, 0]); // FramebufferUpdateRequest
        s.extend([4, 1, 0, 0, 0, 0, 0, 0x61]); // KeyEvent
        s.extend([5, 1, 0, 10, 0, 20]); // PointerEvent
        s.extend([6, 0, 0, 0, 0, 0, 0, 2, b'h', b'i']); // ClientCutText
        s.extend([255, 0, 0, 1, 0, 0, 0, 0x61, 0, 0, 0, 30]); // QEMU key
        s.extend([255, 1, 0, 0]); // QEMU audio enable
        s.extend([251, 0, 4, 0, 3, 0, 1, 0]); // SetDesktopSize, 1 screen
        s.extend([0u8; 16]);
        s.extend([250, 0, 1, 2]); // xvp reboot
        s.extend([3, 1, 0, 0, 0, 0, 4, 0, 3, 0]); // FramebufferUpdateRequest
        s
    }

    async fn run(input: Vec<u8>, control: bool) -> (io::Result<Filtered>, Vec<u8>) {
        let mut out = Vec::new();
        let r = viewer_to_qemu(input.as_slice(), &mut out, control).await;
        (r, out)
    }

    #[tokio::test]
    async fn watching_drops_every_input_message() {
        let (r, out) = run(session(), false).await;
        assert_eq!(r.unwrap().dropped, 6);
        let mut want = b"RFB 003.008\n".to_vec();
        want.extend([1, 1]);
        want.extend([0u8; 20]);
        want.extend([2, 0, 0, 2, 0, 0, 0, 7, 0xff, 0xff, 0xfe, 0xfe]);
        want.extend([3, 1, 0, 0, 0, 0, 4, 0, 3, 0]);
        want.extend([255, 1, 0, 0]);
        want.extend([3, 1, 0, 0, 0, 0, 4, 0, 3, 0]);
        assert_eq!(out, want);
    }

    #[tokio::test]
    async fn control_passes_input_but_never_power() {
        let (r, out) = run(session(), true).await;
        assert_eq!(r.unwrap().dropped, 1);
        let s = session();
        // All but the xvp message (4 bytes before the last request).
        let xvp = s.len() - 10 - 4;
        let mut want = s[..xvp].to_vec();
        want.extend(&s[xvp + 4..]);
        want[13] = 1; // shared
        assert_eq!(out, want);
    }

    #[tokio::test]
    async fn anything_unknown_ends_the_session() {
        let mut s = session();
        s.truncate(14);
        s.push(99);
        let (r, _) = run(s, true).await;
        assert!(r.unwrap_err().to_string().contains("99"));
        let (r, _) = run(b"HTTP/1.1 200\n".to_vec(), false).await;
        assert!(r.is_err());
        let mut s = b"RFB 003.008\n".to_vec();
        s.push(2); // VNC password
        assert!(run(s, false).await.0.is_err());
        // RFB 3.3 has no security pick.
        let mut s = b"RFB 003.003\n".to_vec();
        s.extend([1, 3, 1, 0, 0, 0, 0, 4, 0, 3, 0]);
        let (r, out) = run(s, false).await;
        assert_eq!(r.unwrap().dropped, 0);
        assert_eq!(out.len(), 12 + 1 + 10);
    }
}
