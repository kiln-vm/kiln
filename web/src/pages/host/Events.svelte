<script lang="ts">
  import { Select, SelectItem } from 'carbon-components-svelte';
  import type { Level } from '../../lib/api/types';
  import { live } from '../../lib/live.svelte';
  import EventTable from '../../lib/ui/EventTable.svelte';

  let vm = $state('');
  let level: '' | Level = $state('');

  const order: Record<Level, number> = { info: 0, warn: 1, error: 2 };
  const entries = $derived(
    live
      .recent(vm === '' ? undefined : vm === '-' ? undefined : vm)
      .filter((e) => (vm === '-' ? !e.vm : true))
      .filter((e) => level === '' || order[e.level] >= order[level]),
  );
</script>

<div class="body">
  <div class="bar">
    <Select inline size="sm" labelText="对象" bind:selected={vm}>
      <SelectItem value="" text="全部" />
      <SelectItem value="-" text="宿主机" />
      {#each live.vms as v (v.name)}<SelectItem value={v.name} text={v.name} />{/each}
    </Select>
    <Select inline size="sm" labelText="级别" bind:selected={level}>
      <SelectItem value="" text="全部" />
      <SelectItem value="warn" text="警告及以上" />
      <SelectItem value="error" text="只看错误" />
    </Select>
    <span class="muted note">kilnd 启动以来的事件，最新的在前；kilnd 重启后清空。</span>
  </div>
  <section class="panel" aria-label="事件">
    <EventTable {entries} empty="没有符合的事件。" />
  </section>
</div>

<style>
  .body { padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 12px; }
  .bar { display: flex; flex-wrap: wrap; align-items: center; gap: 14px; font-size: 12.5px; }
  .note { font-size: 12px; }
</style>
