<!--
  PCI 直通: the devices in the configuration, with what the host says
  about each now (driver, whether the host uses it, its IOMMU group), and
  adding one of the host's devices.
-->
<script lang="ts">
  import { Button, Checkbox, ComboBox, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, TextInput } from 'carbon-components-svelte';
  import type { HostInfo, PciDevice, VmSpec } from '../../../lib/api/types';
  import { hostUse, isPlumbing, pciClass, pciName, vendorShort } from '../../../lib/pci';
  import type { VmDraft } from '../../../lib/vmDraft.svelte';

  let { draft, spec, host }: { draft: VmDraft; spec: VmSpec; host: HostInfo | null } = $props();

  const pcis = $derived(spec.pci ?? []);
  const short = (a: string) => a.replace(/^0000:/, '');
  const same = (a: string, b: string) => short(a).toLowerCase() === short(b).toLowerCase();
  const of = (address: string) => host?.pci.find((d) => same(d.address, address));
  const taken = (d: PciDevice) => pcis.some((p) => same(p.address, d.address));

  /** Devices sharing an IOMMU group with `d` that are not passed through too. */
  function groupMissing(d: PciDevice | undefined): PciDevice[] {
    if (!d || d.iommu_group == null) return [];
    return (host?.pci ?? []).filter((x) => x.iommu_group === d.iommu_group && x.address !== d.address && !isPlumbing(x) && !taken(x));
  }
  const add = (d: PciDevice) => void draft.edit([{ path: ['pci', pcis.length], value: { address: short(d.address) } }]);

  const choices = $derived(
    (host?.pci ?? []).filter((d) => !isPlumbing(d) && !taken(d)).map((d) => ({
      id: d.address,
      text: `${short(d.address)}　${pciClass(d)}　${vendorShort(d)} ${pciName(d)}${d.iommu_group != null ? `　组 ${d.iommu_group}` : ''}`,
    })),
  );
  let picked = $state<string | undefined>(undefined);
</script>

<section class="panel" aria-labelledby="pci-list">
  <h2 id="pci-list">直通的 PCI 设备<span class="aside">启动时绑到 vfio-pci，停止时换回原驱动；运行中不能拔</span></h2>
  <div class="scroll">
    <Table size="medium">
      <TableHead>
        <TableRow>
          <TableHeader>地址</TableHeader><TableHeader>设备</TableHeader><TableHeader>IOMMU 组</TableHeader>
          <TableHeader>现在的驱动</TableHeader><TableHeader>宿主机在用也直通</TableHeader><TableHeader>ROM 文件</TableHeader><TableHeader><span class="sr">操作</span></TableHeader>
        </TableRow>
      </TableHead>
      <TableBody>
        {#each pcis as p, i (i)}
          {@const d = of(p.address)}
          {@const missing = groupMissing(d)}
          <TableRow>
            <TableCell><span class="m">{short(p.address)}</span></TableCell>
            <TableCell>
              {#if d}
                <div>{pciClass(d)}　<span class="muted">{vendorShort(d)}</span> {pciName(d)}</div>
                {#each d.host_use ?? [] as u, k (k)}<div class="warn">宿主机在用：{hostUse(u)}</div>{/each}
                {#if missing.length}
                  <div class="warn">同一 IOMMU 组还有 {missing.map((x) => short(x.address)).join('、')}，要一起直通
                    <Button kind="ghost" size="small" on:click={() => missing.forEach((x, k) => void draft.edit([{ path: ['pci', pcis.length + k], value: { address: short(x.address) } }]))}>一起加入</Button>
                  </div>
                {/if}
              {:else}
                <span class="bad">宿主机上没有这个设备</span>
              {/if}
            </TableCell>
            <TableCell><span class="m">{d?.iommu_group ?? '—'}</span></TableCell>
            <TableCell><span class="m" class:vfio={d?.driver === 'vfio-pci'}>{d ? (d.driver ?? '无') : '—'}</span></TableCell>
            <TableCell><Checkbox labelText="宿主机在用也直通" hideLabel checked={p.force ?? false} on:check={(e) => draft.set(['pci', i, 'force'], e.detail, false)} /></TableCell>
            <TableCell><TextInput hideLabel labelText="ROM 文件" size="sm" placeholder="用设备自带的" value={p.rom ?? ''} on:change={(e) => draft.set(['pci', i, 'rom'], String(e.detail ?? '').trim())} /></TableCell>
            <TableCell><Button kind="danger-ghost" size="small" on:click={() => void draft.edit([{ path: ['pci', i] }])}>移除</Button></TableCell>
          </TableRow>
        {:else}
          <TableRow><TableCell colspan={7}><span class="muted">没有直通设备。</span></TableCell></TableRow>
        {/each}
      </TableBody>
    </Table>
  </div>
  <div class="add">
    <ComboBox labelText="加入宿主机的 PCI 设备" placeholder="输入地址、类型或名称筛选" items={choices} bind:selectedId={picked}
      shouldFilterItem={(item, value) => !value || item.text.toLowerCase().includes(value.toLowerCase())} />
    <Button size="field" disabled={!picked} on:click={() => { const d = host?.pci.find((x) => x.address === picked); if (d) add(d); picked = undefined; }}>加入</Button>
  </div>
  <p class="hint">宿主机正在用的设备（亮着的屏幕、挂载的硬盘、默认路由的网卡）默认不让直通；勾上「宿主机在用也直通」会改成只警告。</p>
</section>

<style>
  .scroll { overflow-x: auto; }
  .warn { color: var(--warn); font-size: 12px; }
  .bad { color: var(--bad); }
  .vfio { color: var(--accent); font-weight: 600; }
  .add { display: flex; gap: 8px; align-items: flex-end; padding: 12px; border-top: 1px solid var(--line-faint); }
  .add :global(.bx--list-box__wrapper) { flex: 1; max-width: 720px; }
  .hint { margin: 0; padding: 0 12px 12px; font-size: 12px; color: var(--text-3); }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
</style>
