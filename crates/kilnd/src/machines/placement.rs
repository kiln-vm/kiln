//! Where QEMU's threads run: affinity and nice values.

use super::*;

/// Pins each vCPU thread to its host CPU and every other QEMU thread to
/// the emulator CPUs, then applies the vCPU nice value.
pub(super) fn place(pid: Pid, vcpus: &[Vcpu], placement: &Placement) -> Result<(), String> {
    if let Some(pool) = &placement.pool {
        float_all(pid, pool)?;
    }
    if placement.pinned() {
        if vcpus.len() != placement.vcpus.len() {
            return Err(format!(
                "QEMU 有 {} 个 vCPU，计划为 {} 个 vCPU 安排了位置",
                vcpus.len(),
                placement.vcpus.len()
            ));
        }
        for (vcpu, &host) in vcpus.iter().zip(&placement.vcpus) {
            set_affinity(vcpu.thread_id, &[host])
                .map_err(|e| format!("无法把 vCPU {} 绑到 CPU {host}：{e}", vcpu.cpu_index))?;
        }
    }
    if let Some(emulator) = &placement.emulator {
        let vcpu_threads: HashSet<i32> = vcpus.iter().map(|v| v.thread_id).collect();
        for tid in threads(pid).map_err(|e| format!("无法列出 QEMU 的线程：{e}"))? {
            if !vcpu_threads.contains(&tid) {
                set_affinity(tid, emulator.cpus())
                    .map_err(|e| format!("无法把 QEMU 线程 {tid} 绑到 CPU {emulator}：{e}"))?;
            }
        }
    }
    if let Some(nice) = placement.nice {
        for vcpu in vcpus {
            set_nice(vcpu.thread_id, nice)
                .map_err(|e| format!("无法设置 vCPU {} 的优先级：{e}", vcpu.cpu_index))?;
        }
    }
    Ok(())
}

/// Places QEMU's threads, the disks' IO threads included, as `placement`
/// says.
pub(super) async fn place_threads(
    qmp: &Qmp,
    pid: Pid,
    placement: &Placement,
) -> Result<(), String> {
    let vcpus = qmp.vcpus().await.map_err(|e| e.to_string())?;
    place(pid, &vcpus, placement)?;
    if let Some(cpus) = &placement.iothreads {
        for io in qmp.iothreads().await.map_err(|e| e.to_string())? {
            set_affinity(io.thread_id, cpus.cpus())
                .map_err(|e| format!("无法把 IO 线程 {} 放到 CPU {cpus}：{e}", io.id))?;
        }
    }
    Ok(())
}

/// Lets every thread of QEMU run on any CPU of `pool`.
pub(super) fn float_all(pid: Pid, pool: &CpuList) -> Result<(), String> {
    for tid in threads(pid).map_err(|e| format!("无法列出 QEMU 的线程：{e}"))? {
        set_affinity(tid, pool.cpus())
            .map_err(|e| format!("无法把 QEMU 线程 {tid} 放到 CPU {pool}：{e}"))?;
    }
    Ok(())
}

/// Online CPUs, from sysfs.
pub(super) fn online_cpus() -> Option<CpuList> {
    fs::read_to_string("/sys/devices/system/cpu/online")
        .ok()?
        .trim()
        .parse()
        .ok()
}

pub(super) fn set_affinity(tid: i32, cpus: &[u32]) -> nix::Result<()> {
    let mut set = CpuSet::new();
    for &cpu in cpus {
        set.set(cpu as usize)?;
    }
    sched_setaffinity(Pid::from_raw(tid), &set)
}

pub(super) fn set_nice(tid: i32, nice: i32) -> io::Result<()> {
    // SAFETY: setpriority takes plain integers and touches no memory.
    let rc =
        unsafe { nix::libc::setpriority(nix::libc::PRIO_PROCESS, tid as nix::libc::id_t, nice) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Thread IDs of process `pid`.
pub(super) fn threads(pid: Pid) -> io::Result<Vec<i32>> {
    let mut tids = Vec::new();
    for entry in fs::read_dir(format!("/proc/{pid}/task"))? {
        if let Ok(tid) = entry?.file_name().to_string_lossy().parse() {
            tids.push(tid);
        }
    }
    Ok(tids)
}
