import type { HostUse, PciDevice } from './api/types';

/** PCI class code → what the device is, by base class and subclass. */
const CLASSES: Record<string, string> = {
  '0108': 'NVMe 控制器',
  '0106': 'SATA 控制器',
  '0200': '有线网卡',
  '0280': '无线网卡',
  '0300': '显卡',
  '0302': '显卡（3D）',
  '0380': '显示控制器',
  '0401': '音频设备',
  '0403': '音频控制器',
  '0480': '多媒体控制器',
  '0600': '主桥',
  '0601': 'ISA 桥',
  '0604': 'PCI 桥',
  '0806': 'IOMMU',
  '0c03': 'USB 控制器',
  '0c05': 'SMBus',
  '1080': '加密控制器',
};
const BASES: Record<string, string> = {
  '01': '存储控制器',
  '02': '网络控制器',
  '03': '显示设备',
  '04': '多媒体设备',
  '06': '桥',
  '08': '系统外设',
  '0c': '串行总线控制器',
  '10': '加密控制器',
  '12': '处理加速器',
};

function hex(v: string): string {
  return v.replace(/^0x/, '').toLowerCase();
}

export function pciClass(d: PciDevice): string {
  const c = hex(d.class);
  return CLASSES[c.slice(0, 4)] ?? BASES[c.slice(0, 2)] ?? `类 ${c}`;
}

/** `10de:28e0` */
export function pciId(d: PciDevice): string {
  return `${hex(d.vendor)}:${hex(d.device)}`;
}

/** Bridges and other platform plumbing nobody passes through. */
export function isPlumbing(d: PciDevice): boolean {
  const base = hex(d.class).slice(0, 2);
  return base === '06' || base === '08' || hex(d.class).startsWith('0c05');
}

/** The name pci.ids gives it, shortened: `AD107M [GeForce RTX 4060 Max-Q / Mobile]` → `GeForce RTX 4060 Max-Q / Mobile`. */
export function pciName(d: PciDevice): string {
  const n = d.device_name;
  if (!n) return pciId(d);
  const bracket = n.match(/\[([^\]]+)\]/);
  return bracket?.[1] ?? n;
}

export function vendorShort(d: PciDevice): string {
  const v = d.vendor_name;
  if (!v) return hex(d.vendor);
  const bracket = v.match(/\[([^\]]+)\]/);
  return bracket?.[1] ?? v.replace(/,? (Corporation|Inc\.|Co\., Ltd\.|Technology.*|Semiconductor.*)$/, '');
}

export function hostUse(u: HostUse): string {
  switch (u.kind) {
    case 'display':
      return `正在显示画面（${u.connector}）`;
    case 'storage':
      return `${u.device} 挂载在 ${u.mounts.slice(0, 3).join('、')}${u.mounts.length > 3 ? ' 等' : ''}`;
    case 'network':
      return `默认路由走网卡 ${u.interface}`;
  }
}
