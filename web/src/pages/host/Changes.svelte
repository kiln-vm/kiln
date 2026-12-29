<script lang="ts">
  import { Button } from 'carbon-components-svelte';
  import type { HostChangeGroup } from '../../lib/api/types';

  let { groups, onrefresh }: { groups: HostChangeGroup[] | null; onrefresh: () => void } = $props();

  const OWNER: Record<string, string> = {
    _isolate: '宿主机进程隔离',
    _irqs: '中断迁移',
    _governor: '调频',
  };
  const KIND: Record<string, string> = {
    write: '写入',
    new_irqs: '新中断',
    bind: '换驱动',
    module: '加载模块',
    allowed_cpus: '限制 CPU',
    service: '启动服务',
  };

  function ownerLabel(o: string): string {
    if (OWNER[o]) return OWNER[o];
    if (o.startsWith('_kvm-')) return `KVM 参数 ${o.slice(5)}`;
    if (o.startsWith('_service-')) return `服务 ${o.slice(9)}`;
    return `虚拟机 ${o} 自己的改动`;
  }
</script>

<div class="body">
  <section class="panel" aria-labelledby="c-now">
    <h2 id="c-now">正在生效的宿主机改动<span class="aside">来自回滚日志；虚拟机停止时按倒序还原</span>
      <Button kind="tertiary" size="small" on:click={onrefresh}>刷新</Button></h2>
    {#if groups === null}
      <p class="wait">读取中…</p>
    {:else if groups.length === 0}
      <p class="wait">现在没有宿主机改动：没有在运行、需要改动宿主机的虚拟机。</p>
    {:else}
      <div class="scroll">
        <table class="t">
          <thead><tr>
            <th scope="col">改动</th><th scope="col">需要它的虚拟机</th><th scope="col">操作</th>
            <th scope="col">对象</th><th scope="col">原来</th><th scope="col">现在</th>
          </tr></thead>
          <tbody>
            {#each groups as g (g.owner)}
              {#each g.steps as s, i (i)}
                <tr>
                  {#if i === 0}
                    <th scope="row" rowspan={g.steps.length} class="owner">{ownerLabel(g.owner)}</th>
                    <td rowspan={g.steps.length} class="vms">{#each g.vms as vm, j (vm)}{j ? '、' : ''}<a href={`/vms/${encodeURIComponent(vm)}/changes`}>{vm}</a>{/each}</td>
                  {/if}
                  <td>{KIND[s.kind] ?? s.kind}</td>
                  <td class="m target">{s.target}</td>
                  <td class="m">{s.before ?? '—'}</td>
                  <td class="m now">{s.after ?? '—'}</td>
                </tr>
              {/each}
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  </section>
</div>

<style>
  .body { padding: 12px 16px 16px; }
  .wait { margin: 0; padding: 12px; color: var(--text-3); }
  .scroll { overflow-x: auto; }
  .owner { font-weight: 600; vertical-align: top; background: var(--code-bg); }
  .vms { vertical-align: top; }
  .target { white-space: normal; word-break: break-all; }
  .now { color: var(--accent); }
</style>
