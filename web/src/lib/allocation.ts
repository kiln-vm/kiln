// CPU allocation: host cores grouped by L3, who holds what, and moving one
// guest core of a running VM to another host core.
import type { CpuAllocation, LogicalCpu, VmCpus } from './api/types';
import { formatCpus, parseCpus } from './cpus';

/** A physical host core: its online threads, ascending. */
export type HostCore = { core: number; threads: number[] };

/** Physical cores per L3 cache domain (a CCD on Ryzen), in CPU order. */
export function coresByL3(cpus: LogicalCpu[]): HostCore[][] {
  const online = new Set(cpus.filter((c) => c.online).map((c) => c.id));
  const groups = new Map<string, HostCore[]>();
  const seen = new Set<string>();
  for (const c of [...cpus].sort((a, b) => a.id - b.id)) {
    if (!c.online) continue;
    const threads = c.siblings.filter((s) => online.has(s));
    const key = threads.join(',');
    if (seen.has(key)) continue;
    seen.add(key);
    const l3 = c.l3.length ? `${c.l3[0]}` : `p${c.package}`;
    if (!groups.has(l3)) groups.set(l3, []);
    groups.get(l3)!.push({ core: c.core, threads });
  }
  return [...groups.values()];
}

/** A guest core: its vCPU numbers and the host CPUs they are pinned to. */
export type GuestCore = { index: number; vcpus: number[]; cpus: number[] };

/** The guest cores of a pinned VM; none when its vCPUs float. */
export function guestCores(vm: VmCpus): GuestCore[] {
  const t = Math.max(1, vm.threads);
  const out: GuestCore[] = [];
  const v = vm.placement.vcpus;
  for (let i = 0; i < v.length; i += t) {
    const vcpus = [...Array(Math.min(t, v.length - i)).keys()].map((k) => i + k);
    out.push({ index: i / t, vcpus, cpus: vcpus.map((k) => v[k]!) });
  }
  return out;
}

/** Every host CPU some VM holds (whole cores for `exclusive`) or runs a pinned vCPU on. */
export function heldCpus(alloc: CpuAllocation): Map<number, string> {
  const out = new Map<number, string>();
  for (const vm of alloc.vms) {
    const p = vm.placement;
    for (const c of [...(p.held ? parseCpus(p.held) : []), ...p.vcpus]) out.set(c, vm.vm);
  }
  return out;
}

/** Why a guest core of `vm` cannot go to host core `to`, or null when it can. */
export function whyNot(alloc: CpuAllocation, vm: VmCpus, to: HostCore): string | null {
  const reserved = new Set(parseCpus(alloc.reserved));
  if (to.threads.some((c) => reserved.has(c))) return '宿主机保留的核';
  const held = heldCpus(alloc);
  const other = to.threads.map((c) => held.get(c)).find((v) => v !== undefined);
  if (other === vm.vm) return '已经是这台虚拟机的核';
  if (other) return `虚拟机 ${other} 在用`;
  if (to.threads.length < vm.threads) return `这个核只有 ${to.threads.length} 个线程`;
  return null;
}

/** The `cpu.pin` list after moving guest core `g` of `vm` onto host core `to`. */
export function movedPin(vm: VmCpus, g: GuestCore, to: HostCore): string {
  const moved = new Set(g.cpus);
  const rest = vm.placement.vcpus.filter((c) => !moved.has(c));
  return formatCpus([...rest, ...to.threads.slice(0, g.cpus.length)]);
}
