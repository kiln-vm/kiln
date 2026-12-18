//! Monitoring. Every [`INTERVAL`] kilnd measures how busy each host CPU
//! was and, for each running VM, what its vCPU threads did: time running,
//! time waiting for a host CPU, and KVM's VM-exit counters. Everything is
//! read from the host side (`/proc`, `/sys` and QMP `query-stats`); nothing
//! touches the guest. The last [`KEPT`] samples stay in memory.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kiln_api::{
    CpuBusy, ExitRates, HostSample, Level, StatsHint, StatsHistory, StatsSample, VcpuSample,
    VmSample,
};
use tokio::sync::broadcast;

use crate::daemon::Daemon;

pub const INTERVAL: Duration = Duration::from_secs(2);
/// Ten minutes of samples.
pub const KEPT: usize = 300;
/// Hints look at the last 30 seconds…
const WINDOW: usize = 15;
/// …once there are at least 10 seconds of them.
const MIN_WINDOW: usize = 5;

/// The KVM counters asked for, in [`ExitRates`] order.
const EXIT_NAMES: [&str; 5] = ["exits", "halt_exits", "io_exits", "mmio_exits", "irq_exits"];

pub const SATURATED: f32 = 90.0;
pub const WAITING: f32 = 5.0;
pub const EXITS_HIGH: f64 = 200_000.0;

/// The samples, and their subscribers.
pub struct Stats {
    samples: Mutex<VecDeque<StatsSample>>,
    tx: broadcast::Sender<StatsSample>,
}

impl std::fmt::Debug for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stats")
            .field("samples", &self.samples.lock().unwrap().len())
            .finish()
    }
}

impl Default for Stats {
    fn default() -> Self {
        Stats {
            samples: Mutex::new(VecDeque::with_capacity(KEPT)),
            tx: broadcast::channel(16).0,
        }
    }
}

impl Stats {
    pub fn history(&self) -> StatsHistory {
        StatsHistory {
            interval_ms: INTERVAL.as_millis() as u64,
            samples: self.samples.lock().unwrap().iter().cloned().collect(),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<StatsSample> {
        self.tx.subscribe()
    }

    fn push(&self, sample: StatsSample) {
        let mut all = self.samples.lock().unwrap();
        if all.len() == KEPT {
            all.pop_front();
        }
        all.push_back(sample.clone());
        drop(all);
        let _ = self.tx.send(sample);
    }

    /// The VM's samples before this one, newest last, at most `n`.
    fn recent_vm(&self, vm: &str, n: usize) -> Vec<VmSample> {
        let all = self.samples.lock().unwrap();
        let mut out: Vec<VmSample> = all
            .iter()
            .rev()
            .take(n)
            .filter_map(|s| s.vms.iter().find(|v| v.vm == vm).cloned())
            .collect();
        out.reverse();
        out
    }
}

/// Samples until kilnd closes.
pub async fn run(d: Arc<Daemon>) {
    let mut closing = d.machines.closing();
    let mut sampler = Sampler::new(d.host_root.clone());
    let mut tick = tokio::time::interval(INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = closing.wait_for(|c| *c) => return,
        }
        if let Some(sample) = sampler.step(&d).await {
            d.stats.push(sample);
        }
    }
}

/// One thread's counters.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct ThreadTimes {
    /// Nanoseconds on a CPU.
    run_ns: u64,
    /// Nanoseconds ready to run but waiting for a CPU.
    wait_ns: u64,
    /// CPU it ran on last.
    cpu: Option<u32>,
}

/// One VM's counters at one moment.
#[derive(Debug, Clone, Default)]
struct VmRaw {
    pid: i32,
    /// vCPU index → thread, counters and KVM counters.
    vcpus: BTreeMap<u32, (i32, ThreadTimes, Option<[u64; 5]>)>,
    /// All of QEMU's threads together.
    all_run_ns: u64,
}

struct Sampler {
    root: PathBuf,
    last: Option<Instant>,
    host: BTreeMap<u32, (u64, u64)>,
    vms: HashMap<String, VmRaw>,
}

impl Sampler {
    fn new(root: PathBuf) -> Self {
        Sampler {
            root,
            last: None,
            host: BTreeMap::new(),
            vms: HashMap::new(),
        }
    }

    /// Reads everything and returns the change since the last call; none on
    /// the first call.
    async fn step(&mut self, d: &Daemon) -> Option<StatsSample> {
        // What QEMU says first (async), then /proc (blocking) in one go.
        let mut asked = Vec::new();
        for m in d.machines.up() {
            let Ok(vcpus) = m.vcpus().await else { continue };
            let kvm = m.vcpu_stats(&EXIT_NAMES).await.ok();
            asked.push((m.name.clone(), m.pid, vcpus, kvm));
        }
        let root = self.root.clone();
        let (host, vms) = tokio::task::spawn_blocking(move || {
            let host = read_host_cpus(&root);
            let clocksource = std::fs::read_to_string(
                root.join("sys/devices/system/clocksource/clocksource0/current_clocksource"),
            )
            .ok()
            .map(|s| s.trim().to_string());
            let vms: Vec<(String, VmRaw)> = asked
                .into_iter()
                .map(|(name, pid, vcpus, kvm)| {
                    let mut raw = VmRaw {
                        pid,
                        ..VmRaw::default()
                    };
                    for v in vcpus {
                        let times = read_thread(&root, pid, v.thread_id).unwrap_or_default();
                        let counters = kvm
                            .as_ref()
                            .and_then(|k| k.get(&v.qom_path))
                            .map(|c| EXIT_NAMES.map(|n| c.get(n).copied().unwrap_or(0)));
                        raw.vcpus
                            .insert(v.cpu_index, (v.thread_id, times, counters));
                    }
                    raw.all_run_ns = read_all_threads(&root, pid);
                    (name, raw)
                })
                .collect();
            ((host, clocksource), vms)
        })
        .await
        .ok()?;

        let now = Instant::now();
        let elapsed = self.last.replace(now).map(|t| now - t);
        let (cpus, clocksource) = host;
        let prev_host = std::mem::replace(&mut self.host, cpus);
        let mut prev_vms = std::mem::take(&mut self.vms);
        for (name, raw) in &vms {
            self.vms.insert(name.clone(), raw.clone());
        }
        let elapsed = elapsed?;

        let mut host = HostSample {
            cpus: host_busy(&prev_host, &self.host),
            clocksource,
            hints: Vec::new(),
        };
        host.hints = host_hints(&host);
        let mut out = Vec::new();
        for (name, raw) in vms {
            let Some(prev) = prev_vms.remove(&name) else {
                continue;
            };
            if prev.pid != raw.pid {
                continue;
            }
            let mut sample = vm_sample(&name, &prev, &raw, elapsed);
            let mut window = d.stats.recent_vm(&name, WINDOW - 1);
            window.push(sample.clone());
            sample.hints = vm_hints(&window, host.clocksource.as_deref());
            out.push(sample);
        }
        Some(StatsSample {
            time: crate::vms::now_ms(),
            interval_ms: elapsed.as_millis() as u64,
            host,
            vms: out,
        })
    }
}

/// `/proc/stat`: per CPU, (busy, total) in clock ticks.
fn read_host_cpus(root: &Path) -> BTreeMap<u32, (u64, u64)> {
    let text = std::fs::read_to_string(root.join("proc/stat")).unwrap_or_default();
    parse_proc_stat(&text)
}

fn parse_proc_stat(text: &str) -> BTreeMap<u32, (u64, u64)> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let mut f = line.split_ascii_whitespace();
        let Some(cpu) = f.next().and_then(|n| n.strip_prefix("cpu")) else {
            continue;
        };
        let Ok(cpu) = cpu.parse::<u32>() else {
            continue;
        };
        // user nice system idle iowait irq softirq steal; guest time is
        // already counted in user.
        let v: Vec<u64> = f.take(8).filter_map(|x| x.parse().ok()).collect();
        if v.len() < 8 {
            continue;
        }
        let total: u64 = v.iter().sum();
        let idle = v[3] + v[4];
        out.insert(cpu, (total - idle, total));
    }
    out
}

fn host_busy(prev: &BTreeMap<u32, (u64, u64)>, now: &BTreeMap<u32, (u64, u64)>) -> Vec<CpuBusy> {
    now.iter()
        .filter_map(|(cpu, (busy, total))| {
            let (pb, pt) = prev.get(cpu)?;
            let dt = total.checked_sub(*pt)?;
            let db = busy.checked_sub(*pb)?;
            Some(CpuBusy {
                cpu: *cpu,
                busy: if dt == 0 {
                    0.0
                } else {
                    round1(db as f64 / dt as f64 * 100.0) as f32
                },
            })
        })
        .collect()
}

/// A thread's run and wait times (`schedstat`) and last CPU (`stat`).
fn read_thread(root: &Path, pid: i32, tid: i32) -> Option<ThreadTimes> {
    let dir = root.join(format!("proc/{pid}/task/{tid}"));
    let (run_ns, wait_ns) = parse_schedstat(&std::fs::read_to_string(dir.join("schedstat")).ok()?)?;
    let cpu = std::fs::read_to_string(dir.join("stat"))
        .ok()
        .and_then(|s| parse_stat_cpu(&s));
    Some(ThreadTimes {
        run_ns,
        wait_ns,
        cpu,
    })
}

/// Run time of every thread of `pid`, added up.
fn read_all_threads(root: &Path, pid: i32) -> u64 {
    let Ok(dir) = std::fs::read_dir(root.join(format!("proc/{pid}/task"))) else {
        return 0;
    };
    dir.filter_map(Result::ok)
        .filter_map(|e| std::fs::read_to_string(e.path().join("schedstat")).ok())
        .filter_map(|s| parse_schedstat(&s))
        .map(|(run, _)| run)
        .sum()
}

/// `schedstat`: nanoseconds running, nanoseconds waiting, time slices.
fn parse_schedstat(text: &str) -> Option<(u64, u64)> {
    let mut f = text.split_ascii_whitespace();
    Some((f.next()?.parse().ok()?, f.next()?.parse().ok()?))
}

/// Field 39 of `stat` (the CPU it ran on last). The command name, field 2,
/// may hold spaces and parentheses, so count from the last `)`.
fn parse_stat_cpu(text: &str) -> Option<u32> {
    let rest = &text[text.rfind(')')? + 1..];
    rest.split_ascii_whitespace().nth(36)?.parse().ok()
}

fn vm_sample(name: &str, prev: &VmRaw, now: &VmRaw, elapsed: Duration) -> VmSample {
    let ns = elapsed.as_nanos().max(1) as f64;
    let secs = elapsed.as_secs_f64().max(1e-3);
    let pct = |a: u64, b: u64| round1(b.saturating_sub(a) as f64 / ns * 100.0) as f32;
    let mut vcpus = Vec::new();
    let mut exits_all: Option<ExitRates> = None;
    let mut vcpu_run = 0u64;
    for (index, (thread, times, counters)) in &now.vcpus {
        let Some((pthread, ptimes, pcounters)) = prev.vcpus.get(index) else {
            continue;
        };
        if pthread != thread {
            continue;
        }
        vcpu_run += times.run_ns.saturating_sub(ptimes.run_ns);
        let exits = match (pcounters, counters) {
            (Some(a), Some(b)) => {
                let r = |i: usize| (b[i].saturating_sub(a[i]) as f64 / secs).round();
                let e = ExitRates {
                    total: r(0),
                    halt: r(1),
                    io: r(2),
                    mmio: r(3),
                    irq: r(4),
                };
                let all = exits_all.get_or_insert_with(ExitRates::default);
                all.total += e.total;
                all.halt += e.halt;
                all.io += e.io;
                all.mmio += e.mmio;
                all.irq += e.irq;
                Some(e)
            }
            _ => None,
        };
        vcpus.push(VcpuSample {
            index: *index,
            thread: *thread,
            host_cpu: times.cpu,
            busy: pct(ptimes.run_ns, times.run_ns).min(100.0),
            wait: pct(ptimes.wait_ns, times.wait_ns).min(100.0),
            exits,
        });
    }
    let other = now
        .all_run_ns
        .saturating_sub(prev.all_run_ns)
        .saturating_sub(vcpu_run);
    VmSample {
        vm: name.to_string(),
        vcpus,
        other: round1(other as f64 / ns * 100.0) as f32,
        exits: exits_all,
        hints: Vec::new(),
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn hint(level: Level, code: &str, message: String) -> StatsHint {
    StatsHint {
        level,
        code: code.into(),
        message,
    }
}

fn host_hints(host: &HostSample) -> Vec<StatsHint> {
    match host.clocksource.as_deref() {
        Some(cs) if cs != "tsc" => vec![hint(
            Level::Warn,
            "host.clocksource",
            format!(
                "宿主机的时钟源是 {cs}，不是 tsc：客户机用不上稳定的 TSC，计时要退出到宿主机，VM exit 会偏多。原因和处理见 docs/HOST_TSC.md"
            ),
        )],
        _ => Vec::new(),
    }
}

/// What looks wrong in `window` (oldest first, the newest last).
fn vm_hints(window: &[VmSample], clocksource: Option<&str>) -> Vec<StatsHint> {
    if window.len() < MIN_WINDOW {
        return Vec::new();
    }
    let secs = window.len() as u64 * INTERVAL.as_secs();
    let n = window.len() as f32;
    let mut out = Vec::new();

    let busy: Vec<f32> = window
        .iter()
        .map(|s| s.vcpus.iter().map(|v| v.busy).sum::<f32>() / s.vcpus.len().max(1) as f32)
        .collect();
    let avg = busy.iter().sum::<f32>() / n;
    if avg >= SATURATED {
        out.push(hint(
            Level::Warn,
            "vcpu.saturated",
            format!("过去 {secs} 秒 vCPU 平均 {avg:.0}% 在忙，接近满载：客户机里的程序在排队等 CPU，可以考虑加核"),
        ));
    }

    let mut waiting: BTreeMap<u32, (f32, u32)> = BTreeMap::new();
    for s in window {
        for v in &s.vcpus {
            let e = waiting.entry(v.index).or_default();
            e.0 += v.wait;
            e.1 += 1;
        }
    }
    let slow: Vec<(u32, f32)> = waiting
        .into_iter()
        .map(|(i, (sum, k))| (i, sum / k as f32))
        .filter(|(_, w)| *w >= WAITING)
        .collect();
    if !slow.is_empty() {
        let worst = slow.iter().map(|(_, w)| *w).fold(0.0, f32::max);
        let list = slow
            .iter()
            .map(|(i, _)| i.to_string())
            .collect::<Vec<_>>()
            .join("、");
        out.push(hint(
            Level::Warn,
            "vcpu.waiting",
            format!("vCPU {list} 有最多 {worst:.0}% 的时间准备好了却在等宿主机的 CPU（宿主机侧 steal）：有别的线程和它们抢核。独占绑核时出现这个，说明有别的程序跑到了它们的核上"),
        ));
    }

    let rates: Vec<ExitRates> = window.iter().filter_map(|s| s.exits).collect();
    if rates.len() >= MIN_WINDOW {
        let k = rates.len() as f64;
        let mean = |f: fn(&ExitRates) -> f64| rates.iter().map(f).sum::<f64>() / k;
        let total = mean(|r| r.total);
        if total >= EXITS_HIGH {
            let halt = mean(|r| r.halt);
            let io = mean(|r| r.io);
            let mmio = mean(|r| r.mmio);
            let irq = mean(|r| r.irq);
            let other = (total - halt - io - mmio - irq).max(0.0);
            let kinds = [
                (halt, "客户机空闲（HLT）"),
                (io, "端口 IO"),
                (mmio, "MMIO"),
                (irq, "宿主机中断"),
                (other, "其他（时钟、MSR 等）"),
            ];
            let (top, what) = kinds
                .iter()
                .copied()
                .fold((0.0, ""), |a, b| if b.0 > a.0 { b } else { a });
            let mut message = format!(
                "VM exit 每秒约 {:.0} 万次，偏高；最多的是{what}（约 {:.0}%）",
                total / 10_000.0,
                top / total * 100.0
            );
            if clocksource.is_some_and(|c| c != "tsc") {
                message.push_str("。宿主机没有用 tsc 时钟源，这通常就是原因");
            }
            out.push(hint(Level::Warn, "vm.exits_high", message));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_files() {
        let stat = "cpu  10 0 10 80 0 0 0 0 0 0\ncpu0 5 0 5 40 0 0 0 0 0 0\ncpu1 5 0 5 30 10 0 0 0 0 0\nintr 1 2\n";
        let p = parse_proc_stat(stat);
        assert_eq!(p[&0], (10, 50));
        assert_eq!(p[&1], (10, 50));
        assert!(!p.contains_key(&u32::MAX));
        assert_eq!(parse_schedstat("123 456 7\n"), Some((123, 456)));
        let mut fields: Vec<String> = (3..=52).map(|i| i.to_string()).collect();
        fields[36] = "13".into();
        let line = format!("4242 (CPU 0/KVM) {}", fields.join(" "));
        assert_eq!(parse_stat_cpu(&line), Some(13));
        assert_eq!(parse_stat_cpu("1 (a) b"), None);
    }

    fn raw(pid: i32, run: u64, wait: u64, exits: u64, all: u64) -> VmRaw {
        let mut v = VmRaw {
            pid,
            all_run_ns: all,
            ..VmRaw::default()
        };
        v.vcpus.insert(
            0,
            (
                100,
                ThreadTimes {
                    run_ns: run,
                    wait_ns: wait,
                    cpu: Some(3),
                },
                Some([exits, exits / 2, 0, 0, 0]),
            ),
        );
        v
    }

    #[test]
    fn samples_are_rates_over_the_interval() {
        let two = Duration::from_secs(2);
        let s = vm_sample(
            "w",
            &raw(1, 0, 0, 0, 0),
            &raw(1, 1_000_000_000, 200_000_000, 600_000, 1_500_000_000),
            two,
        );
        let v = &s.vcpus[0];
        assert_eq!((v.busy, v.wait, v.host_cpu), (50.0, 10.0, Some(3)));
        let e = s.exits.unwrap();
        assert_eq!((e.total, e.halt), (300_000.0, 150_000.0));
        // The other threads ran 0.5 s of the 2.
        assert_eq!(s.other, 25.0);
        let busy = host_busy(
            &[(0, (10, 100))].into(),
            &[(0, (60, 200)), (1, (5, 5))].into(),
        );
        assert_eq!(busy, vec![CpuBusy { cpu: 0, busy: 50.0 }]);
    }

    fn sample(busy: f32, wait: f32, exits: f64) -> VmSample {
        VmSample {
            vm: "w".into(),
            vcpus: vec![VcpuSample {
                index: 2,
                thread: 1,
                host_cpu: None,
                busy,
                wait,
                exits: None,
            }],
            other: 0.0,
            exits: Some(ExitRates {
                total: exits,
                halt: exits / 10.0,
                ..ExitRates::default()
            }),
            hints: Vec::new(),
        }
    }

    #[test]
    fn hints_need_a_sustained_problem() {
        let calm = vec![sample(20.0, 0.0, 40_000.0); WINDOW];
        assert!(vm_hints(&calm, Some("tsc")).is_empty());
        let busy = vec![sample(97.0, 12.0, 800_000.0); WINDOW];
        let codes: Vec<String> = vm_hints(&busy, Some("hpet"))
            .into_iter()
            .map(|h| h.code)
            .collect();
        assert_eq!(codes, ["vcpu.saturated", "vcpu.waiting", "vm.exits_high"]);
        let h = vm_hints(&busy, Some("hpet"));
        assert!(
            h[2].message.contains("80 万次")
                && h[2].message.contains("其他")
                && h[2].message.contains("tsc"),
            "{}",
            h[2].message
        );
        assert!(h[1].message.contains("vCPU 2"));
        // Too short a window says nothing yet.
        assert!(vm_hints(&busy[..MIN_WINDOW - 1], None).is_empty());
        let host = HostSample {
            cpus: Vec::new(),
            clocksource: Some("hpet".into()),
            hints: Vec::new(),
        };
        assert_eq!(host_hints(&host)[0].code, "host.clocksource");
    }
}
