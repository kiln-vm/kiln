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

impl Machine {
    /// USB devices plugged into the guest.
    pub async fn usb_list(&self) -> Result<Vec<UsbAttached>, String> {
        const PERIPHERALS: &str = "/machine/peripheral";
        let children = self
            .qmp
            .qom_list(PERIPHERALS)
            .await
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for c in children.iter().filter(|c| c.kind == "child<usb-host>") {
            let path = format!("{PERIPHERALS}/{}", c.name);
            let number = async |prop: &str| -> Result<Option<u32>, String> {
                let v = self
                    .qmp
                    .qom_get(&path, prop)
                    .await
                    .map_err(|e| e.to_string())?;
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
    pub async fn usb_attach(&self, target: UsbTarget) -> Result<String, String> {
        let id = target.device_id();
        if self.usb_list().await?.iter().any(|u| u.id == id) {
            return Err(format!("这个 USB 设备已经接入（{id}）"));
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
            let mut o = kiln_plan::qemu::Opts::empty();
            for k in ["hostbus", "hostaddr", "vendorid", "productid"] {
                if let Some(v) = args.get(k).and_then(|v| v.as_u64()) {
                    o = o.kv(k, v);
                }
            }
            for node in usb_nodes(&o) {
                match grant(&node, ids) {
                    Ok(Some(mut g)) => {
                        g.device = Some(id.clone());
                        granted.push(g);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        restore_all(&granted);
                        return Err(e);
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
            Err(kiln_qmp::Error::Command { desc, .. }) if desc.contains(USB_BUS) => Err(
                "这台虚拟机没有 USB 控制器（配置里 [controllers] usb = false），不能接入 USB 设备"
                    .into(),
            ),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Unplugs USB device `id` from the guest and waits until it is gone.
    pub async fn usb_detach(&self, id: &str) -> Result<(), String> {
        if !self.usb_list().await?.iter().any(|u| u.id == id) {
            return Err(format!("没有 ID 为 {id} 的 USB 设备"));
        }
        let mut deleted = self.deleted.subscribe();
        self.qmp.device_del(id).await.map_err(|e| e.to_string())?;
        let gone = async {
            loop {
                match deleted.recv().await {
                    Ok(d) if d == id => return Ok(()),
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err("虚拟机已经停止".to_string());
                    }
                }
            }
        };
        timeout(DETACH_WAIT, gone)
            .await
            .map_err(|_| format!("USB 设备 {id} 在 {} 秒内没有移除", DETACH_WAIT.as_secs()))??;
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
