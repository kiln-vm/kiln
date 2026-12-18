<script lang="ts">
  import { ApiError, call } from '../../lib/api/client';
  import type { HostInfo, UsbAttached, UsbDevice, VmSpec } from '../../lib/api/types';
  import { hostUse, pciClass, pciName, vendorShort } from '../../lib/pci';

  let { name, spec, host, running }: { name: string; spec: VmSpec | null; host: HostInfo | null; running: boolean } = $props();

  const hex = (v: string | null | undefined) => (v ?? '').replace(/^0x/, '').toLowerCase();
  const usbKey = (v: string | null | undefined, p: string | null | undefined) => `${hex(v)}:${hex(p)}`;

  let attached = $state<UsbAttached[] | null>(null);
  let busy = $state('');
  let error = $state('');
  let pick = $state('');

  async function loadUsb() {
    if (!running) {
      attached = null;
      return;
    }
    try {
      attached = await call('list_usb', { path: { name } });
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }
  $effect(() => {
    void running;
    void loadUsb();
  });

  function hostUsb(bus: number | null | undefined, addr: number | null | undefined): UsbDevice | undefined {
    return host?.usb.find((u) => u.bus === bus && u.device === addr);
  }
  function usbName(u: UsbDevice | undefined, fallback: string): string {
    return u ? [u.manufacturer_name, u.product_name].filter(Boolean).join(' ') || fallback : fallback;
  }

  /** Host devices not in this VM now, and not hubs. */
  const pluggable = $derived(
    (host?.usb ?? []).filter(
      (u) =>
        !/hub/i.test(u.product_name ?? '') &&
        !(attached ?? []).some((a) => a.bus === u.bus && a.addr === u.device),
    ),
  );

  async function attach() {
    const u = pluggable.find((d) => `${d.bus}-${d.device}` === pick);
    if (!u) return;
    busy = 'attach';
    error = '';
    try {
      await call('attach_usb', { path: { name }, body: { bus: u.bus, addr: u.device } });
      pick = '';
      await loadUsb();
    } catch (e) {
      error = `插入失败：${e instanceof ApiError ? e.message : String(e)}`;
    } finally {
      busy = '';
    }
  }

  async function detach(id: string) {
    if (!confirm(`从 ${name} 拔出 USB 设备 ${id}？客户机会看到设备被拔掉。`)) return;
    busy = id;
    error = '';
    try {
      attached = await call('detach_usb', { path: { name, id } });
    } catch (e) {
      error = `拔出失败：${e instanceof ApiError ? e.message : String(e)}`;
    } finally {
      busy = '';
    }
  }
</script>

<div class="body">
  {#if error}<div class="banner" role="alert"><strong>出错</strong>{error}</div>{/if}

  <section class="panel" aria-labelledby="vd-pci">
    <h2 id="vd-pci">直通的 PCI 设备<span class="aside">启动时绑到 vfio-pci，停止时换回原驱动；运行中不能拔</span></h2>
    <div class="scroll">
      <table class="t">
        <thead><tr><th scope="col">地址</th><th scope="col">类型</th><th scope="col">名称</th><th scope="col">IOMMU 组</th><th scope="col">现在的驱动</th><th scope="col">说明</th></tr></thead>
        <tbody>
          {#each spec?.pci ?? [] as p (p.address)}
            {@const d = host?.pci.find((x) => x.address === p.address)}
            <tr>
              <td class="m">{p.address.replace(/^0000:/, '')}</td>
              <td>{d ? pciClass(d) : '—'}</td>
              <td class="name">{#if d}<span class="muted">{vendorShort(d)}</span> {pciName(d)}{:else}<span class="bad">宿主机上没有这个设备</span>{/if}</td>
              <td class="m">{d?.iommu_group ?? '—'}</td>
              <td class="m" class:vfio={d?.driver === 'vfio-pci'}>{d ? (d.driver ?? '无') : '—'}</td>
              <td class="note">
                {#each d?.host_use ?? [] as u, i (i)}<div class="warn">宿主机在用：{hostUse(u)}{p.force ? '（已写 force）' : ''}</div>{/each}
                {#if p.rom}<div>ROM：<span class="m">{p.rom}</span></div>{/if}
              </td>
            </tr>
          {:else}
            <tr><td colspan="6" class="muted">配置里没有直通 PCI 设备。</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
  </section>

  <section class="panel" aria-labelledby="vd-usbcfg">
    <h2 id="vd-usbcfg">配置里的 USB 设备<span class="aside">启动时接入</span></h2>
    <div class="scroll">
      <table class="t">
        <thead><tr><th scope="col">ID</th><th scope="col">名称</th><th scope="col">客户机端口</th><th scope="col">宿主机上</th><th scope="col">没插时</th></tr></thead>
        <tbody>
          {#each spec?.usb ?? [] as u, i (i)}
            {@const present = (host?.usb ?? []).filter((h) => usbKey(h.vendor, h.product) === usbKey(u.vendor, u.product))}
            <tr>
              <td class="m">{usbKey(u.vendor, u.product)}</td>
              <td>{usbName(present[0], '—')}</td>
              <td class="m">{u.port ?? '自动'}</td>
              <td>{#if present.length}<span class="ok">已插（{present.map((h) => h.port_path).join('、')}）</span>{:else}<span class="warn">没插</span>{/if}</td>
              <td>{u.optional ? '跳过' : '不能启动'}</td>
            </tr>
          {:else}
            <tr><td colspan="5" class="muted">配置里没有 USB 设备。</td></tr>
          {/each}
        </tbody>
      </table>
    </div>
  </section>

  <section class="panel" aria-labelledby="vd-usb">
    <h2 id="vd-usb">现在接入的 USB 设备</h2>
    {#if !running}
      <p class="wait">虚拟机没有在运行。</p>
    {:else}
      <div class="scroll">
        <table class="t">
          <thead><tr><th scope="col">设备 ID</th><th scope="col">名称</th><th scope="col">ID</th><th scope="col">总线 / 地址</th><th scope="col"></th></tr></thead>
          <tbody>
            {#each attached ?? [] as a (a.id)}
              {@const h = hostUsb(a.bus, a.addr)}
              <tr>
                <td class="m">{a.id}</td>
                <td>{usbName(h, '—')}</td>
                <td class="m">{a.vendor ? usbKey(a.vendor, a.product) : '—'}</td>
                <td class="m">{a.bus ?? '—'} / {a.addr ?? '—'}</td>
                <td class="act"><button class="btn small" type="button" disabled={!!busy} onclick={() => detach(a.id)}>拔出</button></td>
              </tr>
            {:else}
              <tr><td colspan="5" class="muted">{attached ? '没有。' : '读取中…'}</td></tr>
            {/each}
          </tbody>
        </table>
      </div>
      <div class="plug">
        <label for="vd-pick">插入宿主机上的设备</label>
        <select id="vd-pick" class="input" bind:value={pick}>
          <option value="">选择设备…</option>
          {#each pluggable as u (u.port_path)}
            <option value={`${u.bus}-${u.device}`}>{u.port_path} · {usbName(u, usbKey(u.vendor, u.product))} · {usbKey(u.vendor, u.product)}</option>
          {/each}
        </select>
        <button class="btn primary" type="button" disabled={!pick || !!busy} onclick={attach}>插入</button>
        <span class="muted">只对这次运行；要每次启动都接入，写进配置的 <code class="m">[[usb]]</code>。</span>
      </div>
    {/if}
  </section>
</div>

<style>
  .body { padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 12px; }
  .scroll { overflow-x: auto; }
  .wait { margin: 0; padding: 12px; color: var(--text-3); }
  .name { white-space: normal; }
  .note { white-space: normal; font-size: 12px; }
  .vfio { color: var(--accent); font-weight: 600; }
  .warn { color: var(--warn); }
  .ok { color: var(--ok); }
  .bad { color: var(--bad); }
  .act { width: 70px; text-align: right; }
  .small { height: 22px; padding: 0 8px; font-size: 12px; }
  .plug { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; padding: 10px 12px; border-top: 1px solid var(--line-faint); font-size: 12.5px; }
  .plug select { min-width: 360px; max-width: 100%; }
  .plug .muted { font-size: 12px; }
  code { font-size: 11.5px; }
</style>
