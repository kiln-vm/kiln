//! The guest's clocks: which one it keeps time with, and the timer devices
//! and options that go with it. Every `auto` in `[clock]` is decided here.

use kiln_hostinfo::HostInfo;
use kiln_spec::{
    ClockSource, GuestOs, PitLostTicks, RtcBase, RtcDriftfix, Switch, TscFrequency, VmSpec,
};

use crate::Notes;
use crate::placement::Placement;

/// The clock the guest keeps time with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Source {
    Hyperv,
    #[default]
    Kvmclock,
    Tsc,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Source::Hyperv => "Hyper-V 参考时钟 hv-time",
            Source::Kvmclock => "kvmclock",
            Source::Tsc => "TSC",
        }
    }
}

/// What `[clock]` resolves to.
#[derive(Debug, Clone, Default)]
pub(crate) struct ClockPlan {
    pub source: Source,
    pub invtsc: bool,
    pub tsc_hz: Option<u64>,
    /// `None`: QEMU's default.
    pub hpet: Option<bool>,
    pub rtc_base: &'static str,
    /// QEMU's time zone, for an RTC that starts from local time.
    pub timezone: Option<String>,
    pub driftfix: bool,
    pub pit: Option<&'static str>,
    /// `Some(false)`: hide kvmclock from the guest.
    pub kvmclock: Option<bool>,
}

pub(crate) fn resolve(
    spec: &VmSpec,
    host: &HostInfo,
    placement: &Placement,
    notes: &mut Notes,
) -> ClockPlan {
    let c = &spec.clock;
    let windows = spec.guest.os == GuestOs::Windows;
    let hv_on = spec.hyperv.enable.resolve(windows);
    let hv_time = hv_on && !spec.hyperv.exclude.iter().any(|e| e == "time");

    let source = match c.source {
        ClockSource::Auto if windows && hv_time => Source::Hyperv,
        ClockSource::Auto if windows => Source::Tsc,
        ClockSource::Auto => Source::Kvmclock,
        ClockSource::Hyperv => {
            if !hv_time {
                notes.error(
                    "clock.hyperv_off",
                    "clock.source = \"hyperv\" 需要启用 Hyper-V 优化，并且不能排除 time",
                );
            }
            Source::Hyperv
        }
        ClockSource::Kvmclock => {
            if windows {
                notes.warn(
                    "clock.kvmclock_windows",
                    "Windows 不使用 kvmclock，会退回到 HPET 或 ACPI PM 计时器",
                );
            }
            if c.kvmclock == Switch::Off {
                notes.error(
                    "clock.kvmclock_off",
                    "clock.source = \"kvmclock\" 和 clock.kvmclock = \"off\" 矛盾",
                );
            }
            Source::Kvmclock
        }
        ClockSource::Tsc => Source::Tsc,
    };
    let tsc = source == Source::Tsc;

    let capable = host.cpu.has_flag("constant_tsc") && host.cpu.has_flag("nonstop_tsc");
    let unstable = host.clock.tsc_stable() == Some(false);
    let unstable_why = format!(
        "宿主机内核判定 TSC 不稳定（当前时钟源 {}）",
        host.clock.current.as_deref().unwrap_or("未知")
    );
    let invtsc = match c.invtsc {
        Switch::On | Switch::Auto if tsc => {
            if !capable {
                notes.error(
                    "clock.no_invtsc",
                    "客户机要用 TSC 计时，但宿主机 CPU 没有恒定 TSC（constant_tsc、nonstop_tsc）；请启用 Hyper-V 时钟或换用 kvmclock",
                );
            } else if unstable {
                notes.warn(
                    "clock.tsc_unstable",
                    format!(
                        "{unstable_why}，客户机用 TSC 计时可能出现时间跳变；建议先修好宿主机（见 docs/HOST_TSC.md），或启用 Hyper-V 时钟"
                    ),
                );
            }
            true
        }
        Switch::On => {
            if !capable {
                notes.error(
                    "clock.no_invtsc",
                    "宿主机 CPU 没有恒定 TSC（constant_tsc、nonstop_tsc），不能开 invtsc",
                );
            } else if unstable {
                notes.warn(
                    "clock.tsc_unstable",
                    format!(
                        "{unstable_why}，告诉客户机 TSC 恒定可能导致客户机时间跳变；修复见 docs/HOST_TSC.md"
                    ),
                );
            }
            true
        }
        Switch::Off => {
            if tsc {
                notes.warn(
                    "clock.tsc_without_invtsc",
                    "客户机用 TSC 计时时关掉 invtsc，客户机可能不信任 TSC，改用更慢的计时器",
                );
            }
            false
        }
        Switch::Auto => {
            if capable && unstable {
                notes.info(
                    "clock.invtsc_off",
                    format!(
                        "{unstable_why}，没有给客户机开 invtsc，客户机读时间会变慢；修复见 docs/HOST_TSC.md"
                    ),
                );
            }
            capable && !unstable && spec.cpu.model == "host"
        }
    };

    let tsc_hz = match c.tsc_frequency {
        TscFrequency::Hz(hz) => Some(hz),
        TscFrequency::Auto => None,
    };

    let hpet = match c.hpet {
        Switch::On => {
            if tsc {
                notes.warn(
                    "clock.hpet_on",
                    "客户机用 TSC 计时时开着 HPET，客户机可能改用 HPET，读取很慢",
                );
            }
            Some(true)
        }
        Switch::Off => Some(false),
        Switch::Auto => (windows || tsc).then_some(false),
    };

    let rtc_base = match c.rtc_base {
        RtcBase::Utc => "utc",
        RtcBase::Localtime => "localtime",
        RtcBase::Auto if windows => "localtime",
        RtcBase::Auto => "utc",
    };
    let timezone = match (&c.rtc_timezone, rtc_base) {
        (Some(tz), "localtime") => Some(tz.clone()),
        (Some(tz), _) => {
            notes.warn(
                "clock.timezone_unused",
                format!("rtc_timezone = \"{tz}\" 没用上：RTC 从 utc 开始，和时区无关"),
            );
            None
        }
        (None, _) => None,
    };
    let driftfix = match c.rtc_driftfix {
        RtcDriftfix::Slew => true,
        RtcDriftfix::None => false,
        RtcDriftfix::Auto => windows || tsc,
    };
    let pit = match c.pit_lost_ticks {
        PitLostTicks::Discard => Some("discard"),
        PitLostTicks::Delay => Some("delay"),
        PitLostTicks::Auto => (windows || tsc).then_some("discard"),
    };
    let kvmclock = match c.kvmclock {
        Switch::On => {
            if tsc {
                notes.warn(
                    "clock.kvmclock_on",
                    "客户机用 TSC 计时时开着 kvmclock，Linux 客户机仍会优先用 kvmclock",
                );
            }
            None
        }
        Switch::Off => Some(false),
        Switch::Auto => tsc.then_some(false),
    };

    if tsc {
        if !placement.pinned() {
            notes.warn(
                "clock.tsc_unpinned",
                "客户机用 TSC 计时，但 vCPU 没有绑核；vCPU 在宿主机核之间迁移时计时容易抖动",
            );
        } else if !spec.cpu.performance {
            let floating: Vec<u32> = placement
                .vcpus
                .iter()
                .copied()
                .filter(|id| {
                    host.cpu
                        .cpu(*id)
                        .is_some_and(|c| c.governor.as_deref() != Some("performance"))
                })
                .collect();
            if !floating.is_empty() {
                notes.warn(
                    "clock.tsc_governor",
                    format!(
                        "客户机用 TSC 计时，但 vCPU 所在的 CPU {} 没有固定调频；可以打开 cpu.performance",
                        kiln_spec::CpuList::new(floating)
                    ),
                );
            }
        }
    }

    let mut parts = vec![format!("客户机用 {} 计时", source.name())];
    parts.push(format!("invtsc {}", if invtsc { "开" } else { "关" }));
    if invtsc || tsc_hz.is_some() {
        parts.push(match tsc_hz {
            Some(hz) => format!("TSC 频率固定为 {}", TscFrequency::Hz(hz)),
            None => "TSC 频率由 KVM 取宿主机的值，运行期间不变".into(),
        });
    }
    if let Some(h) = hpet {
        parts.push(format!("HPET {}", if h { "开" } else { "关" }));
    }
    parts.push(format!(
        "RTC 从 {rtc_base}{} 开始{}",
        timezone
            .as_deref()
            .map(|tz| format!("（{tz} 时区）"))
            .unwrap_or_default(),
        if driftfix {
            "，补发丢失的中断（slew）"
        } else {
            ""
        }
    ));
    if let Some(p) = pit {
        parts.push(format!("PIT 丢失的节拍 {p}"));
    }
    if kvmclock == Some(false) {
        parts.push("不提供 kvmclock".into());
    }
    notes.info("clock.summary", format!("时钟：{}", parts.join("；")));

    ClockPlan {
        source,
        invtsc,
        tsc_hz,
        hpet,
        rtc_base,
        timezone,
        driftfix,
        pit,
        kvmclock,
    }
}
