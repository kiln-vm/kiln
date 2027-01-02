//! The computer the guest sees, read back from the finished QEMU arguments:
//! Kiln's values, the user's edits and whatever plugins made of them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::Plan;
use crate::qemu::{OptValue, Opts};

/// One part of the computer. What no argument sets is left out; the guest
/// then sees QEMU's default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct GuestPart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    /// Product name, or the model of a disk or memory module.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
}

/// The computer the guest sees: its brand, models and numbers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct GuestIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
    pub system: GuestPart,
    /// The product family the system belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    pub board: GuestPart,
    pub chassis: GuestPart,
    pub bios: GuestPart,
    pub memory: GuestPart,
    /// Device ID → drive with a serial number.
    pub disks: BTreeMap<String, GuestPart>,
    /// Network adapter ID → MAC.
    pub macs: BTreeMap<String, String>,
}

/// Sets `field` when `opts` has `key`: of several arguments QEMU takes the
/// last value.
fn update(field: &mut Option<String>, opts: &Opts, key: &str) {
    if let Some(v) = opts.get(key) {
        *field = Some(v.to_string());
    }
}

impl GuestPart {
    fn update(&mut self, opts: &Opts, manufacturer: &str, product: &str) {
        update(&mut self.manufacturer, opts, manufacturer);
        update(&mut self.product, opts, product);
        update(&mut self.version, opts, "version");
        update(&mut self.serial, opts, "serial");
    }
}

impl GuestIdentity {
    fn smbios(&mut self, opts: &Opts) {
        match opts.get("type") {
            Some("0") => self.bios.update(opts, "vendor", "product"),
            Some("1") => {
                self.system.update(opts, "manufacturer", "product");
                update(&mut self.family, opts, "family");
                update(&mut self.uuid, opts, "uuid");
            }
            Some("2") => self.board.update(opts, "manufacturer", "product"),
            Some("3") => self.chassis.update(opts, "manufacturer", "product"),
            Some("17") => self.memory.update(opts, "manufacturer", "part"),
            _ => {}
        }
    }

    fn device(&mut self, id: &str, opts: &Opts) {
        if let Some(mac) = opts.get("mac") {
            self.macs.insert(id.to_string(), mac.to_string());
        }
        if opts.get("serial").is_some() {
            let mut disk = GuestPart::default();
            // SCSI disks have a product, the others a model.
            disk.update(opts, "vendor", "product");
            update(&mut disk.product, opts, "model");
            self.disks.insert(id.to_string(), disk);
        }
    }

    /// The numbers that tell this computer from others of its model, each
    /// with what it belongs to.
    pub fn numbers(&self) -> Vec<(String, &str)> {
        let fixed = [
            ("uuid", &self.uuid),
            ("serial", &self.system.serial),
            ("board serial", &self.board.serial),
            ("chassis serial", &self.chassis.serial),
            ("memory serial", &self.memory.serial),
        ];
        let fixed = fixed
            .into_iter()
            .filter_map(|(what, v)| Some((what.to_string(), v.as_deref()?)));
        let disks = self
            .disks
            .iter()
            .filter_map(|(id, d)| Some((format!("{id} serial"), d.serial.as_deref()?)));
        let macs = self
            .macs
            .iter()
            .map(|(id, mac)| (format!("{id} mac"), mac.as_str()));
        fixed.chain(disks).chain(macs).collect()
    }
}

impl Plan {
    /// The computer the guest sees when QEMU gets these arguments.
    pub fn guest_identity(&self) -> GuestIdentity {
        let mut guest = GuestIdentity::default();
        for arg in &self.qemu.args {
            let Some(opts) = &arg.value else { continue };
            match arg.flag.as_str() {
                "-uuid" => {
                    if let Some(uuid) = opts.first().and_then(OptValue::text) {
                        guest.uuid = Some(uuid.to_string());
                    }
                }
                "-smbios" => guest.smbios(opts),
                "-device" => guest.device(&arg.id, opts),
                _ => {}
            }
        }
        guest
    }
}
