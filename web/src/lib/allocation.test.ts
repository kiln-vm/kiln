import { describe, expect, it } from 'vitest';
import type { CpuAllocation, LogicalCpu, VmCpus } from './api/types';
import { coresByL3, guestCores, movedPin, whyNot } from './allocation';

// 2 L3 domains × 2 cores × 2 threads; CPU n and n+4 are one core.
const cpus: LogicalCpu[] = [...Array(8).keys()].map((id) => ({
  id, online: true, core: id % 4, die: 0, package: 0,
  siblings: [id % 4, (id % 4) + 4], l3: id % 4 < 2 ? [0, 1, 4, 5] : [2, 3, 6, 7],
}));
const win: VmCpus = { vm: 'win', threads: 2, placement: { mode: 'manual', vcpus: [1, 5], l3_domains: 1 } };
const alloc: CpuAllocation = { reserved: '0,4', vms: [win] };

describe('allocation', () => {
  it('groups cores by L3 with their siblings', () => {
    expect(coresByL3(cpus)).toEqual([
      [{ core: 0, threads: [0, 4] }, { core: 1, threads: [1, 5] }],
      [{ core: 2, threads: [2, 6] }, { core: 3, threads: [3, 7] }],
    ]);
  });
  it('moves a guest core to a free host core, siblings together', () => {
    const [g] = guestCores(win);
    expect(g).toEqual({ index: 0, vcpus: [0, 1], cpus: [1, 5] });
    const to = { core: 3, threads: [3, 7] };
    expect(whyNot(alloc, win, to)).toBeNull();
    expect(movedPin(win, g!, to)).toBe('3,7');
  });
  it('refuses reserved, own and taken cores', () => {
    expect(whyNot(alloc, win, { core: 0, threads: [0, 4] })).toBe('宿主机保留的核');
    expect(whyNot(alloc, win, { core: 1, threads: [1, 5] })).toBe('已经是这台虚拟机的核');
    const other: VmCpus = { vm: 'b', threads: 1, placement: { mode: 'exclusive', vcpus: [2], held: '2,6', l3_domains: 1 } };
    expect(whyNot({ ...alloc, vms: [win, other] }, win, { core: 2, threads: [2, 6] })).toBe('虚拟机 b 在用');
  });
  it('has no guest cores when vCPUs float', () => {
    expect(guestCores({ vm: 's', threads: 1, placement: { mode: 'shared', vcpus: [], l3_domains: 0 } })).toEqual([]);
  });
});
