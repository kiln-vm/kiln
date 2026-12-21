//! USB devices plugged into a running VM and taken out again.

use super::*;
use kiln_spec::UsbId;

/// How long a USB device gets to leave the guest after `device_del`.
pub(super) const DETACH_WAIT: Duration = Duration::from_secs(10);

/// The bus USB devices are plugged into: the planner's xHCI controller.
const USB_BUS: kiln_plan::UsbBus = kiln_plan::UsbBus::Xhci;

/// A host USB device to plug into a running VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbTarget {
    /// Exactly this device: bus number and device address, as `lsusb`
    /// shows them. It does not come back by itself after a replug.
    Address { bus: u32, addr: u32 },
    /// The device with these IDs; QEMU reconnects it when it is plugged in
    /// again.
    Ids { vendor: UsbId, product: UsbId },
}

impl UsbTarget {
    /// `总线 3 地址 9`, or `258a:0049`.
    pub fn describe(&self) -> String {
        match self {
            UsbTarget::Address { bus, addr } => format!("总线 {bus} 地址 {addr}"),
            UsbTarget::Ids { vendor, product } => format!("{vendor:04x}:{product:04x}"),
        }
    }

    /// The ID the device gets in QEMU.
    pub fn device_id(&self) -> String {
        match self {
            UsbTarget::Address { bus, addr } => format!("kiln-usb-{bus}-{addr}"),
            UsbTarget::Ids { vendor, product } => format!("kiln-usb-{vendor:04x}-{product:04x}"),
        }
    }
}

/// Why plugging or unplugging a USB device failed.
#[derive(Debug, thiserror::Error)]
pub enum UsbError {
    #[error("这个 USB 设备已经接入（{0}）")]
    AlreadyAttached(String),
    #[error("没有 ID 为 {0} 的 USB 设备")]
    NotAttached(String),
    #[error("宿主机上没有 {0} 的 USB 设备")]
    NotFound(String),
    #[error("宿主机上有 {count} 个 {what}（{places}），请按总线和地址指定")]
    Ambiguous {
        what: String,
        count: usize,
        places: String,
    },
    #[error("这台虚拟机没有 USB 控制器（配置里 [controllers] usb = false），不能接入 USB 设备")]
    NoController,
    /// QEMU's user could not be given the device file.
    #[error("{0}")]
    Grant(String),
    #[error("USB 设备 {id} 在 {secs} 秒内没有移除")]
    NotRemoved { id: String, secs: u64 },
    #[error("虚拟机已经停止")]
    Stopped,
    #[error(transparent)]
    Qmp(#[from] kiln_qmp::Error),
}

/// A USB device plugged into the guest, as QEMU reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct GuestUsb {
    id: String,
    bus: Option<u32>,
    addr: Option<u32>,
    /// Vendor and product, when it was chosen by them.
    ids: Option<(UsbId, UsbId)>,
}

impl Machine {
    async fn guest_usb(&self) -> Result<Vec<GuestUsb>, kiln_qmp::Error> {
        const PERIPHERALS: &str = "/machine/peripheral";
        let children = self.qmp().qom_list(PERIPHERALS).await?;
        let mut out = Vec::new();
        for c in children.iter().filter(|c| c.kind == "child<usb-host>") {
            let path = format!("{PERIPHERALS}/{}", c.name);
            let number = async |prop: &str| -> Result<Option<u32>, kiln_qmp::Error> {
                let v = self.qmp().qom_get(&path, prop).await?;
                Ok(v.as_u64()
                    .filter(|n| *n != 0)
                    .and_then(|n| u32::try_from(n).ok()))
            };
            let (bus, addr) = (number("hostbus").await?, number("hostaddr").await?);
            let (vendor, product) = (number("vendorid").await?, number("productid").await?);
            let id16 = |n: Option<u32>| n.and_then(|n| u16::try_from(n).ok().map(UsbId));
            out.push(GuestUsb {
                id: c.name.clone(),
                bus,
                addr,
                ids: id16(vendor).zip(id16(product)),
            });
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// USB devices plugged into the guest.
    pub async fn usb_list(&self) -> Result<Vec<UsbAttached>, kiln_qmp::Error> {
        Ok(self
            .guest_usb()
            .await?
            .into_iter()
            .map(|u| UsbAttached {
                id: u.id,
                bus: u.bus,
                addr: u.addr,
                vendor: u.ids.map(|(v, _)| format!("0x{v:04x}")),
                product: u.ids.map(|(_, p)| format!("0x{p:04x}")),
            })
            .collect())
    }

    /// Plugs a host USB device into the guest; returns its device ID. Only
    /// for this run: the configuration is not changed.
    pub async fn usb_attach(self: &Arc<Self>, target: UsbTarget) -> Result<String, UsbError> {
        let id = target.device_id();
        if self.guest_usb().await?.iter().any(|u| u.id == id) {
            return Err(UsbError::AlreadyAttached(id));
        }
        let root = self.host_root.clone();
        let found = tokio::task::spawn_blocking(move || find_usb(&root, &target))
            .await
            .map_err(|e| UsbError::Grant(e.to_string()))?;
        let host = match found {
            UsbMatch::One(u) => u,
            UsbMatch::None => return Err(UsbError::NotFound(target.describe())),
            UsbMatch::Several(all) => {
                return Err(UsbError::Ambiguous {
                    what: target.describe(),
                    count: all.len(),
                    places: usb_places(&all),
                });
            }
        };
        let mut args = serde_json::json!({ "driver": "usb-host", "id": id, "bus": USB_BUS.name() });
        match target {
            UsbTarget::Address { bus, addr } => {
                args["hostbus"] = bus.into();
                args["hostaddr"] = addr.into();
            }
            UsbTarget::Ids { vendor, product } => {
                args["vendorid"] = vendor.0.into();
                args["productid"] = product.0.into();
            }
        }
        // QEMU's user has to be able to open the device file.
        self.hand_over(host.node, &id).await?;
        let added = self.qmp().device_add(args).await;
        if added.is_err() {
            self.take_back(&id).await;
        }
        match added {
            Ok(()) => {
                self.log.info(
                    Some((&self.id, &self.name)),
                    format!("接入 USB 设备 {}（{id}）", target.describe()),
                );
                Ok(id)
            }
            // QEMU names the missing bus.
            Err(kiln_qmp::Error::Command { class, desc, .. })
                if class == "GenericError" && desc.contains(USB_BUS.name()) =>
            {
                Err(UsbError::NoController)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Unplugs USB device `id` from the guest and waits until it is gone.
    pub async fn usb_detach(self: &Arc<Self>, id: &str) -> Result<(), UsbError> {
        if !self.guest_usb().await?.iter().any(|u| u.id == id) {
            return Err(UsbError::NotAttached(id.to_string()));
        }
        let mut deleted = self.deleted.subscribe();
        self.qmp().device_del(id).await?;
        let gone = async {
            loop {
                match deleted.recv().await {
                    Ok(d) if d == id => return Ok(()),
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return Err(UsbError::Stopped),
                }
            }
        };
        timeout(DETACH_WAIT, gone)
            .await
            .map_err(|_| UsbError::NotRemoved {
                id: id.to_string(),
                secs: DETACH_WAIT.as_secs(),
            })??;
        self.take_back(id).await;
        self.log
            .info(Some((&self.id, &self.name)), format!("拔出 USB 设备 {id}"));
        Ok(())
    }

    /// Gives QEMU's user the device file `node`, for QEMU device `id`,
    /// and records it.
    async fn hand_over(self: &Arc<Self>, node: String, id: &str) -> Result<(), UsbError> {
        let Some(ids) = self.run_as.ids() else {
            return Ok(());
        };
        let id = id.to_string();
        self.edit_record(move |r| {
            r.edit_grants(|all| match grant(&node, ids) {
                Ok(g) => {
                    all.extend(g.map(|g| Grant {
                        device: Some(id),
                        ..g
                    }));
                    Ok(())
                }
                Err(e) => Err(UsbError::Grant(format!("{node}：{e}"))),
            })
        })
        .await
        .map_err(|_| UsbError::Stopped)?
    }

    /// Gives back the device files handed over for QEMU device `id`.
    async fn take_back(self: &Arc<Self>, id: &str) {
        let id = id.to_string();
        let back = self
            .edit_record(move |r| {
                r.edit_grants(|all| {
                    let (mine, rest) = all
                        .drain(..)
                        .partition(|g| g.device.as_deref() == Some(id.as_str()));
                    *all = rest;
                    mine
                })
            })
            .await
            // Ended: the end of the run gives everything back.
            .unwrap_or_default();
        for w in restore_all(&back) {
            self.log.warn(Some((&self.id, &self.name)), w);
        }
    }

    /// Hands QEMU's user the device files of the host USB devices the guest
    /// waits for: the `usb-host` devices named by vendor and product (from
    /// the configuration, or plugged in by IDs). A device plugged in again
    /// gets a new device file, owned by root; QEMU looks for its devices
    /// every two seconds and connects one once it can open it (after three
    /// failed tries it waits until the device is unplugged). Grants of files
    /// that are gone are dropped. Returns what went wrong.
    pub(super) async fn reconnect_usb(self: &Arc<Self>) -> Vec<String> {
        let Some(ids) = self.run_as.ids() else {
            return Vec::new();
        };
        let wanted: Vec<(String, UsbTarget)> = match self.guest_usb().await {
            Ok(list) => list
                .into_iter()
                .filter_map(|u| {
                    let (vendor, product) = u.ids?;
                    Some((u.id, UsbTarget::Ids { vendor, product }))
                })
                .collect(),
            Err(e) => return vec![format!("读不到接入的 USB 设备：{e}")],
        };
        let root = self.host_root.clone();
        let edited = self
            .edit_record(move |r| {
                r.edit_grants(|all| {
                    all.retain(|g| Path::new(&g.path).exists());
                    let mut plugged = Vec::new();
                    let mut problems = Vec::new();
                    for (id, target) in &wanted {
                        let found = find_usb(&root, target);
                        let nodes: &[HostUsb] = match &found {
                            UsbMatch::None => &[],
                            UsbMatch::One(u) => std::slice::from_ref(u),
                            UsbMatch::Several(all) => all,
                        };
                        // Handed over already: QEMU has it, or soon will.
                        if nodes.iter().any(|u| all.iter().any(|g| g.path == u.node)) {
                            continue;
                        }
                        match found {
                            UsbMatch::None => {}
                            UsbMatch::One(u) => match grant(&u.node, ids) {
                                Ok(Some(g)) => {
                                    all.push(Grant {
                                        device: Some(id.clone()),
                                        ..g
                                    });
                                    plugged.push(format!("{}（{id}）", target.describe()));
                                }
                                // Another VM's QEMU has it.
                                Ok(None) => {}
                                Err(e) => problems.push(format!("{}：{e}", u.node)),
                            },
                            UsbMatch::Several(several) => problems.push(format!(
                                "宿主机上有 {} 个 {}（{}），不知道该交哪个，一个都没交：拔掉多余的，或者按总线和地址接入",
                                several.len(),
                                target.describe(),
                                usb_places(&several)
                            )),
                        }
                    }
                    (plugged, problems)
                })
            })
            .await;
        // Ended: nothing to reconnect.
        let Ok((plugged, problems)) = edited else {
            return Vec::new();
        };
        for d in plugged {
            self.log.info(
                Some((&self.id, &self.name)),
                format!("USB 设备 {d} 插回了，已交给 QEMU，它会自动连上"),
            );
        }
        problems
    }
}
