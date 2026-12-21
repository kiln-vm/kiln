//! Where vCPUs and QEMU's other threads run on the host.
//!
//! CPUs are allocated by the host as a whole:
//! - `host.toml` reserves some CPUs for the host (by default one physical
//!   core in each L3 cache domain);
//! - an `exclusive` VM gets whole free cores of its own when it starts:
//!   cores that are not reserved and not held by another running VM;
//! - a VM with a CPU list holds exactly those CPUs;
//! - a `shared` VM floats on the shared pool: every CPU that is neither
//!   reserved nor held;
//! - a `none` VM floats on every CPU.
//!
//! Planning stays a pure function: which CPUs other VMs hold comes in
//! through [`PlanContext::held`](crate::PlanContext::held).

use std::collections::BTreeSet;

use kiln_hostinfo::HostInfo;
use kiln_spec::{CpuList, Pinning, Reserved, VmSpec};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{Notes, PlanContext};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PinMode {
    Exclusive,
    Shared,
    #[default]
    None,
    /// A CPU list from the configuration.
    Manual,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    #[serde(default)]
    pub mode: PinMode,
    /// Host CPU for each vCPU, in vCPU order; empty when vCPUs float.
    pub vcpus: Vec<u32>,
    /// Host CPUs for QEMU's other threads (I/O, emulation).
    #[schema(value_type = Option<String>)]
    pub emulator: Option<CpuList>,
    /// Host CPUs for the IO threads, from `cpu.iothread_cpus`; otherwise
    /// they run with QEMU's other threads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub iothreads: Option<CpuList>,
    /// `shared`: the CPUs every QEMU thread floats on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub pool: Option<CpuList>,
    /// CPUs this VM holds while it runs; no other VM gets them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub held: Option<CpuList>,
    /// CPUs the host keeps for itself.
    #[serde(default)]
    #[schema(value_type = String)]
    pub reserved: CpuList,
    /// Nice value for vCPU threads.
    pub nice: Option<i32>,
    /// How many L3 cache domains the vCPUs span.
    pub l3_domains: usize,
}

impl Placement {
    pub fn pinned(&self) -> bool {
        !self.vcpus.is_empty()
    }

    pub fn vcpu_set(&self) -> CpuList {
        CpuList::new(self.vcpus.iter().copied())
    }
}

/// A physical core: its online SMT siblings, its L3 domain and its rank.
pub(crate) struct Core {
    threads: Vec<u32>,
    l3: Vec<u32>,
    rank: u32,
}

fn union<'a>(lists: impl IntoIterator<Item = &'a CpuList>) -> CpuList {
    CpuList::new(lists.into_iter().flat_map(|l| l.cpus().iter().copied()))
}

/// Physical cores with at least one online thread.
pub(crate) fn cores(host: &HostInfo) -> Vec<Core> {
    let mut cores: Vec<Core> = Vec::new();
    let mut seen = BTreeSet::new();
    for c in host.cpu.cpus.iter().filter(|c| c.online) {
        if !seen.insert(c.siblings.clone()) {
            continue;
        }
        let threads: Vec<u32> = c
            .siblings
            .iter()
            .copied()
            .filter(|id| host.cpu.cpu(*id).is_some_and(|s| s.online))
            .collect();
        let rank = threads
            .iter()
            .filter_map(|id| host.cpu.cpu(*id)?.rank)
            .max()
            .unwrap_or(0);
        cores.push(Core {
            threads,
            l3: c.l3.clone(),
            rank,
        });
    }
    cores
}

/// The host's reserved CPUs.
pub(crate) fn reserved(
    rule: &Reserved,
    cores: &[Core],
    online: &CpuList,
    notes: &mut Notes,
) -> CpuList {
    match rule {
        Reserved::Cpus(list) => {
            let missing = list.difference(online);
            if !missing.is_empty() {
                notes.error(
                    "placement.reserved_offline",
                    format!("host.toml 的 cpu.reserved 里的 CPU {missing} 不存在或未上线"),
                );
            }
            list.clone()
        }
        // The lowest-numbered core of each L3 domain.
        Reserved::Auto => {
            let mut domains: Vec<(&Vec<u32>, &Core)> = Vec::new();
            for core in cores {
                match domains.iter_mut().find(|d| *d.0 == core.l3) {
                    Some(d) if core.threads[0] < d.1.threads[0] => d.1 = core,
                    Some(_) => {}
                    None => domains.push((&core.l3, core)),
                }
            }
            CpuList::new(domains.iter().flat_map(|(_, c)| c.threads.iter().copied()))
        }
    }
}

pub(crate) fn place(
    spec: &VmSpec,
    host: &HostInfo,
    ctx: &PlanContext,
    notes: &mut Notes,
) -> Placement {
    let online: CpuList = CpuList::new(host.cpu.cpus.iter().filter(|c| c.online).map(|c| c.id));
    let cores = cores(host);
    let reserved = reserved(&ctx.host_config.cpu.reserved, &cores, &online, notes);
    let others: Vec<(&String, &CpuList)> = ctx
        .held
        .iter()
        .filter(|(id, _)| Some(*id) != spec.id.as_ref())
        .map(|(_, (name, cpus))| (name, cpus))
        .collect();
    let taken = union(others.iter().map(|(_, l)| *l));

    let mut p = Placement {
        reserved: reserved.clone(),
        nice: spec.cpu.vcpu_nice,
        ..Placement::default()
    };
    match &spec.cpu.pin {
        Pinning::None => p.mode = PinMode::None,
        Pinning::Shared => {
            p.mode = PinMode::Shared;
            let pool = online.difference(&reserved).difference(&taken);
            if pool.is_empty() {
                notes.error(
                    "placement.no_shared_cpus",
                    format!(
                        "共享池是空的：宿主机保留了 {reserved}，其余 CPU 都被独占虚拟机占用（{}）",
                        holders(&others)
                    ),
                );
            } else {
                notes.info(
                    "placement.shared",
                    format!(
                        "共享：vCPU 在 CPU {pool} 上浮动（不含宿主机保留的 {reserved}{}）",
                        if taken.is_empty() {
                            String::new()
                        } else {
                            format!("和独占虚拟机占用的 {taken}")
                        }
                    ),
                );
                p.pool = Some(pool);
            }
        }
        Pinning::Exclusive => {
            p.mode = PinMode::Exclusive;
            let keep = ctx.current.as_ref().and_then(|c| {
                let held = c.held.as_ref()?;
                (c.mode == PinMode::Exclusive
                    && c.vcpus.len() == spec.cpu.vcpus() as usize
                    && !held.intersects(&taken)
                    && !held.intersects(&reserved))
                .then(|| (c.vcpus.clone(), held.clone()))
            });
            if let Some((vcpus, held)) = &keep {
                notes.info(
                    "placement.exclusive_kept",
                    format!(
                        "独占：保持现在的物理核（CPU {held}），vCPU 依次绑在 CPU {}",
                        CpuList::new(vcpus.iter().copied())
                    ),
                );
            }
            if let Some((vcpus, held)) =
                keep.or_else(|| exclusive(spec, &cores, &reserved, &taken, &others, notes))
            {
                p.vcpus = vcpus;
                p.held = Some(held);
            }
        }
        Pinning::Manual(list) => {
            p.mode = PinMode::Manual;
            p.vcpus = manual(spec, host, list, &online, &reserved, &others, notes);
            if !p.vcpus.is_empty() {
                p.held = Some(list.clone());
            }
        }
    }

    p.emulator = match &spec.cpu.emulator_cpus {
        Some(list) => {
            let missing = list.difference(&online);
            if !missing.is_empty() {
                notes.error(
                    "placement.emulator_offline",
                    format!("cpu.emulator_cpus 里的 CPU {missing} 不存在或未上线"),
                );
            }
            Some(list.clone())
        }
        // QEMU's other threads go to the host's reserved CPUs, preferring
        // those in the vCPUs' L3 domains.
        None if p.pinned() && !reserved.is_empty() => {
            let domains: BTreeSet<&Vec<u32>> = p
                .vcpus
                .iter()
                .filter_map(|id| host.cpu.cpu(*id).map(|c| &c.l3))
                .collect();
            let near = CpuList::new(
                reserved
                    .cpus()
                    .iter()
                    .copied()
                    .filter(|id| host.cpu.cpu(*id).is_some_and(|c| domains.contains(&c.l3))),
            );
            Some(if near.is_empty() {
                reserved.clone()
            } else {
                near
            })
        }
        None => None,
    };

    if let Some(list) = &spec.cpu.iothread_cpus {
        let missing = list.difference(&online);
        if !missing.is_empty() {
            notes.error(
                "placement.iothread_offline",
                format!("cpu.iothread_cpus 里的 CPU {missing} 不存在或未上线"),
            );
        }
        p.iothreads = Some(list.clone());
    }

    p.l3_domains = p
        .vcpus
        .iter()
        .filter_map(|id| host.cpu.cpu(*id).map(|c| c.l3.clone()))
        .collect::<BTreeSet<_>>()
        .len();
    if p.l3_domains > 1 {
        notes.info(
            "placement.spans_l3",
            format!(
                "vCPU 分布在 {} 个 L3 缓存域上，跨域访问缓存会慢一些",
                p.l3_domains
            ),
        );
    }
    if p.pinned()
        && let Some(emu) = &p.emulator
    {
        notes.info(
            "placement.emulator",
            format!(
                "QEMU 的其他线程在 CPU {emu}{}",
                if spec.cpu.emulator_cpus.is_some() {
                    "（来自 cpu.emulator_cpus）"
                } else {
                    "（宿主机保留的核，优先选和 vCPU 同一个 L3 缓存域的）"
                }
            ),
        );
    }
    p
}

/// "vm-a 占用 2-5、vm-b 占用 8-11", or "没有其他虚拟机" when none.
fn holders(others: &[(&String, &CpuList)]) -> String {
    if others.is_empty() {
        return "没有其他虚拟机占用".into();
    }
    others
        .iter()
        .map(|(vm, cpus)| format!("{vm} 占用 {cpus}"))
        .collect::<Vec<_>>()
        .join("、")
}

fn manual(
    spec: &VmSpec,
    host: &HostInfo,
    list: &CpuList,
    online: &CpuList,
    reserved: &CpuList,
    others: &[(&String, &CpuList)],
    notes: &mut Notes,
) -> Vec<u32> {
    let missing = list.difference(online);
    if !missing.is_empty() {
        notes.error(
            "placement.pin_offline",
            format!("cpu.pin 里的 CPU {missing} 不存在或未上线"),
        );
        return Vec::new();
    }
    let mut clash = false;
    for (vm, cpus) in others {
        let both = CpuList::new(list.cpus().iter().copied().filter(|c| cpus.contains(*c)));
        if !both.is_empty() {
            clash = true;
            notes.error(
                "placement.pin_taken",
                format!("cpu.pin 里的 CPU {both} 正被虚拟机 {vm} 占用"),
            );
        }
    }
    if clash {
        return Vec::new();
    }
    if list.intersects(reserved) {
        let both = CpuList::new(
            list.cpus()
                .iter()
                .copied()
                .filter(|c| reserved.contains(*c)),
        );
        notes.warn(
            "placement.pin_reserved",
            format!("cpu.pin 用了宿主机保留的 CPU {both}，会和宿主机自己的任务争抢"),
        );
    }
    let t = spec.cpu.threads as usize;
    // With SMT in the guest, a list of whole host cores pairs each guest
    // core with one host core: the cores in ascending order, each one's
    // threads together. Otherwise vCPU i → the i-th smallest listed CPU.
    if t > 1
        && let Some(paired) = by_core(host, list, t)
    {
        notes.info(
            "placement.manual",
            format!(
                "手动绑核：客户机的每个核按顺序绑到 CPU {list} 里的一个物理核（超线程兄弟在一起），vCPU 依次绑到 CPU {}（来自 cpu.pin）",
                paired.iter().map(u32::to_string).collect::<Vec<_>>().join("、")
            ),
        );
        return paired;
    }
    let cpus = list.cpus().to_vec();
    if t > 1 {
        for chunk in cpus.chunks(t) {
            let same_core = host
                .cpu
                .cpu(chunk[0])
                .is_some_and(|c| chunk.iter().all(|id| c.siblings.contains(id)));
            if !same_core {
                notes.warn(
                    "placement.threads_split",
                    format!("客户机的同一个核（vCPU 对应宿主机 CPU {}）没有落在宿主机同一个物理核上，超线程拓扑会失真", CpuList::new(chunk.iter().copied())),
                );
                break;
            }
        }
    }
    notes.info(
        "placement.manual",
        format!("手动绑核：vCPU 依次绑到 CPU {list}（来自 cpu.pin）"),
    );
    cpus
}

/// `list` as whole host cores of `t` threads each, in core order: every
/// listed CPU's core must have exactly `t` of its threads listed.
fn by_core(host: &HostInfo, list: &CpuList, t: usize) -> Option<Vec<u32>> {
    let mut cores: Vec<Vec<u32>> = Vec::new();
    for id in list.cpus() {
        let siblings = &host.cpu.cpu(*id)?.siblings;
        let listed: Vec<u32> = siblings
            .iter()
            .copied()
            .filter(|s| list.contains(*s))
            .collect();
        if listed.len() != t {
            return None;
        }
        if !cores.contains(&listed) {
            cores.push(listed);
        }
    }
    cores.sort_by_key(|c| c[0]);
    Some(cores.concat())
}

/// The CPUs the host keeps (`cpu.reserved` of host.toml, `auto` worked
/// out for this host).
pub fn host_reserved(host: &HostInfo, config: &kiln_spec::HostConfig) -> CpuList {
    let online: CpuList = CpuList::new(host.cpu.cpus.iter().filter(|c| c.online).map(|c| c.id));
    reserved(
        &config.cpu.reserved,
        &cores(host),
        &online,
        &mut Notes::default(),
    )
}

/// Picks whole free cores: the fewest L3 domains, the fastest cores first.
/// Returns the vCPU CPUs and every CPU of the chosen cores.
fn exclusive(
    spec: &VmSpec,
    cores: &[Core],
    reserved: &CpuList,
    taken: &CpuList,
    others: &[(&String, &CpuList)],
    notes: &mut Notes,
) -> Option<(Vec<u32>, CpuList)> {
    const OTHERWISE: &str = "可以改用 pin = \"shared\"（共享）或 \"none\"";
    if cores.is_empty() {
        notes.error(
            "placement.no_topology",
            format!("读不到宿主机 CPU 拓扑，无法分配独占的核；{OTHERWISE}"),
        );
        return None;
    }

    let t = spec.cpu.threads as usize;
    let host_threads = cores.iter().map(|c| c.threads.len()).max().unwrap_or(1);
    let per_core = if t == 1 {
        1
    } else if t == host_threads {
        t
    } else {
        notes.error(
            "placement.thread_mismatch",
            format!(
                "客户机每核 {t} 个线程，宿主机每核 {host_threads} 个，无法按整核分配；把 cpu.threads 改成 1 或 {host_threads}，或者{OTHERWISE}"
            ),
        );
        return None;
    };
    let free: Vec<&Core> = cores
        .iter()
        .filter(|c| c.threads.len() >= per_core)
        .filter(|c| {
            c.threads
                .iter()
                .all(|id| !reserved.contains(*id) && !taken.contains(*id))
        })
        .collect();
    let needed = (spec.cpu.vcpus() as usize).div_ceil(per_core);
    if needed > free.len() {
        notes.error(
            "placement.no_free_cores",
            format!(
                "需要 {needed} 个空闲的物理核，现在只有 {} 个：宿主机保留了 {reserved}，{}。可以先停掉其他虚拟机、减少 vCPU，或者{OTHERWISE}",
                free.len(),
                holders(others)
            ),
        );
        return None;
    }

    // L3 domains, fastest first.
    let mut domains: Vec<(Vec<u32>, u32, Vec<&Core>)> = Vec::new();
    for core in &free {
        match domains.iter_mut().find(|d| d.0 == core.l3) {
            Some(d) => {
                d.1 = d.1.max(core.rank);
                d.2.push(core);
            }
            None => domains.push((core.l3.clone(), core.rank, vec![core])),
        }
    }
    domains.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.first().cmp(&b.0.first())));
    for d in &mut domains {
        d.2.sort_by(|a, b| b.rank.cmp(&a.rank).then(a.threads[0].cmp(&b.threads[0])));
    }

    // One domain if any can hold every vCPU, else fill domains in order.
    let mut chosen: Vec<&Core> = match domains.iter().find(|d| d.2.len() >= needed) {
        Some(d) => d.2[..needed].to_vec(),
        None => domains
            .iter()
            .flat_map(|d| d.2.iter().copied())
            .take(needed)
            .collect(),
    };
    chosen.sort_by_key(|c| c.threads[0]);

    let vcpus: Vec<u32> = chosen
        .iter()
        .flat_map(|c| c.threads[..per_core].iter().copied())
        .take(spec.cpu.vcpus() as usize)
        .collect();
    let held = CpuList::new(chosen.iter().flat_map(|c| c.threads.iter().copied()));
    notes.info(
        "placement.exclusive",
        format!(
            "独占：分到 {needed} 个空闲的物理核（CPU {held}），vCPU 依次绑到 CPU {}；按现在其他虚拟机的占用情况计算，实际在启动时分配",
            CpuList::new(vcpus.iter().copied())
        ),
    );
    Some((vcpus, held))
}
