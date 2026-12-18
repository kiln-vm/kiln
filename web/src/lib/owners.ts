import type { VmStatus } from './api/types';
import type { Owner } from './ui/CpuMap.svelte';
import { parseCpus } from './cpus';

/** Colours for VMs on CPU maps, restrained and told apart. */
export const VM_COLORS = ['#2f6fb5', '#2e8540', '#8a5a00', '#6b4fa0', '#0f766e', '#9f1239'];

/** Which VM holds each CPU: its held cores (exclusive) or vCPU CPUs. */
export function cpuOwners(statuses: VmStatus[]): Map<number, Owner> {
  const out = new Map<number, Owner>();
  statuses.forEach((s, i) => {
    const p = s.placement;
    if (!p) return;
    const color = VM_COLORS[i % VM_COLORS.length]!;
    const mode = p.mode === 'exclusive' ? '独占' : p.mode === 'shared' ? '共享' : p.mode === 'manual' ? '指定' : '不绑';
    const cpus = p.held ? parseCpus(p.held) : p.vcpus;
    for (const c of cpus) out.set(c, { label: `${s.vm}（${mode}）`, color });
  });
  return out;
}
