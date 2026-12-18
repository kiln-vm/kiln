<script lang="ts">
  import type { LogEntry } from '../api/types';
  import { clock } from '../format';
  import NoteMark from './NoteMark.svelte';

  let { entries, showVm = true, empty = '还没有事件。' }: { entries: LogEntry[]; showVm?: boolean; empty?: string } = $props();
</script>

<div class="scroll">
  <table class="t">
    <thead><tr>
      <th scope="col" class="time">时间</th>
      <th scope="col" class="lvl">级别</th>
      {#if showVm}<th scope="col" class="vm">对象</th>{/if}
      <th scope="col">内容</th>
    </tr></thead>
    <tbody>
      {#each entries as e (e.seq)}
        <tr>
          <td class="m time">{clock(e.time)}</td>
          <td class="lvl"><NoteMark level={e.level} /></td>
          {#if showVm}
            <td class="vm">{#if e.vm}<a href={`/vms/${encodeURIComponent(e.vm)}`}>{e.vm}</a>{:else}<span class="muted">宿主机</span>{/if}</td>
          {/if}
          <td class="msg">{e.message}</td>
        </tr>
      {:else}
        <tr><td colspan={showVm ? 4 : 3} class="muted">{empty}</td></tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .scroll { overflow-x: auto; }
  .time { width: 120px; }
  .lvl { width: 44px; text-align: center; }
  .vm { width: 140px; }
  .msg { white-space: normal; }
</style>
