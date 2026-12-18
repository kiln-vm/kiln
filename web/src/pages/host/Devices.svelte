<script lang="ts">
  import type { HostInfo, VmDocument } from '../../lib/api/types';
  import { hostUse, isPlumbing, pciClass, pciId, pciName, vendorShort } from '../../lib/pci';

  let { host, docs, show = 'all' }: { host: HostInfo | null; docs: VmDocument[]; show?: 'all' | 'pci' | 'usb' } = $props();

  let plumbing = $state(false);
  let filter = $state('');

  const hex = (v: string) => v.replace(/^0x/, '').toLowerCase();

  /** VM names whose configuration passes through each PCI address / USB id. */
  const pciUsers = $derived.by(() => {
    const m = new Map<string, string[]>();
    for (const d of docs) for (const p of d.spec?.pci ?? []) m.set(p.address, [...(m.get(p.address) ?? []), d.name]);
    return m;
  });
  const usbUsers = $derived.by(() => {
    const m = new Map<string, string[]>();
    for (const d of docs)
      for (const u of d.spec?.usb ?? []) {
        const k = `${hex(u.vendor)}:${hex(u.product)}`;
        m.set(k, [...(m.get(k) ?? []), d.name]);
      }
    return m;
  });

  const q = $derived(filter.trim().toLowerCase());
  const pci = $derived(
    (host?.pci ?? []).filter((d) => {
      if (!plumbing && isPlumbing(d) && !pciUsers.has(d.address)) return false;
      if (!q) return true;
      return [d.address, pciId(d), pciName(d), d.vendor_name ?? '', d.driver ?? '', pciClass(d)].some((s) => s.toLowerCase().includes(q));
    }),
  );
  const usb = $derived(
    (host?.usb ?? []).filter((u) => {
      if (!q) return true;
      return [u.port_path, `${hex(u.vendor)}:${hex(u.product)}`, u.product_name ?? '', u.manufacturer_name ?? ''].some((s) =>
        s.toLowerCase().includes(q),
      );
    }),
  );
  /** IOMMU groups with more than one device: they go to a VM together. */
  const groupSize = $derived.by(() => {
    const m = new Map<number, number>();
    for (const d of host?.pci ?? []) if (d.iommu_group != null) m.set(d.iommu_group, (m.get(d.iommu_group) ?? 0) + 1);
    return m;
  });
</script>

<div class="body">
  <div class="bar">
    <input class="input" type="search" placeholder="按地址、ID、名称、驱动筛选" aria-label="筛选设备" bind:value={filter} />
    {#if show !== 'usb'}
      <label class="check"><input type="checkbox" bind:checked={plumbing} />显示桥和平台设备</label>
    {/if}
  </div>

  {#if show !== 'usb'}
    <section class="panel" aria-labelledby="d-pci">
      <h2 id="d-pci">PCI 设备<span class="aside">{pci.length} / {host?.pci.length ?? 0} 个</span></h2>
      <div class="scroll">
        <table class="t">
          <thead><tr>
            <th scope="col">地址</th><th scope="col">类型</th><th scope="col">名称</th><th scope="col">ID</th>
            <th scope="col">驱动</th><th scope="col">IOMMU 组</th><th scope="col">宿主机在用</th><th scope="col">配置里直通给</th>
          </tr></thead>
          <tbody>
            {#each pci as d (d.address)}
              {@const users = pciUsers.get(d.address)}
              <tr class:used={d.host_use && d.host_use.length > 0}>
                <td class="m">{d.address.replace(/^0000:/, '')}</td>
                <td>{pciClass(d)}</td>
                <td class="name"><span class="vendor">{vendorShort(d)}</span> {pciName(d)}{#if d.boot_vga}<span class="tag">启动显卡</span>{/if}</td>
                <td class="m">{pciId(d)}</td>
                <td class="m" class:vfio={d.driver === 'vfio-pci'}>{d.driver ?? '—'}</td>
                <td class="m">{d.iommu_group ?? '—'}{#if d.iommu_group != null && (groupSize.get(d.iommu_group) ?? 0) > 1}<span class="muted">（共 {groupSize.get(d.iommu_group)} 个）</span>{/if}</td>
                <td class="use">{#each d.host_use ?? [] as u, i (i)}<div>{hostUse(u)}</div>{:else}<span class="muted">—</span>{/each}</td>
                <td>{#each users ?? [] as vm, i (vm)}{i ? '、' : ''}<a href={`/vms/${encodeURIComponent(vm)}/devices`}>{vm}</a>{:else}<span class="muted">—</span>{/each}</td>
              </tr>
            {:else}
              <tr><td colspan="8" class="muted">{host ? '没有符合的设备。' : '读取中…'}</td></tr>
            {/each}
          </tbody>
        </table>
      </div>
      <p class="foot">「宿主机在用」的设备直通出去，宿主机就失去它（比如正在显示画面的显卡、系统盘所在的控制器）：Kiln 默认拒绝，在 <code class="m">[[pci]]</code> 写 <code class="m">force = true</code> 才放行。</p>
    </section>
  {/if}

  {#if show !== 'pci'}
    <section class="panel" aria-labelledby="d-usb">
      <h2 id="d-usb">USB 设备<span class="aside">{usb.length} 个</span></h2>
      <div class="scroll">
        <table class="t">
          <thead><tr>
            <th scope="col">总线-端口</th><th scope="col">名称</th><th scope="col">厂商</th><th scope="col">ID</th>
            <th scope="col">速度</th><th scope="col">配置里直通给</th>
          </tr></thead>
          <tbody>
            {#each usb as u (u.port_path)}
              {@const id = `${hex(u.vendor)}:${hex(u.product)}`}
              <tr>
                <td class="m">{u.port_path}</td>
                <td>{u.product_name ?? '—'}</td>
                <td>{u.manufacturer_name ?? '—'}</td>
                <td class="m">{id}</td>
                <td class="m">{u.speed ? `${u.speed} Mbit/s` : '—'}</td>
                <td>{#each usbUsers.get(id) ?? [] as vm, i (vm)}{i ? '、' : ''}<a href={`/vms/${encodeURIComponent(vm)}/devices`}>{vm}</a>{:else}<span class="muted">—</span>{/each}</td>
              </tr>
            {:else}
              <tr><td colspan="6" class="muted">{host ? '没有符合的设备。' : '读取中…'}</td></tr>
            {/each}
          </tbody>
        </table>
      </div>
    </section>
  {/if}
</div>

<style>
  .body { padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 12px; }
  .bar { display: flex; flex-wrap: wrap; align-items: center; gap: 14px; }
  .bar .input { width: 320px; max-width: 100%; }
  .check { display: inline-flex; align-items: center; gap: 6px; font-size: 12.5px; }
  .scroll { overflow-x: auto; }
  .name { white-space: normal; min-width: 240px; }
  .vendor { color: var(--text-3); }
  .tag { margin-left: 6px; font-size: 11px; padding: 0 4px; border: 1px solid var(--line); color: var(--text-2); }
  .vfio { color: var(--accent); font-weight: 600; }
  .use { white-space: normal; color: var(--warn); font-size: 12px; }
  tr.used td:first-child { box-shadow: inset 3px 0 0 var(--warn-dot); }
  .foot { margin: 0; padding: 8px 12px; border-top: 1px solid var(--line-faint); font-size: 12px; color: var(--text-3); }
  code { font-size: 11.5px; }
</style>
