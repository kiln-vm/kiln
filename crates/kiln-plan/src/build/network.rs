//! Network adapters.

use super::*;

impl Builder<'_> {
    pub(super) fn networks(&mut self, identity: &ResolvedIdentity) {
        let mut seen_macs = BTreeSet::new();
        for (i, n) in self.spec.networks.iter().enumerate() {
            let id = net_id(n, i);
            if !n.enable {
                self.notes
                    .info("network.disabled", format!("网卡 {id} 已停用，不加入"));
                continue;
            }
            let mac = identity.macs.get(&id).cloned().unwrap_or_default();
            if !seen_macs.insert(mac.clone()) {
                self.notes
                    .error("network.duplicate_mac", format!("MAC {mac} 重复"));
            }
            let backend = match n.mode {
                NetMode::User => {
                    let mut o = Opts::head("user").kv("id", &id);
                    for f in n.forward.iter().filter_map(|f| parse_forward(f).ok()) {
                        let proto = match f.protocol {
                            Protocol::Tcp => "tcp",
                            Protocol::Udp => "udp",
                        };
                        o = o.kv(
                            "hostfwd",
                            format!("{proto}:{}:{}-:{}", f.host_addr, f.host_port, f.guest_port),
                        );
                    }
                    o
                }
                NetMode::Bridge => {
                    let br = n.bridge.clone().unwrap_or_default();
                    let allowed = self.host.bridge_allow.iter().any(|a| a == "*" || *a == br);
                    if !allowed {
                        self.notes.warn(
                            "network.bridge_not_allowed",
                            format!("/etc/qemu/bridge.conf 没有允许网桥 {br}（需要一行 allow {br}），qemu-bridge-helper 会拒绝"),
                        );
                    }
                    Opts::head("bridge").kv("id", &id).kv("br", br)
                }
                NetMode::Tap => Opts::head("tap")
                    .kv("id", &id)
                    .kv("ifname", n.tap.clone().unwrap_or_default())
                    .kv("script", "no")
                    .kv("downscript", "no"),
            };
            self.device_kind("netdev", &id, backend);
            let model = match n.model.unwrap_or(if self.windows {
                NicModel::E1000e
            } else {
                NicModel::Virtio
            }) {
                NicModel::Virtio => "virtio-net-pci",
                NicModel::E1000e => "e1000e",
            };
            let rp = self.root_port();
            self.device(
                &id,
                Opts::head(model)
                    .kv("id", &id)
                    .kv("netdev", &id)
                    .kv("mac", mac)
                    .kv("bus", rp),
            );
        }
    }
}
