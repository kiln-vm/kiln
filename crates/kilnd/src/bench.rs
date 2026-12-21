//! `kiln bench`: how late timers fire on host CPUs, measured from the host.
//!
//! One thread per CPU, pinned to it, sleeps until an absolute moment on
//! `CLOCK_MONOTONIC` every `interval` and records how long after that
//! moment it ran again (the method of `cyclictest`). The wake-up goes
//! through the CPU's timer interrupt and the scheduler, so the numbers show
//! the interrupt and scheduling latency a vCPU thread on that CPU would
//! see. Interrupts each CPU took meanwhile come from `/proc/interrupts`.
//!
//! Guests are never touched: CPUs a running VM's vCPUs may use are skipped.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Barrier};

use kiln_api::{BenchRequest, BenchResult, CpuLatency, IrqCount, Scheduling, SkippedCpu};

pub const DEFAULT_SECONDS: u32 = 10;
pub const DEFAULT_INTERVAL_US: u32 = 1000;
pub const DEFAULT_PRIORITY: u8 = 80;
/// Histogram resolution: 1 µs buckets up to this many µs; later wake-ups
/// count in the last bucket and in `max`.
const BUCKETS: usize = 10_000;
/// Interrupt sources listed per CPU.
const TOP_IRQS: usize = 3;

/// What to measure, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub cpus: Vec<u32>,
    pub seconds: u32,
    pub interval_us: u32,
    pub priority: u8,
}

/// Why a measurement cannot be made as asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BenchError {
    #[error("seconds 要在 1 到 300 之间，现在是 {0}")]
    Seconds(u32),
    #[error("interval_us 要在 100 到 100000 之间，现在是 {0}")]
    Interval(u32),
    #[error("priority 要在 0 到 99 之间，现在是 {0}")]
    Priority(u8),
    #[error("cpus「{text}」写错了：{error}")]
    Cpus { text: String, error: String },
    #[error("没有要测的核")]
    NoCpus,
    #[error("要测的核都被运行中的虚拟机占着或不在线；关掉虚拟机或换几个核再测")]
    AllSkipped,
}

/// Checks `req` against the online CPUs and the CPUs running VMs may use
/// (`busy`: CPU → why). CPUs that cannot be measured are returned as
/// skipped; it is an error only when nothing is left.
pub fn settings(
    req: &BenchRequest,
    online: &[u32],
    busy: &BTreeMap<u32, String>,
) -> Result<(Settings, Vec<SkippedCpu>), BenchError> {
    let seconds = req.seconds.unwrap_or(DEFAULT_SECONDS);
    if !(1..=300).contains(&seconds) {
        return Err(BenchError::Seconds(seconds));
    }
    let interval_us = req.interval_us.unwrap_or(DEFAULT_INTERVAL_US);
    if !(100..=100_000).contains(&interval_us) {
        return Err(BenchError::Interval(interval_us));
    }
    let priority = req.priority.unwrap_or(DEFAULT_PRIORITY);
    if priority > 99 {
        return Err(BenchError::Priority(priority));
    }
    let wanted: Vec<u32> = match &req.cpus {
        Some(text) => text
            .parse::<kiln_spec::CpuList>()
            .map_err(|e| BenchError::Cpus {
                text: text.clone(),
                error: e.to_string(),
            })?
            .cpus()
            .to_vec(),
        None => online.to_vec(),
    };
    let mut cpus = Vec::new();
    let mut skipped = Vec::new();
    for cpu in wanted {
        if !online.contains(&cpu) {
            skipped.push(SkippedCpu {
                cpu,
                reason: "不在线".into(),
            });
        } else if let Some(why) = busy.get(&cpu) {
            skipped.push(SkippedCpu {
                cpu,
                reason: why.clone(),
            });
        } else {
            cpus.push(cpu);
        }
    }
    if cpus.is_empty() {
        return Err(if skipped.is_empty() {
            BenchError::NoCpus
        } else {
            BenchError::AllSkipped
        });
    }
    Ok((
        Settings {
            cpus,
            seconds,
            interval_us,
            priority,
        },
        skipped,
    ))
}

/// CPUs a running VM's vCPUs may use, mapped to why each cannot be measured.
pub fn busy_cpus(vms: &[(String, kiln_plan::Placement)], online: &[u32]) -> BTreeMap<u32, String> {
    let mut busy = BTreeMap::new();
    for (name, p) in vms {
        let cpus: Vec<u32> = match p.mode {
            kiln_plan::PinMode::None => online.to_vec(),
            kiln_plan::PinMode::Shared => p
                .pool
                .as_ref()
                .map(|c| c.cpus().to_vec())
                .unwrap_or_else(|| online.to_vec()),
            _ if !p.vcpus.is_empty() => p.vcpus.clone(),
            _ => p
                .held
                .as_ref()
                .map(|c| c.cpus().to_vec())
                .unwrap_or_else(|| online.to_vec()),
        };
        for cpu in cpus {
            busy.entry(cpu)
                .or_insert_with(|| format!("虚拟机 {name} 的 vCPU 可以跑在这个核上"));
        }
    }
    busy
}

/// Measures. Blocks for `settings.seconds`.
pub fn run(settings: &Settings, host_root: &Path, mut skipped: Vec<SkippedCpu>) -> BenchResult {
    let clocksource = kiln_hostinfo::runtime::clocksource(host_root).unwrap_or_default();
    let interval_ns = u64::from(settings.interval_us) * 1000;
    let barrier = Arc::new(Barrier::new(settings.cpus.len() + 1));
    let threads: Vec<_> = settings
        .cpus
        .iter()
        .map(|&cpu| {
            let barrier = barrier.clone();
            let (priority, seconds) = (settings.priority, settings.seconds);
            std::thread::Builder::new()
                .name(format!("kiln-bench-{cpu}"))
                .spawn(move || measure(cpu, interval_ns, seconds, priority, &barrier))
                .expect("starting a measuring thread")
        })
        .collect();
    // Every thread is pinned and waiting: count interrupts from here.
    barrier.wait();
    let irqs_before = kiln_hostinfo::runtime::interrupts(host_root);
    let results: Vec<_> = threads
        .into_iter()
        .map(|t| t.join().expect("measuring thread panicked"))
        .collect();
    let irqs_after = kiln_hostinfo::runtime::interrupts(host_root);
    let irqs = irq_deltas(&irqs_before, &irqs_after);

    let mut notes = Vec::new();
    let mut rows = Vec::new();
    let mut fifo_failed = None;
    for (&cpu, result) in settings.cpus.iter().zip(results) {
        let m = match result {
            Ok(m) => m,
            Err(reason) => {
                skipped.push(SkippedCpu { cpu, reason });
                continue;
            }
        };
        if let Some(e) = &m.fifo_error {
            fifo_failed.get_or_insert_with(|| e.clone());
        }
        let mut top: Vec<IrqCount> = irqs
            .iter()
            .filter_map(|(irq, (name, per_cpu))| {
                let count = *per_cpu.get(&cpu)?;
                (count > 0).then(|| IrqCount {
                    irq: irq.clone(),
                    name: name.clone(),
                    count,
                })
            })
            .collect();
        let total: u64 = top.iter().map(|i| i.count).sum();
        top.sort_by(|a, b| b.count.cmp(&a.count).then(a.irq.cmp(&b.irq)));
        top.truncate(TOP_IRQS);
        rows.push(m.row(cpu, total as f64 / f64::from(settings.seconds), top));
    }
    skipped.sort_by_key(|s| s.cpu);
    let scheduling = match (&fifo_failed, settings.priority) {
        (_, 0) => Scheduling::Normal,
        (Some(e), _) => {
            notes.push(format!(
                "没能用 SCHED_FIFO（{e}），按普通调度测的，延迟会比虚拟机实际遇到的大"
            ));
            Scheduling::Normal
        }
        (None, p) => Scheduling::Fifo { priority: p },
    };
    notes.push(format!(
        "每个被测的核每秒约有 {} 次本地定时器中断（LOC）来自测量本身",
        1_000_000 / settings.interval_us
    ));
    if !clocksource.is_empty() && clocksource != "tsc" {
        notes.push(format!(
            "宿主机时钟源是 {clocksource}，不是 tsc：读时间本身更慢，客户机也用不了快速时钟"
        ));
    }
    BenchResult {
        seconds: settings.seconds,
        interval_us: settings.interval_us,
        scheduling,
        clocksource,
        cpus: rows,
        skipped,
        notes,
    }
}

/// What one thread measured.
struct Measured {
    hist: Vec<u64>,
    count: u64,
    sum_ns: u128,
    min_ns: u64,
    max_ns: u64,
    over_100us: u64,
    fifo_error: Option<String>,
}

impl Measured {
    fn percentile_us(&self, q: f64) -> f64 {
        let target = ((self.count as f64) * q).ceil().max(1.0) as u64;
        let mut seen = 0;
        for (us, n) in self.hist.iter().enumerate() {
            seen += n;
            if seen >= target {
                // The bucket's upper edge, but never beyond what was seen.
                return ((us + 1) as f64).min(self.max_ns as f64 / 1000.0);
            }
        }
        self.max_ns as f64 / 1000.0
    }

    fn row(&self, cpu: u32, irqs_per_second: f64, top_irqs: Vec<IrqCount>) -> CpuLatency {
        let round = |x: f64| (x * 10.0).round() / 10.0;
        let (min, avg) = if self.count == 0 {
            (0.0, 0.0)
        } else {
            (
                self.min_ns as f64 / 1000.0,
                self.sum_ns as f64 / self.count as f64 / 1000.0,
            )
        };
        CpuLatency {
            cpu,
            samples: self.count,
            min_us: round(min),
            avg_us: round(avg),
            p99_us: round(self.percentile_us(0.99)),
            p999_us: round(self.percentile_us(0.999)),
            max_us: round(self.max_ns as f64 / 1000.0),
            over_100us: self.over_100us,
            irqs_per_second: round(irqs_per_second),
            top_irqs,
        }
    }
}

fn now_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes only into `ts`.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

fn sleep_until(ns: u64) {
    let ts = libc::timespec {
        tv_sec: (ns / 1_000_000_000) as libc::time_t,
        tv_nsec: (ns % 1_000_000_000) as libc::c_long,
    };
    // SAFETY: clock_nanosleep reads `ts`; no remainder is asked for. An
    // early return (a signal) shows up as a sample that is not late.
    unsafe {
        libc::clock_nanosleep(
            libc::CLOCK_MONOTONIC,
            libc::TIMER_ABSTIME,
            &ts,
            std::ptr::null_mut(),
        )
    };
}

/// Runs on the measuring thread: pins itself to `cpu`, asks for
/// SCHED_FIFO, waits for the others, then measures.
fn measure(
    cpu: u32,
    interval_ns: u64,
    seconds: u32,
    priority: u8,
    barrier: &Barrier,
) -> Result<Measured, String> {
    let pinned = (|| {
        let mut set = nix::sched::CpuSet::new();
        set.set(cpu as usize)?;
        nix::sched::sched_setaffinity(nix::unistd::Pid::from_raw(0), &set)
    })();
    let fifo_error = if priority == 0 || pinned.is_err() {
        None
    } else {
        let param = libc::sched_param {
            sched_priority: i32::from(priority),
        };
        // SAFETY: plain call on the calling thread (pid 0) with a valid param.
        let rc = unsafe { libc::sched_setscheduler(0, libc::SCHED_FIFO, &param) };
        (rc != 0).then(|| std::io::Error::last_os_error().to_string())
    };
    // Wait even when pinning failed, or the others would wait forever.
    barrier.wait();
    if let Err(e) = pinned {
        return Err(format!("kilnd 不能在这个核上运行（{e}）"));
    }
    let mut m = Measured {
        hist: vec![0; BUCKETS],
        count: 0,
        sum_ns: 0,
        min_ns: u64::MAX,
        max_ns: 0,
        over_100us: 0,
        fifo_error,
    };
    let start = now_ns();
    let end = start + u64::from(seconds) * 1_000_000_000;
    let mut next = start + interval_ns;
    while next <= end {
        sleep_until(next);
        let now = now_ns();
        let late = now.saturating_sub(next);
        m.count += 1;
        m.sum_ns += u128::from(late);
        m.min_ns = m.min_ns.min(late);
        m.max_ns = m.max_ns.max(late);
        if late > 100_000 {
            m.over_100us += 1;
        }
        m.hist[((late / 1000) as usize).min(BUCKETS - 1)] += 1;
        next += interval_ns;
        // After a very late wake-up, skip the moments already past rather
        // than counting them as more late wake-ups.
        while next <= now {
            next += interval_ns;
        }
    }
    if m.count == 0 {
        m.min_ns = 0;
    }
    Ok(m)
}

/// One `/proc/interrupts` reading: row → (description, CPU → count).
type IrqTable = BTreeMap<String, (String, HashMap<u32, u64>)>;

/// Parses `/proc/interrupts`. The header names the CPU columns (only
/// online CPUs appear); rows give one count per column, then for numbered
/// interrupts the chip, the hardware number and trigger, and the device.
pub fn parse_interrupts(text: &str) -> IrqTable {
    let mut lines = text.lines();
    let Some(header) = lines.next() else {
        return IrqTable::new();
    };
    let cols: Vec<u32> = header
        .split_whitespace()
        .filter_map(|c| c.strip_prefix("CPU")?.parse().ok())
        .collect();
    let mut table = IrqTable::new();
    for line in lines {
        let mut words = line.split_whitespace().peekable();
        let Some(irq) = words.next().and_then(|w| w.strip_suffix(':')) else {
            continue;
        };
        let mut counts = HashMap::new();
        for &cpu in &cols {
            match words.peek().and_then(|w| w.parse::<u64>().ok()) {
                Some(n) => {
                    counts.insert(cpu, n);
                    words.next();
                }
                None => break,
            }
        }
        let rest: Vec<&str> = words.collect();
        // For numbered interrupts the device follows the trigger word
        // (`2-edge`, `0-level`, `fasteoi`); named ones are all description.
        let device = rest
            .iter()
            .position(|w| w.ends_with("-edge") || w.ends_with("-level") || *w == "fasteoi")
            .map(|i| rest[i + 1..].join(" "))
            .filter(|d| !d.is_empty());
        let name = device.unwrap_or_else(|| rest.join(" "));
        table.insert(irq.to_string(), (name, counts));
    }
    table
}

/// How many times each interrupt fired on each CPU between two readings.
fn irq_deltas(before: &str, after: &str) -> IrqTable {
    let before = parse_interrupts(before);
    let mut out = IrqTable::new();
    for (irq, (name, counts)) in parse_interrupts(after) {
        let old = before.get(&irq).map(|(_, c)| c);
        let delta = counts
            .into_iter()
            .map(|(cpu, n)| {
                let was = old.and_then(|o| o.get(&cpu)).copied().unwrap_or(0);
                (cpu, n.saturating_sub(was))
            })
            .collect();
        out.insert(irq, (name, delta));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BEFORE: &str = "           CPU0       CPU1       CPU2
  0:         10          0          0  IR-IO-APIC    2-edge      timer
 42:          5        100          0  IR-PCI-MSIX-0000:01:00.0    3-edge      nvme0q3
NMI:          1          1          1   Non-maskable interrupts
LOC:       1000       2000       3000   Local timer interrupts
ERR:          0
";
    const AFTER: &str = "           CPU0       CPU1       CPU2
  0:         10          0          0  IR-IO-APIC    2-edge      timer
 42:          5        150          0  IR-PCI-MSIX-0000:01:00.0    3-edge      nvme0q3
NMI:          1          1          1   Non-maskable interrupts
LOC:       2000       4000       3010   Local timer interrupts
ERR:          0
";

    #[test]
    fn reads_proc_interrupts() {
        let t = parse_interrupts(AFTER);
        assert_eq!(t["42"].0, "nvme0q3");
        assert_eq!(t["0"].0, "timer");
        assert_eq!(t["LOC"].0, "Local timer interrupts");
        assert_eq!(t["LOC"].1[&2], 3010);
        assert_eq!(t["ERR"].1.len(), 1);
        let d = irq_deltas(BEFORE, AFTER);
        assert_eq!(d["42"].1[&1], 50);
        assert_eq!(d["LOC"].1[&0], 1000);
        assert_eq!(d["0"].1[&0], 0);
    }

    #[test]
    fn checks_the_request() {
        let online = [0, 1, 2, 3];
        let mut busy = BTreeMap::new();
        busy.insert(2, "虚拟机 a 的 vCPU 在这个核上".to_string());
        let (s, skipped) = settings(&BenchRequest::default(), &online, &busy).unwrap();
        assert_eq!(s.cpus, [0, 1, 3]);
        assert_eq!(s.seconds, DEFAULT_SECONDS);
        assert_eq!(skipped[0].cpu, 2);
        let req = BenchRequest {
            cpus: Some("2,3,9".into()),
            ..Default::default()
        };
        let (s, skipped) = settings(&req, &online, &busy).unwrap();
        assert_eq!(s.cpus, [3]);
        assert_eq!(skipped.len(), 2);
        let only_busy = BenchRequest {
            cpus: Some("2".into()),
            ..Default::default()
        };
        assert!(settings(&only_busy, &online, &busy).is_err());
        let bad = BenchRequest {
            seconds: Some(0),
            ..Default::default()
        };
        assert!(settings(&bad, &online, &busy).is_err());
    }

    #[test]
    fn measures_one_cpu() {
        // Short and with normal scheduling, so it runs anywhere.
        let cpu = nix::sched::sched_getaffinity(nix::unistd::Pid::from_raw(0))
            .ok()
            .and_then(|set| (0..1024u32).find(|&c| set.is_set(c as usize).unwrap_or(false)))
            .unwrap_or(0);
        let s = Settings {
            cpus: vec![cpu],
            seconds: 1,
            interval_us: 1000,
            priority: 0,
        };
        let r = run(&s, Path::new("/"), Vec::new());
        assert_eq!(r.scheduling, Scheduling::Normal);
        assert_eq!(r.cpus.len(), 1);
        let row = &r.cpus[0];
        assert!(row.samples > 500, "{row:?}");
        assert!(
            row.min_us <= row.avg_us && row.avg_us <= row.max_us,
            "{row:?}"
        );
        assert!(row.p99_us <= row.max_us + 1.0, "{row:?}");
    }
}
