//! USB devices plugged into a running VM and taken out again.

use super::*;

/// How long a USB device gets to leave the guest after `device_del`.
pub(super) const DETACH_WAIT: Duration = Duration::from_secs(10);

/// The bus USB devices are plugged into: the planner's xHCI controller.
pub(super) const USB_BUS: &str = "kiln-xhci.0";

/// A host USB device to plug into a running VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbTarget {
    /// Exactly this device: bus number and device address, as `lsusb`
    /// shows them. It does not come back by itself after a replug.
    Address { bus: u32, addr: u32 },
    /// The device with these IDs; QEMU reconnects it when it is plugged in
    /// again.
    Ids { vendor: u16, product: u16 },
}

impl UsbTarget {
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

impl Machine {
    /// USB devices plugged into the guest.
    pub async fn usb_list(&self) -> Result<Vec<UsbAttached>, kiln_qmp::Error> {
        const PERIPHERALS: &str = "/machine/peripheral";
        let children = self.qmp.qom_list(PERIPHERALS).await?;
        let mut out = Vec::new();
        for c in children.iter().filter(|c| c.kind == "child<usb-host>") {
            let path = format!("{PERIPHERALS}/{}", c.name);
            let number = async |prop: &str| -> Result<Option<u32>, kiln_qmp::Error> {
                let v = self.qmp.qom_get(&path, prop).await?;
                Ok(v.as_u64().filter(|n| *n != 0).map(|n| n as u32))
            };
            let (bus, addr) = (number("hostbus").await?, number("hostaddr").await?);
            let (vendor, product) = (number("vendorid").await?, number("productid").await?);
            out.push(UsbAttached {
                id: c.name.clone(),
                bus,
                addr,
                vendor: vendor.map(|v| format!("0x{v:04x}")),
                product: product.map(|p| format!("0x{p:04x}")),
            });
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// Plugs a host USB device into the guest; returns its device ID. Only
    /// for this run: the configuration is not changed.
    pub async fn usb_attach(&self, target: UsbTarget) -> Result<String, UsbError> {
        let id = target.device_id();
        if self.usb_list().await?.iter().any(|u| u.id == id) {
            return Err(UsbError::AlreadyAttached(id));
        }
        let mut args = serde_json::json!({ "driver": "usb-host", "id": id, "bus": USB_BUS });
        match target {
            UsbTarget::Address { bus, addr } => {
                args["hostbus"] = bus.into();
                args["hostaddr"] = addr.into();
            }
            UsbTarget::Ids { vendor, product } => {
                args["vendorid"] = vendor.into();
                args["productid"] = product.into();
            }
        }
        // QEMU's user has to be able to open the device file.
        let mut granted = Vec::new();
        if let Some(ids) = self.run_as.ids() {
            for node in usb_nodes(&target) {
                match grant(&node, ids) {
                    Ok(Some(mut g)) => {
                        g.device = Some(id.clone());
                        granted.push(g);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        restore_all(&granted);
                        return Err(UsbError::Grant(e));
                    }
                }
            }
        }
        let added = self.qmp.device_add(args).await;
        if added.is_err() {
            restore_all(&granted);
        } else {
            self.grants.lock().unwrap().extend(granted);
        }
        match added {
            Ok(()) => Ok(id),
            // QEMU names the missing bus.
            Err(kiln_qmp::Error::Command { class, desc, .. })
                if class == "GenericError" && desc.contains(USB_BUS) =>
            {
                Err(UsbError::NoController)
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Unplugs USB device `id` from the guest and waits until it is gone.
    pub async fn usb_detach(&self, id: &str) -> Result<(), UsbError> {
        if !self.usb_list().await?.iter().any(|u| u.id == id) {
            return Err(UsbError::NotAttached(id.to_string()));
        }
        let mut deleted = self.deleted.subscribe();
        self.qmp.device_del(id).await?;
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
        let back: Vec<Grant> = {
            let mut all = self.grants.lock().unwrap();
            let (mine, rest) = all.drain(..).partition(|g| g.device.as_deref() == Some(id));
            *all = rest;
            mine
        };
        for w in restore_all(&back) {
            self.log.warn(Some(&self.name), w);
        }
        Ok(())
    }
}
