<script lang="ts">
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
    <label>对象
      <select class="input" bind:value={vm}>
        <option value="">全部</option>
        <option value="-">宿主机</option>
        {#each live.vms as v (v.name)}<option value={v.name}>{v.name}</option>{/each}
      </select>
    </label>
    <label>级别
      <select class="input" bind:value={level}>
        <option value="">全部</option>
        <option value="warn">警告及以上</option>
        <option value="error">只看错误</option>
      </select>
    </label>
    <span class="muted note">kilnd 启动以来的事件，最新的在前；kilnd 重启后清空。</span>
  </div>
  <section class="panel" aria-label="事件">
    <EventTable {entries} empty="没有符合的事件。" />
  </section>
</div>

<style>
  .body { padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 12px; }
  .bar { display: flex; flex-wrap: wrap; align-items: center; gap: 14px; font-size: 12.5px; }
  label { display: inline-flex; align-items: center; gap: 6px; }
  .note { font-size: 12px; }
</style>
