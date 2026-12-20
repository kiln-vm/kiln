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
                    // Only checked when the host was probed for bridges
                    // (older host snapshots have none listed).
                    let probed = !self.host.bridges.is_empty();
                    if probed && !self.host.bridges.iter().any(|b| b.name == br) {
                        self.notes.warn(
                            "network.bridge_missing",
                            format!("宿主机上没有网桥 {br}，启动会失败；先建好网桥，或改用 NAT"),
                        );
                    } else if probed && self.host.bridges.iter().any(|b| b.name == br && !b.up) {
                        self.notes.info(
                            "network.bridge_down",
                            format!("网桥 {br} 没有启用（down），客户机会连不上网"),
                        );
                    }
                    if self.host.bridge_deny.iter().any(|a| a == "*" || *a == br) {
                        self.notes.error(
                            "network.bridge_denied",
                            format!(
                                "/etc/qemu/bridge.conf 用 deny 禁止了网桥 {br}，kilnd 会拒绝接入"
                            ),
                        );
                    } else if !self.host.bridge_allowed(&br) {
                        self.notes.error(
                            "network.bridge_not_allowed",
                            format!("/etc/qemu/bridge.conf 没有允许网桥 {br}（需要一行 allow {br}），kilnd 会拒绝接入"),
                        );
                    }
                    let tap = self.resource(Resource::Tap {
                        id: ResourceId::kiln(format!("tap:{id}")),
                        bridge: Some(br),
                        ifname: None,
                    });
                    Opts::head("tap").kv("id", &id).kv_ref("fd", tap)
                }
                NetMode::Tap => {
                    let tap = self.resource(Resource::Tap {
                        id: ResourceId::kiln(format!("tap:{id}")),
                        bridge: None,
                        ifname: Some(n.tap.clone().unwrap_or_default()),
                    });
                    Opts::head("tap").kv("id", &id).kv_ref("fd", tap)
                }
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
