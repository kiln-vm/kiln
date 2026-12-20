<!--
  USB 设备: the devices the configuration connects at start, and while the
  VM runs, what is plugged in now (plug and unplug for this run only).
-->
<script lang="ts">
  import { Button, Checkbox, ComboBox, InlineNotification, Table, TableBody, TableCell, TableHead, TableHeader, TableRow, TextInput } from 'carbon-components-svelte';
  import { ApiError, call } from '../../../lib/api/client';
  import type { HostInfo, UsbAttached, UsbDevice, VmSpec } from '../../../lib/api/types';
  import { isHub, usbKey, usbName } from '../../../lib/usb';
  import type { VmDraft } from '../../../lib/vmDraft.svelte';

  let { draft, spec, host, name, running }: { draft: VmDraft; spec: VmSpec; host: HostInfo | null; name: string; running: boolean } = $props();

  const usbs = $derived(spec.usb ?? []);
  const present = (vendor: string, product: string) => (host?.usb ?? []).filter((h) => usbKey(h.vendor, h.product) === usbKey(vendor, product));
  const label = (u: UsbDevice) => `${usbName(u, usbKey(u.vendor, u.product))}　${usbKey(u.vendor, u.product)}　端口 ${u.port_path}`;

  // Into the configuration.
  const cfgChoices = $derived(
    (host?.usb ?? [])
      .filter((u) => !isHub(u) && !usbs.some((c) => usbKey(c.vendor, c.product) === usbKey(u.vendor, u.product)))
      .map((u) => ({ id: `${u.bus}-${u.device}`, text: label(u) })),
  );
  let cfgPick = $state<string | undefined>(undefined);
  function addToConfig() {
    const u = host?.usb.find((x) => `${x.bus}-${x.device}` === cfgPick);
    if (u) void draft.edit([{ path: ['usb', usbs.length], value: { vendor: u.vendor, product: u.product, optional: true } }]);
    cfgPick = undefined;
  }

  // Plugged in now.
  let attached = $state<UsbAttached[] | null>(null);
  let busy = $state('');
  let error = $state('');
  let livePick = $state<string | undefined>(undefined);

  async function load() {
    if (!running) { attached = null; return; }
    try { attached = await call('list_usb', { path: { name } }); } catch (e) { error = e instanceof Error ? e.message : String(e); }
  }
  $effect(() => { void running; void load(); });

  const liveChoices = $derived(
    (host?.usb ?? [])
      .filter((u) => !isHub(u) && !(attached ?? []).some((a) => a.bus === u.bus && a.addr === u.device))
      .map((u) => ({ id: `${u.bus}-${u.device}`, text: label(u) })),
  );
  async function plug() {
    const u = host?.usb.find((x) => `${x.bus}-${x.device}` === livePick);
    if (!u) return;
    busy = 'plug'; error = '';
    try {
      await call('attach_usb', { path: { name }, body: { bus: u.bus, addr: u.device } });
      livePick = undefined;
      await load();
    } catch (e) {
      error = `插入失败：${e instanceof ApiError ? e.message : String(e)}`;
    } finally { busy = ''; }
  }
  async function unplug(id: string) {
    if (!confirm(`从 ${name} 拔出 USB 设备 ${id}？客户机会看到设备被拔掉。`)) return;
    busy = id; error = '';
    try { attached = await call('detach_usb', { path: { name, id } }); }
    catch (e) { error = `拔出失败：${e instanceof ApiError ? e.message : String(e)}`; }
    finally { busy = ''; }
  }
</script>

<section class="panel" aria-labelledby="usb-cfg">
  <h2 id="usb-cfg">启动时接入<span class="aside">按厂商:产品 ID 找设备，插在哪个口都行</span></h2>
  <div class="scroll">
    <Table size="medium">
      <TableHead>
        <TableRow>
          <TableHeader>ID</TableHeader><TableHeader>名称</TableHeader><TableHeader>宿主机上</TableHeader>
          <TableHeader>客户机端口</TableHeader><TableHeader>没插时</TableHeader><TableHeader><span class="sr">操作</span></TableHeader>
        </TableRow>
      </TableHead>
      <TableBody>
        {#each usbs as u, i (i)}
          {@const here = present(u.vendor, u.product)}
          <TableRow>
            <TableCell><span class="m">{usbKey(u.vendor, u.product)}</span></TableCell>
            <TableCell>{usbName(here[0], '—')}</TableCell>
            <TableCell>{#if here.length}<span class="ok">已插（{here.map((h) => h.port_path).join('、')}）</span>{:else}<span class="warn">没插</span>{/if}</TableCell>
            <TableCell><TextInput hideLabel labelText="客户机端口" size="sm" placeholder="自动" value={u.port ?? ''} on:change={(e) => draft.set(['usb', i, 'port'], String(e.detail ?? '').trim())} /></TableCell>
            <TableCell><Checkbox labelText="跳过，照常启动" checked={u.optional ?? false} on:check={(e) => draft.set(['usb', i, 'optional'], e.detail, false)} /></TableCell>
            <TableCell><Button kind="danger-ghost" size="small" on:click={() => void draft.edit([{ path: ['usb', i] }])}>移除</Button></TableCell>
          </TableRow>
        {:else}
          <TableRow><TableCell colspan={6}><span class="muted">没有。</span></TableCell></TableRow>
        {/each}
      </TableBody>
    </Table>
  </div>
  <div class="add">
    <ComboBox labelText="加入宿主机上插着的设备" placeholder="输入名称或 ID 筛选" items={cfgChoices} bind:selectedId={cfgPick}
      shouldFilterItem={(item, value) => !value || item.text.toLowerCase().includes(value.toLowerCase())} />
    <Button size="field" disabled={!cfgPick} on:click={addToConfig}>加入</Button>
  </div>
  <p class="hint">客户机端口：USB 控制器上的口，1–8，或接在集线器后面的 1.2；留空自动。没勾「跳过」时，设备没插就不能启动。</p>
</section>

<section class="panel" aria-labelledby="usb-live">
  <h2 id="usb-live">现在接入的设备<span class="aside">只对这次运行；保存不影响这里</span></h2>
  {#if !running}
    <p class="empty">虚拟机没有在运行。</p>
  {:else}
    {#if error}<div class="pad"><InlineNotification kind="error" lowContrast hideCloseButton title="出错" subtitle={error} /></div>{/if}
    <div class="scroll">
      <Table size="medium">
        <TableHead>
          <TableRow><TableHeader>设备 ID</TableHeader><TableHeader>名称</TableHeader><TableHeader>ID</TableHeader><TableHeader>总线 / 地址</TableHeader><TableHeader><span class="sr">操作</span></TableHeader></TableRow>
        </TableHead>
        <TableBody>
          {#each attached ?? [] as a (a.id)}
            {@const h = host?.usb.find((u) => u.bus === a.bus && u.device === a.addr)}
            <TableRow>
              <TableCell><span class="m">{a.id}</span></TableCell>
              <TableCell>{usbName(h, '—')}</TableCell>
              <TableCell><span class="m">{a.vendor ? usbKey(a.vendor, a.product) : '—'}</span></TableCell>
              <TableCell><span class="m">{a.bus ?? '—'} / {a.addr ?? '—'}</span></TableCell>
              <TableCell><Button kind="danger-ghost" size="small" disabled={!!busy} on:click={() => unplug(a.id)}>拔出</Button></TableCell>
            </TableRow>
          {:else}
            <TableRow><TableCell colspan={5}><span class="muted">{attached ? '没有。' : '读取中…'}</span></TableCell></TableRow>
          {/each}
        </TableBody>
      </Table>
    </div>
    <div class="add">
      <ComboBox labelText="插入宿主机上的设备" placeholder="输入名称或 ID 筛选" items={liveChoices} bind:selectedId={livePick}
        shouldFilterItem={(item, value) => !value || item.text.toLowerCase().includes(value.toLowerCase())} />
      <Button size="field" disabled={!livePick || !!busy} on:click={plug}>插入</Button>
    </div>
  {/if}
</section>

<style>
  .scroll { overflow-x: auto; }
  .ok { color: var(--ok); }
  .warn { color: var(--warn); }
  .add { display: flex; gap: 8px; align-items: flex-end; padding: 12px; border-top: 1px solid var(--line-faint); }
  .add :global(.bx--list-box__wrapper) { flex: 1; max-width: 720px; }
  .hint { margin: 0; padding: 0 12px 12px; font-size: 12px; color: var(--text-3); }
  .empty { margin: 0; padding: 12px; color: var(--text-3); }
  .pad { padding: 12px 12px 0; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
</style>
