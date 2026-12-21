//! Local TCP bridge to a running VM's `Upgrade: kiln-vnc` RFB stream.

use std::io::Write;

use anyhow::Context;
use kiln_client::Client;
use tokio::net::TcpListener;

/// Opens a local TCP listener and forwards each VNC viewer connection to
/// `GET /v1/vms/{name}/vnc`.
pub async fn bridge(
    client: &Client,
    name: &str,
    listen: &str,
    control: bool,
    once: bool,
    json: bool,
) -> anyhow::Result<()> {
    // Open the first upstream RFB stream immediately so errors (stopped VM,
    // no virtual display, input disabled) fail fast before binding/listening.
    let mut first_upstream = Some(client.vnc(name, control, Some("cli")).await?);

    let listener = TcpListener::bind(listen)
        .await
        .with_context(|| format!("binding VNC listener on {listen}"))?;
    let addr = listener.local_addr()?;

    if json {
        println!(
            "{}",
            serde_json::json!({
                "vm": name,
                "listen": addr.to_string(),
                "control": control,
            })
        );
    } else {
        let mode = if control { "control" } else { "view-only" };
        println!("VNC for {name} ({mode}) listening on {addr} — Ctrl-C to stop");
    }
    let _ = std::io::stdout().flush();

    loop {
        let accepted = tokio::select! {
            res = listener.accept() => res,
            _ = tokio::signal::ctrl_c() => {
                if !json {
                    eprintln!("\nstopping VNC bridge");
                }
                break;
            }
        };
        let (mut viewer, peer) = accepted.context("accepting VNC viewer connection")?;
        let mut upstream = match first_upstream.take() {
            Some(s) => s,
            None => match client.vnc(name, control, Some("cli")).await {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("kiln: VNC reconnect failed for {peer}: {e}");
                    if once {
                        return Err(e.into());
                    }
                    continue;
                }
            },
        };

        if !json {
            eprintln!("viewer connected from {peer}");
        }
        let copied = tokio::select! {
            r = tokio::io::copy_bidirectional(&mut viewer, &mut upstream) => Some(r),
            _ = tokio::signal::ctrl_c() => None,
        };
        match copied {
            None => {
                if !json {
                    eprintln!("\nstopping VNC bridge");
                }
                break;
            }
            Some(Ok(_)) => {
                if !json {
                    eprintln!("viewer {peer} disconnected");
                }
            }
            Some(Err(e)) => {
                if !json {
                    eprintln!("viewer {peer} ended: {e}");
                }
            }
        }
        if once {
            break;
        }
    }
    Ok(())
}
