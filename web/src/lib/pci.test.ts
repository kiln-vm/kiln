import { describe, expect, it } from 'vitest';
import type { PciDevice } from './api/types';
import { isPlumbing, pciClass, pciName, vendorShort } from './pci';

const gpu: PciDevice = {
  address: '0000:01:00.0', boot_vga: false, class: '0x030000', device: '0x28e0', vendor: '0x10de',
  vendor_name: 'NVIDIA Corporation', device_name: 'AD107M [GeForce RTX 4060 Max-Q / Mobile]',
};

describe('pci', () => {
  it('names devices for people', () => {
    expect(pciClass(gpu)).toBe('显卡');
    expect(pciName(gpu)).toBe('GeForce RTX 4060 Max-Q / Mobile');
    expect(vendorShort(gpu)).toBe('NVIDIA');
    expect(vendorShort({ ...gpu, vendor_name: 'Advanced Micro Devices, Inc. [AMD]' })).toBe('AMD');
    expect(pciName({ ...gpu, device_name: null })).toBe('10de:28e0');
    expect(pciClass({ ...gpu, class: '0x0c0330' })).toBe('USB 控制器');
    expect(pciClass({ ...gpu, class: '0x120000' })).toBe('处理加速器');
  });

  it('knows plumbing', () => {
    expect(isPlumbing({ ...gpu, class: '0x060400' })).toBe(true);
    expect(isPlumbing(gpu)).toBe(false);
  });
});
