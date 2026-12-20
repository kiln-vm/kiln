<!-- 网络: one panel per network adapter; port forwards for NAT. -->
<script lang="ts">
  import { Button, NumberInput, RadioButton, RadioButtonGroup, Select, SelectItem, TextInput, Toggle } from 'carbon-components-svelte';
  import type { VmSpec } from '../../../lib/api/types';
  import { formatForward, parseForward, type Forward } from '../../../lib/forward';
  import type { VmDraft } from '../../../lib/vmDraft.svelte';

  let { draft, spec }: { draft: VmDraft; spec: VmSpec } = $props();

  const nets = $derived(spec.network ?? []);
  const windows = $derived(spec.guest?.os === 'windows');
  const str = (d: unknown) => String(d ?? '').trim();

  // The forward being added, per adapter.
  let adding = $state<Record<number, Forward>>({});
  const blank = (): Forward => ({ protocol: 'tcp', addr: '127.0.0.1', host: null, guest: null });

  function setForward(i: number, list: string[]) {
    draft.set(['network', i, 'forward'], list.length ? list : null);
  }
  function editForward(i: number, j: number, f: Forward) {
    const text = formatForward(f);
    if (!text) return;
    const list = [...(nets[i]?.forward ?? [])];
    list[j] = text;
    setForward(i, list);
  }
  function addForward(i: number) {
    const text = formatForward(adding[i] ?? blank());
    if (!text) return;
    setForward(i, [...(nets[i]?.forward ?? []), text]);
    adding[i] = blank();
  }
</script>

{#each nets as n, i (i)}
  <section class="panel" aria-labelledby={`net-${i}`}>
    <h2 id={`net-${i}`}>
      网卡 <span class="m id">{n.id ?? `net${i}`}</span>
      <span class="aside"><Button kind="danger-ghost" size="small" on:click={() => void draft.edit([{ path: ['network', i] }])}>移除</Button></span>
    </h2>
    <div class="stack">
      <RadioButtonGroup legendText="连到哪里" selected={n.mode} on:change={(e) => draft.set(['network', i, 'mode'], e.detail)}>
        <RadioButton value="user" labelText="NAT（QEMU 内置，客户机能上网，外面连不进来）" />
        <RadioButton value="bridge" labelText="网桥（和宿主机在同一个局域网）" />
        <RadioButton value="tap" labelText="已有的 tap 接口" />
      </RadioButtonGroup>
      <div class="grid">
        {#if n.mode === 'bridge'}
          <TextInput labelText="网桥" placeholder="br0" value={n.bridge ?? ''} invalid={!n.bridge} invalidText="要写网桥名"
            helperText="/etc/qemu/bridge.conf 里要有 allow 这个网桥" on:change={(e) => draft.set(['network', i, 'bridge'], str(e.detail))} />
        {:else if n.mode === 'tap'}
          <TextInput labelText="tap 接口" placeholder="tap0" value={n.tap ?? ''} invalid={!n.tap} invalidText="要写接口名"
            on:change={(e) => draft.set(['network', i, 'tap'], str(e.detail))} />
        {/if}
        <Select labelText="网卡型号" selected={n.model ?? ''} on:update={(e) => draft.set(['network', i, 'model'], e.detail)}>
          <SelectItem value="" text={`自动（${windows ? 'e1000e' : 'virtio'}）`} />
          <SelectItem value="virtio" text="virtio（快，要驱动）" />
          <SelectItem value="e1000e" text="e1000e（Windows 自带驱动）" />
        </Select>
        <TextInput labelText="MAC 地址" placeholder="由身份种子生成" value={n.mac ?? ''}
          on:change={(e) => draft.set(['network', i, 'mac'], str(e.detail).toLowerCase())} />
        <Toggle labelText="接上" labelA="拔掉（设置保留）" labelB="接上" toggled={n.enable ?? true}
          on:toggle={(e) => draft.set(['network', i, 'enable'], e.detail.toggled, true)} />
      </div>

      {#if n.mode === 'user'}
        <fieldset class="fw">
          <legend>端口转发（从宿主机连进客户机）</legend>
          {#each n.forward ?? [] as text, j (j)}
            {@const f = parseForward(text)}
            <div class="fwrow">
              {#if f}
                <Select hideLabel labelText="协议" size="sm" selected={f.protocol} on:update={(e) => editForward(i, j, { ...f, protocol: e.detail as Forward['protocol'] })}>
                  <SelectItem value="tcp" text="TCP" /><SelectItem value="udp" text="UDP" />
                </Select>
                <TextInput hideLabel labelText="宿主机地址" size="sm" value={f.addr} on:change={(e) => editForward(i, j, { ...f, addr: str(e.detail) })} />
                <NumberInput hideLabel labelText="宿主机端口" size="sm" min={1} max={65535} value={f.host} on:change={(e) => editForward(i, j, { ...f, host: e.detail })} />
                <span class="arrow">→ 客户机</span>
                <NumberInput hideLabel labelText="客户机端口" size="sm" min={1} max={65535} value={f.guest} on:change={(e) => editForward(i, j, { ...f, guest: e.detail })} />
              {:else}
                <span class="m bad">{text}</span><span class="hint">写法不对，在「配置文件」里改或移除</span>
              {/if}
              <Button kind="ghost" size="small" on:click={() => setForward(i, (n.forward ?? []).filter((_, k) => k !== j))}>移除</Button>
            </div>
          {/each}
          {#if true}
            {@const f = adding[i] ?? blank()}
            <div class="fwrow new">
              <Select hideLabel labelText="协议" size="sm" selected={f.protocol} on:update={(e) => (adding[i] = { ...f, protocol: e.detail as Forward['protocol'] })}>
                <SelectItem value="tcp" text="TCP" /><SelectItem value="udp" text="UDP" />
              </Select>
              <TextInput hideLabel labelText="宿主机地址" size="sm" value={f.addr} on:change={(e) => (adding[i] = { ...f, addr: str(e.detail) })} />
              <NumberInput hideLabel labelText="宿主机端口" size="sm" min={1} max={65535} allowEmpty placeholder="宿主机端口" value={f.host} on:change={(e) => (adding[i] = { ...f, host: e.detail })} />
              <span class="arrow">→ 客户机</span>
              <NumberInput hideLabel labelText="客户机端口" size="sm" min={1} max={65535} allowEmpty placeholder="客户机端口" value={f.guest} on:change={(e) => (adding[i] = { ...f, guest: e.detail })} />
              <Button kind="tertiary" size="small" disabled={!f.host || !f.guest} on:click={() => addForward(i)}>加入</Button>
            </div>
          {/if}
          <p class="hint">地址留 127.0.0.1 只有本机能连；写 0.0.0.0 会对整个网络开放。</p>
        </fieldset>
      {/if}
    </div>
  </section>
{:else}
  <section class="panel"><p class="empty">没有网卡，客户机不联网。</p></section>
{/each}

<div>
  <Button kind="tertiary" size="field" on:click={() => void draft.edit([{ path: ['network', nets.length], value: { mode: 'user' } }])}>加一块网卡</Button>
</div>

<style>
  .stack { padding: 12px; display: flex; flex-direction: column; gap: 16px; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 16px; align-items: start; }
  .id { font-weight: 400; color: var(--text-3); margin-left: 6px; }
  .aside :global(.bx--btn) { min-height: 0; padding-block: 2px; }
  .fw { border: 0; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  .fw legend { font-size: 12px; color: var(--text-2); margin-bottom: 6px; }
  .fwrow { display: grid; grid-template-columns: 90px 150px 150px auto 150px auto; gap: 8px; align-items: center; }
  .fwrow.new { padding-top: 6px; border-top: 1px dashed var(--line-faint); }
  .arrow { font-size: 12px; color: var(--text-3); white-space: nowrap; }
  .bad { color: var(--bad); grid-column: span 3; }
  .hint { margin: 0; font-size: 12px; color: var(--text-3); }
  .empty { margin: 0; padding: 12px; color: var(--text-3); }
</style>
