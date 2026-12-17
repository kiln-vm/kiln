//! Disks and their IO threads.

use super::*;

impl Builder<'_> {
    pub(super) fn disks(&mut self, identity: &ResolvedIdentity) {
        let mut sata = 0usize;
        for (i, d) in self.spec.disks.iter().enumerate() {
            let id = disk_id(d, i);
            let cdrom = d.media == DiskMedia::Cdrom;
            let format = d
                .format
                .or_else(|| guess_format(&d.path))
                .unwrap_or(DiskFormat::Raw);
            let readonly = d.readonly || cdrom;
            let bus = if cdrom {
                DiskBus::Sata
            } else {
                d.bus.unwrap_or(if self.windows {
                    DiskBus::Nvme
                } else {
                    DiskBus::Virtio
                })
            };
            let (direct, no_flush) = match d.cache {
                DiskCache::None => ("on", "off"),
                DiskCache::Writeback => ("off", "off"),
                DiskCache::Unsafe => ("off", "on"),
            };
            let aio = match d.aio {
                DiskAio::IoUring => "io_uring",
                DiskAio::Native => "native",
                DiskAio::Threads => "threads",
            };
            let file_node = format!("{id}-file");
            let fmt_node = format!("{id}-fmt");
            let protocol = if d.path.starts_with("/dev/") {
                "host_device"
            } else {
                "file"
            };
            let ro = if readonly { "on" } else { "off" };
            let discard = if d.discard && !readonly {
                "unmap"
            } else {
                "ignore"
            };
            self.device_kind(
                "blockdev",
                &file_node,
                Opts::empty()
                    .kv("driver", protocol)
                    .kv("node-name", &file_node)
                    .kv("filename", &d.path)
                    .kv("cache.direct", direct)
                    .kv("cache.no-flush", no_flush)
                    .kv("aio", aio)
                    .kv("discard", discard)
                    .kv("read-only", ro),
            );
            let fmt_driver = match format {
                DiskFormat::Qcow2 => "qcow2",
                DiskFormat::Raw => "raw",
            };
            self.device_kind(
                "blockdev",
                &fmt_node,
                Opts::empty()
                    .kv("driver", fmt_driver)
                    .kv("node-name", &fmt_node)
                    .kv("file", &file_node)
                    .kv("cache.direct", direct)
                    .kv("cache.no-flush", no_flush)
                    .kv("discard", discard)
                    .kv("read-only", ro),
            );
            let iothread = match (bus, d.iothread) {
                (DiskBus::Virtio, Switch::Auto | Switch::On) => {
                    let io = format!("kiln-io-{id}");
                    self.device_kind("object", &io, Opts::head("iothread").kv("id", &io));
                    self.iothreads += 1;
                    Some(io)
                }
                (_, Switch::On) => {
                    self.notes.error(
                        "disk.iothread_bus",
                        format!("磁盘 {id} 不是 virtio 磁盘，只有 virtio 磁盘能用 IO 线程"),
                    );
                    None
                }
                _ => None,
            };
            let serial = identity.disk_serials.get(&id).cloned();
            let opts = match bus {
                DiskBus::Nvme => {
                    let rp = self.root_port();
                    Opts::head("nvme")
                        .kv("id", &id)
                        .kv("drive", &fmt_node)
                        .kv_opt("serial", serial)
                        .kv("bus", rp)
                }
                DiskBus::Virtio => {
                    let rp = self.root_port();
                    Opts::head("virtio-blk-pci")
                        .kv("id", &id)
                        .kv("drive", &fmt_node)
                        .kv_opt("iothread", iothread)
                        .kv_opt("serial", serial)
                        .kv("bus", rp)
                }
                DiskBus::Sata => {
                    if sata >= SATA_PORTS {
                        self.notes
                            .error("disk.sata_full", format!("SATA 设备超过 {SATA_PORTS} 个"));
                    }
                    let port = format!("ide.{sata}");
                    sata += 1;
                    let driver = if cdrom { "ide-cd" } else { "ide-hd" };
                    Opts::head(driver)
                        .kv("id", &id)
                        .kv("drive", &fmt_node)
                        .kv_opt("serial", serial)
                        .kv("bus", port)
                }
            };
            self.device(&id, opts.kv_opt("bootindex", d.boot));
        }
    }

    /// Says where the disks' IO threads run.
    pub(super) fn iothread_note(&mut self, placement: &Placement) {
        if self.iothreads == 0 {
            if self.spec.cpu.iothread_cpus.is_some() {
                self.notes.warn(
                    "placement.iothread_unused",
                    "这台虚拟机没有 IO 线程（只有 virtio 磁盘有），cpu.iothread_cpus 不起作用",
                );
            }
            return;
        }
        let place = match (&placement.iothreads, &placement.pool, &placement.emulator) {
            (Some(list), ..) => format!("CPU {list}（来自 cpu.iothread_cpus）"),
            (None, Some(pool), _) => format!("共享池 CPU {pool}，和其他线程一起浮动"),
            (None, None, Some(emu)) => format!("CPU {emu}，和 QEMU 的其他线程在一起"),
            (None, None, None) => "宿主机调度的任意 CPU".into(),
        };
        self.notes.info(
            "placement.iothreads",
            format!(
                "{} 个 virtio 磁盘各有一个 IO 线程，运行在{place}",
                self.iothreads
            ),
        );
    }
}
