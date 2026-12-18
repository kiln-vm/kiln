<script lang="ts">
  import type { Plan } from '../../lib/api/types';
  import { describeChange } from '../../lib/changes';
  import { formatCpus } from '../../lib/cpus';
  import NoteMark from '../../lib/ui/NoteMark.svelte';

  let { plan, planError }: { plan: Plan | null; planError: string } = $props();
</script>

  <div class="grid">
    {#if planError}<div class="banner wide" role="alert"><strong>生成计划失败</strong>{planError}</div>{/if}
    {#if plan}
      {@const errors = plan.notes.filter((n) => n.level === 'error').length}
      {@const warns = plan.notes.filter((n) => n.level === 'warn').length}
      {#if !plan.ok}<div class="banner wide" role="alert"><strong>现在不能启动</strong>有 {errors} 个错误，见下面的检查结果。</div>{/if}
      <section class="panel wide" aria-labelledby="p-notes">
        <h2 id="p-notes">检查结果<span class="aside">{errors} 错误 · {warns} 警告 · {plan.notes.length - errors - warns} 说明</span></h2>
        <ul class="notes">
          {#each plan.notes as n, i (i)}
            <li><NoteMark level={n.level} /><span>{n.message}<span class="code m">{n.code}{n.source !== 'kiln' ? ` · ${n.source}` : ''}</span></span></li>
          {:else}
            <li class="muted">没有提示。</li>
          {/each}
        </ul>
      </section>
      <section class="panel" aria-labelledby="p-cpu">
        <h2 id="p-cpu">CPU 布局</h2>
        <table class="kv"><tbody>
          <tr><th scope="row">绑核方式</th><td>{plan.placement.mode ?? '—'}</td></tr>
          <tr><th scope="row">vCPU</th><td class="m">{plan.placement.vcpus.length} 个{plan.placement.vcpus.length ? ` · CPU ${formatCpus(plan.placement.vcpus)}` : ''}</td></tr>
          <tr><th scope="row">其他线程</th><td class="m">{plan.placement.emulator ?? '—'}</td></tr>
          <tr><th scope="row">IO 线程</th><td class="m">{plan.placement.iothreads ?? '—'}</td></tr>
          <tr><th scope="row">宿主机保留</th><td class="m">{plan.placement.reserved ?? '—'}</td></tr>
          <tr><th scope="row">vCPU 优先级</th><td class="m">{plan.placement.nice != null ? `nice ${plan.placement.nice}` : '—'}</td></tr>
        </tbody></table>
      </section>
      <section class="panel" aria-labelledby="p-host">
        <h2 id="p-host">将要做的宿主机改动<span class="aside">停止时还原</span></h2>
        {#if plan.host_changes.length}
          <ol class="changes">
            {#each plan.host_changes as c (c.id)}<li>{describeChange(c.change)}</li>{/each}
          </ol>
        {:else}
          <p class="wait">没有。</p>
        {/if}
      </section>
      <section class="panel wide" aria-labelledby="p-qemu">
        <h2 id="p-qemu">QEMU 命令行<button class="btn small" type="button" onclick={() => navigator.clipboard.writeText(plan!.qemu.argv.join(' '))}>复制</button></h2>
        <pre class="m">{[plan.qemu.binary, ...plan.qemu.args.map((a) => (a.value != null ? `${a.flag} ${a.value}` : a.flag))].join(' \\\n  ')}</pre>
      </section>
    {:else if !planError}
      <p class="wait">生成中…</p>
    {/if}
  </div>

<style>
  .grid { padding: 12px 16px 16px; display: grid; grid-template-columns: repeat(auto-fit, minmax(460px, 1fr)); gap: 12px; align-content: start; }
  .wide { grid-column: 1 / -1; }
  .wait { margin: 0; padding: 12px; color: var(--text-3); }
  .notes { list-style: none; margin: 0; padding: 4px 12px 8px; }
  .notes li { display: flex; gap: 8px; align-items: flex-start; padding: 6px 0; border-bottom: 1px solid var(--line-faint); font-size: 12.5px; }
  .notes li:last-child { border-bottom: 0; }
  .notes :global(.mark) { margin-top: 2px; }
  .code { display: block; font-size: 11.5px; color: var(--text-3); }
  .changes { margin: 0; padding: 8px 12px 10px 32px; display: flex; flex-direction: column; gap: 4px; font-size: 12.5px; }
  pre { margin: 0; padding: 10px 12px; font-size: 12px; line-height: 1.6; white-space: pre-wrap; word-break: break-all; background: var(--code-bg); }
  .small { height: 22px; padding: 0 8px; margin-left: auto; font-size: 12px; font-weight: 400; }
</style>
