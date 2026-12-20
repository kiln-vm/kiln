<!-- 显示: the remote screen, the virtual graphics card, keyboard and mouse. -->
<script lang="ts">
  import { RadioButton, RadioButtonGroup, Select, SelectItem, Toggle } from 'carbon-components-svelte';
  import type { VmSpec } from '../../../lib/api/types';
  import type { VmDraft } from '../../../lib/vmDraft.svelte';

  let { draft, spec }: { draft: VmDraft; spec: VmSpec } = $props();

  const d = $derived(spec.display ?? {});
  const vnc = $derived((d.type ?? 'vnc') !== 'none');
  const windows = $derived(spec.guest?.os === 'windows');
  const SIZES = ['1280x720', '1366x768', '1600x900', '1920x1080', '2560x1440', '3840x2160'];
  const sizes = $derived(d.resolution && !SIZES.includes(d.resolution) ? [...SIZES, d.resolution] : SIZES);
</script>

<section class="panel" aria-labelledby="d-screen">
  <h2 id="d-screen">远程画面</h2>
  <div class="stack">
    <RadioButtonGroup legendText="画面从哪里出" selected={d.type ?? 'vnc'} on:change={(e) => draft.set(['display', 'type'], e.detail, 'vnc')}>
      <RadioButton value="vnc" labelText="虚拟显卡，在网页「画面」里看" />
      <RadioButton value="none" labelText="没有虚拟显卡（画面走直通的显卡，接显示器看）" />
    </RadioButtonGroup>
    {#if vnc}
      <div class="grid">
        <Select labelText="虚拟显卡" selected={d.vga ?? ''} on:update={(e) => draft.set(['display', 'vga'], e.detail)}>
          <SelectItem value="" text={`自动（${windows ? 'std' : 'virtio'}）`} />
          <SelectItem value="std" text="std" />
          <SelectItem value="virtio" text="virtio" />
          <SelectItem value="bochs" text="bochs" />
        </Select>
        <Select labelText="开机分辨率" selected={d.resolution ?? ''} on:update={(e) => draft.set(['display', 'resolution'], e.detail)}>
          <SelectItem value="" text="自动" />
          {#each sizes as s (s)}<SelectItem value={s} text={s.replace('x', ' × ')} />{/each}
        </Select>
      </div>
    {/if}
  </div>
</section>

{#if vnc}
  <section class="panel" aria-labelledby="d-input">
    <h2 id="d-input">键盘和鼠标</h2>
    <div class="stack">
      <Toggle labelText="允许网页接管键鼠" labelA="不允许：只看画面，kilnd 丢掉一切键鼠和剪贴板" labelB="允许" toggled={d.input ?? false}
        on:toggle={(e) => draft.set(['display', 'input'], e.detail.toggled, false)} />
      <p class="hint">保存后马上生效，不用重启（下次连接画面时读取）。</p>
      <Toggle labelText="USB 绝对定位设备（tablet）" labelA="关" labelB="开：远程画面里鼠标对得准" toggled={d.tablet ?? true}
        on:toggle={(e) => draft.set(['display', 'tablet'], e.detail.toggled, true)} />
    </div>
  </section>
{/if}

<style>
  .stack { padding: 12px; display: flex; flex-direction: column; gap: 16px; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 16px; }
  .hint { margin: -8px 0 0; font-size: 12px; color: var(--text-3); }
</style>
