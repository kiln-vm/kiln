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
        let code = self.resource(Resource::Image {
            id: ResourceId::kiln("image:fw-code"),
            path: chosen.code.clone(),
            format: ImageFormat::Raw,
            writable: false,
            backing: None,
        });
        let vars = self.resource(Resource::StateFile {
            id: ResourceId::kiln("state:fw-vars"),
            name: crate::NVRAM_FILE.into(),
            template: Some(chosen.vars.clone()),
        });
        self.arg(
            "blockdev:kiln-fw-code",
            "-blockdev",
            Opts::empty()
                .kv("driver", "file")
                .kv("node-name", "kiln-fw-code")
                .kv_ref("filename", code)
                .kv("read-only", "on"),
        );
        self.arg(
            "blockdev:kiln-fw-vars",
            "-blockdev",
            Opts::empty()
                .kv("driver", "file")
                .kv("node-name", "kiln-fw-vars")
                .kv_ref("filename", vars),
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
        let dir = self.resource(Resource::StateDir {
            id: ResourceId::kiln("state:tpm"),
            name: crate::TPM_DIR.into(),
        });
        let sock = self.resource(Resource::Socket {
            id: ResourceId::kiln("socket:swtpm"),
            uri: false,
        });
        self.helpers.push(Helper {
            name: "swtpm".into(),
            binary: self.ctx.swtpm_binary.clone(),
            args: vec![
                Opts::head("socket"),
                Opts::head("--tpm2"),
                Opts::head("--tpmstate"),
                Opts::empty().kv_ref("dir", dir).kv("mode", "0600"),
                Opts::head("--ctrl"),
                Opts::empty()
                    .kv("type", "unixio")
                    .kv_ref("path", sock.clone())
                    .kv("mode", "0600"),
                Opts::head("--terminate"),
            ],
            ready: Some(sock.clone()),
        });
        self.device_kind(
            "chardev",
            "kiln-tpm",
            Opts::head("socket")
                .kv("id", "kiln-tpm")
                .kv_ref("path", sock),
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
