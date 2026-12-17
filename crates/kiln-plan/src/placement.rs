//! Where vCPUs and QEMU's other threads run on the host.

use std::collections::BTreeSet;

use kiln_hostinfo::HostInfo;
use kiln_spec::{CpuList, Pinning, VmSpec};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::Notes;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// Host CPU for each vCPU, in vCPU order; empty when vCPUs float.
    pub vcpus: Vec<u32>,
    /// Host CPUs for QEMU's other threads (I/O, emulation).
    #[schema(value_type = Option<String>)]
    pub emulator: Option<CpuList>,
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
struct Core {
    threads: Vec<u32>,
    l3: Vec<u32>,
    rank: u32,
}

pub(crate) fn place(spec: &VmSpec, host: &HostInfo, notes: &mut Notes) -> Placement {
    let online: CpuList = CpuList::new(host.cpu.cpus.iter().filter(|c| c.online).map(|c| c.id));
    let vcpus = match &spec.cpu.pin {
        Pinning::None => Vec::new(),
        Pinning::Manual(list) => manual(spec, host, list, &online, notes),
        Pinning::Auto => auto(spec, host, notes),
    };

    let vm_cpus = CpuList::new(vcpus.iter().copied());
    let emulator = match &spec.cpu.emulator_cpus {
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
        None if !vcpus.is_empty() => {
            let rest = online.difference(&vm_cpus);
            (!rest.is_empty()).then_some(rest)
        }
        None => None,
    };

    let l3_domains = vcpus
        .iter()
        .filter_map(|id| host.cpu.cpu(*id).map(|c| c.l3.clone()))
        .collect::<BTreeSet<_>>()
        .len();
    if l3_domains > 1 {
        notes.info(
            "placement.spans_l3",
            format!("vCPU 分布在 {l3_domains} 个 L3 缓存域上，跨域访问缓存会慢一些"),
        );
    }
    Placement {
        vcpus,
        emulator,
        nice: spec.tuning.vcpu_nice,
        l3_domains,
    }
}

fn manual(
    spec: &VmSpec,
    host: &HostInfo,
    list: &CpuList,
    online: &CpuList,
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
    // Keep the user's order: vCPU i → i-th listed CPU. CpuList sorts, so
    // the listed order is ascending.
    let cpus = list.cpus().to_vec();
    let t = spec.cpu.threads as usize;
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
    cpus
}

fn auto(spec: &VmSpec, host: &HostInfo, notes: &mut Notes) -> Vec<u32> {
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
    if cores.is_empty() {
        notes.warn("placement.no_topology", "读不到宿主机 CPU 拓扑，不自动绑核");
        return Vec::new();
    }

    let t = spec.cpu.threads as usize;
    let host_threads = cores.iter().map(|c| c.threads.len()).max().unwrap_or(1);
    let per_core = if t == 1 {
        1
    } else if t == host_threads {
        t
    } else {
        notes.warn(
            "placement.thread_mismatch",
            format!("客户机每核 {t} 个线程，宿主机每核 {host_threads} 个，无法对齐，不自动绑核"),
        );
        return Vec::new();
    };
    let usable: Vec<&Core> = cores
        .iter()
        .filter(|c| c.threads.len() >= per_core)
        .collect();
    let needed = spec.cpu.vcpus() as usize / per_core;
    if needed >= usable.len() {
        notes.warn(
            "placement.too_many_vcpus",
            format!(
                "需要 {needed} 个物理核，宿主机只有 {} 个，至少要给宿主机留一个核；不自动绑核",
                usable.len()
            ),
        );
        return Vec::new();
    }

    // L3 domains, fastest first.
    let mut domains: Vec<(Vec<u32>, u32, Vec<&Core>)> = Vec::new();
    for core in &usable {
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

    chosen
        .iter()
        .flat_map(|c| c.threads[..per_core].iter().copied())
        .collect()
}
