//! Vendor and device names from the pci.ids database (hwdata), for display
//! only: nothing is decided by them.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use crate::PciDevice;

/// Where distributions keep pci.ids, relative to the host root.
const PLACES: &[&str] = &["usr/share/hwdata/pci.ids", "usr/share/misc/pci.ids"];

/// Fills `vendor_name` and `device_name` of `devices` when the database is
/// there. Only the IDs present are kept while reading.
pub fn fill(root: &Path, devices: &mut [PciDevice]) {
    if devices.is_empty() {
        return;
    }
    let Some(text) = PLACES
        .iter()
        .find_map(|p| fs::read(root.join(p)).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
    else {
        return;
    };
    let id = |s: &str| s.trim_start_matches("0x").to_ascii_lowercase();
    let wanted: HashSet<String> = devices.iter().map(|d| id(&d.vendor)).collect();
    let (vendors, products) = parse(&text, &wanted);
    for d in devices {
        let v = id(&d.vendor);
        d.vendor_name = vendors.get(&v).cloned();
        d.device_name = products.get(&(v, id(&d.device))).cloned();
    }
}

type Names = (HashMap<String, String>, HashMap<(String, String), String>);

fn parse(text: &str, wanted: &HashSet<String>) -> Names {
    let mut vendors = HashMap::new();
    let mut products = HashMap::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        // The device classes come after every vendor.
        if line.starts_with("C ") {
            break;
        }
        if let Some(rest) = line.strip_prefix('\t') {
            // Subsystems (two tabs) are not used.
            if rest.starts_with('\t') {
                continue;
            }
            if let (Some(v), Some((dev, name))) = (&current, split(rest)) {
                products.insert((v.clone(), dev), name);
            }
        } else if let Some((v, name)) = split(line) {
            if wanted.contains(&v) {
                vendors.insert(v.clone(), name);
                current = Some(v);
            } else {
                current = None;
            }
        }
    }
    (vendors, products)
}

/// `10de  NVIDIA Corporation` → (`10de`, `NVIDIA Corporation`).
fn split(line: &str) -> Option<(String, String)> {
    let (id, name) = line.split_once("  ")?;
    let id = id.trim();
    (id.len() == 4 && id.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| (id.to_ascii_lowercase(), name.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDS: &str = "# comment\n\
10de  NVIDIA Corporation\n\
\t28e0  AD107M [GeForce RTX 4060 Max-Q / Mobile]\n\
\t\t17aa 3c9f  Some laptop\n\
\t22be  AD107 High Definition Audio Controller\n\
1022  Advanced Micro Devices, Inc. [AMD]\n\
\t14d8  Raphael/Granite Ridge Root Complex\n\
C 03  Display controller\n\
\t00  VGA compatible controller\n";

    fn dev(vendor: &str, device: &str) -> PciDevice {
        PciDevice {
            vendor: vendor.into(),
            device: device.into(),
            ..PciDevice::default()
        }
    }

    #[test]
    fn names_present_devices() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("usr/share/hwdata/pci.ids");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, IDS).unwrap();
        let mut devs = vec![
            dev("0x10de", "0x28e0"),
            dev("0x10de", "0x9999"),
            dev("0x8086", "0x0001"),
        ];
        fill(dir.path(), &mut devs);
        assert_eq!(devs[0].vendor_name.as_deref(), Some("NVIDIA Corporation"));
        assert_eq!(
            devs[0].device_name.as_deref(),
            Some("AD107M [GeForce RTX 4060 Max-Q / Mobile]")
        );
        assert_eq!(devs[1].device_name, None);
        assert_eq!(devs[2].vendor_name, None);
    }

    #[test]
    fn no_database_no_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut devs = vec![dev("0x10de", "0x28e0")];
        fill(dir.path(), &mut devs);
        assert_eq!(devs[0].vendor_name, None);
    }
}
