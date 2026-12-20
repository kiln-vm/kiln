//! Firmware (UEFI or BIOS) and the TPM.

use super::*;

impl Builder<'_> {
    pub(super) fn firmware(&mut self) -> Option<ChosenFirmware> {
        let fw = &self.spec.firmware;
        if fw.kind == FirmwareKind::Bios {
            return None;
        }
        let secure = fw.secure_boot.resolve(self.windows);
        let chosen = if let Some(code) = &fw.code {
            let Some(vars) = fw.vars_template.clone() else {
                self.notes.error(
                    "firmware.no_template",
                    "指定了 firmware.code，也需要指定 firmware.vars_template",
                );
                return None;
            };
            ChosenFirmware {
                code: code.clone(),
                vars,
                secure,
                requires_smm: secure,
            }
        } else {
            let machine = match self.machine() {
                "q35" => "pc-q35-latest".to_string(),
                m => m.to_string(),
            };
            let usable: Vec<&FirmwareDescriptor> = self
                .host
                .firmware
                .iter()
                .filter(|d| {
                    d.interface == FirmwareInterface::Uefi
                        && d.device == "flash"
                        && d.executable.is_some()
                        && d.nvram_template.is_some()
                        && d.supports_machine(&machine)
                        && !["amd-sev-es", "amd-sev-snp", "intel-tdx"]
                            .iter()
                            .any(|f| d.has_feature(f))
                })
                .collect();
            let pick = if secure {
                usable
                    .iter()
                    .find(|d| d.has_feature("secure-boot") && d.has_feature("enrolled-keys"))
                    .or_else(|| usable.iter().find(|d| d.has_feature("secure-boot")))
            } else {
                usable
                    .iter()
                    .find(|d| !d.has_feature("secure-boot"))
                    .or_else(|| usable.first())
            };
            let Some(d) = pick else {
                let what = if secure { "支持安全启动的 " } else { "" };
                self.notes.error(
                    "firmware.not_found",
                    format!("宿主机上没有适用于 {machine} 的{what}UEFI 固件（查找 /usr/share/qemu/firmware 与 /etc/qemu/firmware）；请安装 edk2-ovmf，或在配置里指定 firmware.code"),
                );
                return None;
            };
            if secure && !d.has_feature("enrolled-keys") {
                self.notes.warn(
                    "firmware.no_enrolled_keys",
                    "所选固件支持安全启动，但变量模板没有预置密钥：安全启动处于设置模式，不校验签名。需要真正校验时，请用 firmware.vars_template 指定预置了密钥的模板",
                );
            }
            self.notes.info(
                "firmware.chosen",
                format!("固件：{}（{}）", d.description, d.descriptor),
            );
            ChosenFirmware {
                code: d.executable.clone().expect("filtered"),
                vars: d.nvram_template.clone().expect("filtered"),
                secure: secure && d.has_feature("secure-boot"),
                requires_smm: d.has_feature("requires-smm"),
            }
        };
        let vars = format!("{}/OVMF_VARS.fd", self.state);
        self.prepare.push(Prepare::CopyIfMissing {
            from: chosen.vars.clone(),
            to: vars.clone(),
        });
        self.arg(
            "blockdev:kiln-fw-code",
            "-blockdev",
            Opts::empty()
                .kv("driver", "file")
                .kv("node-name", "kiln-fw-code")
                .kv("filename", &chosen.code)
                .kv("read-only", "on"),
        );
        self.arg(
            "blockdev:kiln-fw-vars",
            "-blockdev",
            Opts::empty()
                .kv("driver", "file")
                .kv("node-name", "kiln-fw-vars")
                .kv("filename", vars),
        );
        if chosen.secure {
            self.arg(
                "global:cfi.pflash01.secure",
                "-global",
                Opts::empty()
                    .kv("driver", "cfi.pflash01")
                    .kv("property", "secure")
                    .kv("value", "on"),
            );
        }
        Some(chosen)
    }

    pub(super) fn tpm(&mut self) {
        if !self.spec.tpm.enable.resolve(self.windows) {
            return;
        }
        let dir = format!("{}/tpm", self.state);
        let sock = format!("{}/swtpm.sock", self.run);
        self.prepare.push(Prepare::Dir {
            path: dir.clone(),
            mode: "0700".into(),
            qemu: true,
        });
        self.helpers.push(Helper {
            name: "swtpm".into(),
            argv: vec![
                self.ctx.swtpm_binary.clone(),
                "socket".into(),
                "--tpm2".into(),
                "--tpmstate".into(),
                format!("dir={dir},mode=0600"),
                "--ctrl".into(),
                format!("type=unixio,path={sock},mode=0600"),
                "--terminate".into(),
            ],
            socket: Some(sock.clone()),
        });
        self.device_kind(
            "chardev",
            "kiln-tpm",
            Opts::head("socket").kv("id", "kiln-tpm").kv("path", sock),
        );
        self.device_kind(
            "tpmdev",
            "kiln-tpm0",
            Opts::head("emulator")
                .kv("id", "kiln-tpm0")
                .kv("chardev", "kiln-tpm"),
        );
        self.device(
            "kiln-tpm-crb",
            Opts::head("tpm-crb")
                .kv("id", "kiln-tpm-crb")
                .kv("tpmdev", "kiln-tpm0"),
        );
    }
}
