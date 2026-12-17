//! Helpers that add QEMU arguments and devices to the plan.

use super::*;

impl Builder<'_> {
    pub(super) fn host_change(&mut self, id: impl Into<String>, change: HostChange) {
        self.host_changes.push(HostChangeEntry {
            id: id.into(),
            source: "kiln".into(),
            change,
        });
    }

    pub(super) fn arg(&mut self, id: impl Into<String>, flag: &str, value: Opts) -> &mut Arg {
        self.head.push(Arg::new(id, flag, Some(value)));
        self.head.last_mut().expect("just pushed")
    }

    pub(super) fn flag(&mut self, flag: &str) {
        self.head
            .push(Arg::new(flag.trim_start_matches('-'), flag, None));
    }

    pub(super) fn device(&mut self, id: &str, opts: Opts) {
        self.devices.push(Arg::new(id, "-device", Some(opts)));
    }

    pub(super) fn device_kind(&mut self, kind: &str, id: &str, opts: Opts) {
        self.devices.push(Arg::new(
            format!("{kind}:{id}"),
            &format!("-{kind}"),
            Some(opts),
        ));
    }

    /// Allocates a PCIe root port and returns its ID. Ports sit on pcie.0
    /// from slot 0x02, eight functions per slot.
    pub(super) fn root_port(&mut self) -> String {
        let n = self.ports.len();
        let id = format!("kiln-rp{n}");
        let mut o = Opts::head("pcie-root-port")
            .kv("id", &id)
            .kv("bus", "pcie.0")
            .kv("chassis", n + 1)
            .kv("port", format!("0x{:x}", 0x10 + n))
            .kv("addr", format!("0x{:x}.{}", 2 + n / 8, n % 8));
        if n.is_multiple_of(8) {
            o = o.kv("multifunction", "on");
        }
        self.ports.push(Arg::new(id.clone(), "-device", Some(o)));
        id
    }

    pub(super) fn machine(&self) -> &str {
        self.spec.qemu.machine.as_deref().unwrap_or("q35")
    }

    pub(super) fn extra_args(&mut self) {
        let mut it = self.spec.qemu.extra_args.iter().peekable();
        let mut n = 0;
        while let Some(tok) = it.next() {
            if !tok.starts_with('-') {
                self.notes.error(
                    "qemu.extra_args",
                    format!("qemu.extra_args 里的「{tok}」前面缺少选项名"),
                );
                continue;
            }
            let value = it.next_if(|v| !v.starts_with('-')).map(|v| Opts::parse(v));
            let mut a = Arg::new(format!("extra:{n}"), tok, value);
            a.source = "config".into();
            self.tail.push(a);
            n += 1;
        }
        if n > 0 {
            self.notes
                .info("qemu.extra_args", format!("附加了 {n} 个自定义 QEMU 参数"));
        }
    }
}
