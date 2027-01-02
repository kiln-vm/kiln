//! The hardware identity the guest sees.

use super::*;

impl Builder<'_> {
    pub(super) fn identity(&mut self) -> ResolvedIdentity {
        let id = &self.spec.identity;
        let (seed, temporary) = match id.seed.as_deref().map(str::parse::<Seed>) {
            Some(Ok(s)) => (s, false),
            _ => {
                self.notes.warn("identity.no_seed", "配置里没有身份种子，序列号、UUID、MAC 是临时值；保存配置时 Kiln 会补上种子（已保存过的虚拟机沿用原来的种子）");
                (Seed::from_bytes([0; 32]), true)
            }
        };
        let d = Deriver::new(seed);
        let mut macs = BTreeMap::new();
        for (i, n) in self.spec.networks.iter().enumerate() {
            let nid = net_id(n, i);
            let mac = n
                .mac
                .clone()
                .unwrap_or_else(|| d.mac(&format!("mac:{nid}")));
            macs.insert(nid, mac);
        }
        let mut disk_serials = BTreeMap::new();
        for (i, disk) in self.spec.disks.iter().enumerate() {
            if disk.media == DiskMedia::Disk {
                let did = disk_id(disk, i);
                let serial = disk
                    .serial
                    .clone()
                    .unwrap_or_else(|| d.serial(&format!("disk:{did}"), 16));
                disk_serials.insert(did, serial);
            }
        }
        ResolvedIdentity {
            uuid: id.uuid.clone().unwrap_or_else(|| d.uuid()),
            serial: id.serial.clone().unwrap_or_else(|| d.serial("serial", 12)),
            board_serial: id
                .board_serial
                .clone()
                .unwrap_or_else(|| d.serial("board-serial", 12)),
            macs,
            disk_serials,
            brand: id.brand.clone(),
            temporary,
        }
    }
}
