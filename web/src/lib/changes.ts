import type { HostChange } from './api/types';

/** One line for a planned host change, in the UI's words. */
export function describeChange(c: HostChange): string {
  switch (c.kind) {
    case 'service':
      return `启动服务 ${c.unit}`;
    case 'vfio_bind':
      return c.from_driver ? `${c.address} 从 ${c.from_driver} 解绑，绑到 vfio-pci` : `${c.address} 绑到 vfio-pci`;
    case 'kvm_param':
      return `KVM 参数 ${c.name} 设为 ${c.to}${c.from != null ? `（现在是 ${c.from}）` : ''}`;
    case 'cpu_governor':
      return `CPU ${c.cpus} 调频设为 ${c.to}${c.from ? `（现在是 ${c.from}）` : ''}`;
    case 'isolate_host':
      return `宿主机进程（${c.units.join('、')}）限制在 CPU ${c.allowed_cpus}`;
    case 'irq_affinity':
      return `中断迁到 CPU ${c.cpus}`;
  }
}
