//! Passed-through PCI and USB devices, the USB controller and the display.

use super::*;

impl Builder<'_> {
    pub(super) fn passthrough(&mut self) {
        if self.spec.pci.is_empty() {
            return;
        }
        if !self.host.iommu.enabled {
            self.notes.error(
                "pci.no_iommu",
                "宿主机没有启用 IOMMU，无法直通 PCI 设备；请在 BIOS 打开 IOMMU（AMD-Vi / VT-d）",
            );
        }
        let wanted: Vec<(String, Option<String>)> = self
            .spec
            .pci
            .iter()
            .filter_map(|p| Some((normalize_pci_address(&p.address)?, p.rom.clone())))
            .collect();
        let wanted_set: BTreeSet<&str> = wanted.iter().map(|w| w.0.as_str()).collect();

        // Group functions of one physical slot so they stay one
        // multi-function device in the guest.
        let mut slots: Vec<(String, Vec<Function>)> = Vec::new();
        for (addr, rom) in &wanted {
            let slot = addr
                .rsplit_once('.')
                .map(|(s, _)| s.to_string())
                .unwrap_or_default();
            match slots.iter_mut().find(|s| s.0 == slot) {
                Some(s) => s.1.push((addr.clone(), rom.clone())),
                None => slots.push((slot, vec![(addr.clone(), rom.clone())])),
            }
        }

        let mut checked_groups = BTreeSet::new();
        for (_, mut funcs) in slots {
            funcs.sort();
            let rp = self.root_port();
            let multi = funcs.len() > 1;
            for (guest_fn, (addr, rom)) in funcs.iter().enumerate() {
                let dev: Option<&PciDevice> = self.host.pci.iter().find(|d| d.address == *addr);
                match dev {
                    None => self
                        .notes
                        .error("pci.not_found", format!("宿主机上没有 PCI 设备 {addr}")),
                    Some(dev) => {
                        if dev.base_class() == Some(0x06) {
                            self.notes
                                .error("pci.bridge", format!("{addr} 是桥设备，不能直通"));
                        }
                        let forced = self.spec.pci.iter().any(|p| {
                            p.force
                                && normalize_pci_address(&p.address).as_deref()
                                    == Some(addr.as_str())
                        });
                        if !dev.host_use.is_empty() {
                            let why: Vec<String> =
                                dev.host_use.iter().map(|u| u.to_string()).collect();
                            let why = why.join("；");
                            let services = &self.spec.lifecycle.services;
                            if forced {
                                self.notes.warn(
                                    "pci.host_in_use",
                                    format!("{addr} 宿主机正在用（{why}），按 force = true 强制直通；虚拟机运行期间宿主机会失去它"),
                                );
                            } else if !services.is_empty() {
                                // They may be what makes the host let go
                                // of it; kiln-exec looks again before it
                                // takes the device.
                                self.notes.warn(
                                    "pci.host_in_use",
                                    format!(
                                        "{addr} 宿主机正在用（{why}）。启动时先打开服务 {}，之后宿主机还在用它就不启动",
                                        services.join("、")
                                    ),
                                );
                            } else {
                                self.notes.error(
                                    "pci.host_in_use",
                                    format!("{addr} 宿主机正在用（{why}），不能直通。先让宿主机不再用它；确定要直通可以在这条 [[pci]] 里写 force = true"),
                                );
                            }
                        }
                        if dev.boot_vga {
                            self.notes.warn(
                                "pci.boot_vga",
                                format!(
                                    "{addr} 是宿主机的启动显卡，直通后宿主机会失去这块屏幕的显示"
                                ),
                            );
                        }
                        if let Some(g) = dev.iommu_group
                            && checked_groups.insert(g)
                        {
                            // One resource per group: its device file is
                            // what QEMU's user gets.
                            self.resource(Resource::VfioGroup {
                                id: ResourceId::kiln(format!("vfio:group{g}")),
                                group: g,
                            });
                            let missing: Vec<&str> = self
                                .host
                                .pci
                                .iter()
                                .filter(|o| {
                                    o.iommu_group == Some(g) && o.base_class() != Some(0x06)
                                })
                                .map(|o| o.address.as_str())
                                .filter(|a| !wanted_set.contains(a))
                                .collect();
                            if !missing.is_empty() {
                                self.notes.error(
                                    "pci.group_incomplete",
                                    format!("{addr} 所在的 IOMMU 组 {g} 里还有 {}，同组设备必须一起直通", missing.join("、")),
                                );
                            }
                        } else if dev.iommu_group.is_none() && self.host.iommu.enabled {
                            self.notes
                                .error("pci.no_group", format!("{addr} 不在任何 IOMMU 组里"));
                        }
                        if dev.driver.as_deref() != Some("vfio-pci") {
                            self.host_change(
                                format!("vfio:{addr}"),
                                HostChange::VfioBind {
                                    address: addr.clone(),
                                    from_driver: dev.driver.clone(),
                                    force: forced,
                                },
                            );
                        }
                    }
                }
                let id = format!("kiln-hostdev-{}", addr.replace([':', '.'], "-"));
                let mut o = Opts::head("vfio-pci")
                    .kv("host", addr)
                    .kv("id", &id)
                    .kv("bus", &rp)
                    .kv("addr", format!("0x0.{guest_fn}"));
                if multi && guest_fn == 0 {
                    o = o.kv("multifunction", "on");
                }
                if let Some(rom) = rom {
                    let file = self.resource(Resource::File {
                        id: ResourceId::kiln(format!("file:rom-{addr}")),
                        path: rom.clone(),
                    });
                    o = o.kv_ref("romfile", file);
                }
                self.device(&id, o);
            }
        }
    }

    /// The xHCI controller: always there unless switched off, so USB
    /// devices can be plugged in while the VM runs.
    pub(super) fn usb_controller(&mut self) {
        if !self.spec.controllers.usb {
            return;
        }
        let rp = self.root_port();
        self.device(
            UsbBus::Xhci.controller(),
            Opts::head("qemu-xhci")
                .kv("id", UsbBus::Xhci.controller())
                .kv("p2", 8)
                .kv("p3", 8)
                .kv("bus", rp),
        );
    }

    pub(super) fn usb_devices(&mut self) {
        let mut ports = BTreeMap::new();
        for (i, u) in self.spec.usb.iter().enumerate() {
            let id = usb_id(u, i);
            let (Ok(vendor), Ok(product)) = (u.vendor.parse::<UsbId>(), u.product.parse::<UsbId>())
            else {
                continue;
            };
            let present = self
                .host
                .usb
                .iter()
                .filter(|h| h.vendor.parse() == Ok(vendor) && h.product.parse() == Ok(product))
                .count();
            if present == 0 {
                if u.optional {
                    self.notes.info(
                        "usb.absent_optional",
                        format!("USB 设备 {vendor}:{product}（{id}）未插入，按可选设备跳过"),
                    );
                    continue;
                }
                self.notes.warn(
                    "usb.absent",
                    format!("USB 设备 {vendor}:{product}（{id}）未插入，插入后 QEMU 会自动连接"),
                );
            } else if present > 1 {
                self.notes.warn(
                    "usb.ambiguous",
                    format!(
                        "宿主机上有 {present} 个 {vendor}:{product} 设备，不知道该交哪个，一个都不会交给虚拟机：拔掉多余的再启动，或者启动后按总线和地址接入"
                    ),
                );
            }
            if let Some(port) = &u.port
                && let Some(other) = ports.insert(port.clone(), id.clone())
            {
                self.notes.error(
                    "usb.port_conflict",
                    format!("{id} 和 {other} 都指定了端口 {port}"),
                );
            }
            self.resource(Resource::UsbDevice {
                id: ResourceId::kiln(format!("usb:{id}")),
                vendor,
                product,
            });
            let o = Opts::head("usb-host")
                .kv("id", &id)
                .kv("bus", UsbBus::Xhci.name())
                .kv("vendorid", vendor)
                .kv("productid", product)
                .kv_opt("port", u.port.clone());
            self.device(&id, o);
        }
        if self.spec.display.kind == DisplayKind::Vnc && self.spec.display.tablet {
            self.device(
                "kiln-tablet",
                Opts::head("usb-tablet")
                    .kv("id", "kiln-tablet")
                    .kv("bus", UsbBus::Xhci.name()),
            );
        }
    }

    pub(super) fn display(&mut self) {
        let d = &self.spec.display;
        if d.kind == DisplayKind::None {
            let gpu = self.spec.pci.iter().any(|p| {
                normalize_pci_address(&p.address)
                    .and_then(|a| self.host.pci.iter().find(|h| h.address == a))
                    .is_some_and(|h| h.base_class() == Some(0x03))
            });
            if !gpu {
                self.notes
                    .warn("display.none", "没有虚拟显示，也没有直通显卡，将看不到画面");
            }
            return;
        }
        let res = d.resolution.as_deref().and_then(parse_resolution);
        let vga = d.vga.unwrap_or(if self.windows {
            VgaModel::Std
        } else {
            VgaModel::Virtio
        });
        let mut o = match vga {
            VgaModel::Std => Opts::head("VGA").kv("id", "kiln-vga").kv("vgamem_mb", 32),
            VgaModel::Virtio => Opts::head("virtio-vga").kv("id", "kiln-vga"),
            VgaModel::Bochs => Opts::head("bochs-display")
                .kv("id", "kiln-vga")
                .kv("vgamem", "32M"),
        };
        if let Some((w, h)) = res {
            o = o.kv("xres", w).kv("yres", h);
        }
        self.device("kiln-vga", o.kv("bus", "pcie.0").kv("addr", "0x1"));
        let sock = self.resource(Resource::Socket {
            id: ResourceId::kiln(VNC),
            uri: true,
        });
        self.tail
            .push(Arg::new("vnc", "-vnc", Some(Opts::head_ref(sock))));
    }
}
