<!-- 内存: size as a number and a unit, huge pages, preallocation. -->
<script lang="ts">
  import { NumberInput, Select, SelectItem, Toggle } from 'carbon-components-svelte';
  import type { HostInfo, KeyPart, VmSpec } from '../../../lib/api/types';
  import { formatSize, parseSize, sizeMib, type SizeUnit } from '../../../lib/size';
  import type { VmDraft } from '../../../lib/vmDraft.svelte';

  let { draft, spec, host }: { draft: VmDraft; spec: VmSpec; host: HostInfo | null } = $props();

  const size = $derived(parseSize(spec.memory.size) ?? { value: 4, unit: 'G' as SizeUnit });
  const hostMib = $derived(host?.memory.total_mib ?? 0);
  const max = $derived(hostMib ? Math.floor(size.unit === 'G' ? hostMib / 1024 : hostMib) : undefined);
  const share = $derived(hostMib ? Math.round((sizeMib(size.value, size.unit) / hostMib) * 100) : null);
  const pages = $derived(host?.memory);
  const needPages = $derived(Math.ceil(sizeMib(size.value, size.unit) / 2));

  function set(path: KeyPart[], value: unknown, dflt?: unknown) {
    void draft.edit([{ path, value: value === '' || value === dflt ? null : value }]);
  }
  function setSize(value: number | null, unit: SizeUnit) {
    if (!value || value < 1) return;
    set(['memory', 'size'], formatSize(value, unit));
  }
  // Switching the unit keeps the amount: 16 GiB becomes 16384 MiB.
  function setUnit(unit: SizeUnit) {
    if (unit === size.unit) return;
    const mib = sizeMib(size.value, size.unit);
    setSize(unit === 'G' ? Math.max(1, Math.round(mib / 1024)) : mib, unit);
  }
</script>

<section class="panel" aria-labelledby="mem-size">
  <h2 id="mem-size">大小</h2>
  <div class="row">
    <NumberInput labelText="内存" min={1} {max} step={size.unit === 'G' ? 1 : 256} value={size.value}
      invalidText={`超过宿主机内存（共 ${(hostMib / 1024).toFixed(1)} GiB）`}
      helperText={hostMib ? `宿主机共 ${(hostMib / 1024).toFixed(0)} GiB${share !== null ? `，占 ${share}%` : ''}` : undefined}
      on:change={(e) => setSize(e.detail as number | null, size.unit)} />
    <Select labelText="单位" selected={size.unit} on:update={(e) => setUnit(e.detail as SizeUnit)}>
      <SelectItem value="G" text="GiB" />
      <SelectItem value="M" text="MiB" />
    </Select>
  </div>
</section>

<section class="panel" aria-labelledby="mem-opt">
  <h2 id="mem-opt">选项</h2>
  <div class="stack">
    <Toggle labelText="用大页（2 MiB）" labelA="关" labelB="开" toggled={spec.memory.hugepages ?? false} on:toggle={(e) => set(['memory', 'hugepages'], e.detail.toggled, false)} />
    {#if spec.memory.hugepages && pages}
      <p class="hint">需要 {needPages} 个 2 MiB 大页；宿主机现有 {pages.hugepages_2m_total} 个，空闲 {pages.hugepages_2m_free} 个。{pages.hugepages_2m_free < needPages ? '不够时启动会失败。' : ''}</p>
    {/if}
    <Toggle labelText="启动时预分配全部内存" labelA="关" labelB="开" toggled={spec.memory.prealloc ?? false} on:toggle={(e) => set(['memory', 'prealloc'], e.detail.toggled, false)} />
  </div>
</section>

<style>
  .row { padding: 12px; display: flex; gap: 16px; align-items: flex-start; }
  .row :global(.bx--form-item) { flex: 0 0 auto; }
  .stack { padding: 12px; display: flex; flex-direction: column; gap: 14px; }
  .hint { margin: 0; font-size: 12px; color: var(--text-3); }
</style>
