<script lang="ts" module>
  export type Owner = { label: string; color: string };
</script>

<script lang="ts">
  import type { LogicalCpu } from '../api/types';

  let { cpus, owners, reserved }: { cpus: LogicalCpu[]; owners: Map<number, Owner>; reserved: Set<number> } = $props();

  /** One row per L3 cache (a CCD on Ryzen), CPUs in order. */
  const groups = $derived.by(() => {
    const byL3 = new Map<string, LogicalCpu[]>();
    for (const c of [...cpus].sort((a, b) => a.id - b.id)) {
      const key = c.l3.length ? `${c.l3[0]}` : `${c.package}`;
      if (!byL3.has(key)) byL3.set(key, []);
      byL3.get(key)!.push(c);
    }
    return [...byL3.values()];
  });

  const legend = $derived.by(() => {
    const seen = new Map<string, Owner>();
    for (const o of owners.values()) seen.set(o.label, o);
    return [...seen.values()];
  });
</script>

<div class="map">
  {#each groups as g, i (i)}
    <div class="row">
      <span class="m name">{groups.length > 1 ? `L3 ${i}` : 'CPU'}</span>
      <div class="cells" style:grid-template-columns={`repeat(${Math.min(g.length, 16)}, minmax(0, 1fr))`}>
        {#each g as c (c.id)}
          {@const o = owners.get(c.id)}
          <div class="m cell" class:off={!c.online} class:res={!o && reserved.has(c.id)}
            style:background={o?.color} style:color={o ? 'var(--on-fill)' : undefined}
            title={`CPU ${c.id} · 核 ${c.core}${o ? ` · ${o.label}` : reserved.has(c.id) ? ' · 宿主机保留' : ' · 空闲'}${c.online ? '' : ' · 离线'}`}>
            {c.id}
          </div>
        {/each}
      </div>
    </div>
  {/each}
  <div class="legend">
    {#each legend as o (o.label)}<span><i style:background={o.color}></i>{o.label}</span>{/each}
    <span><i class="res"></i>宿主机保留</span>
    <span><i class="free"></i>空闲</span>
  </div>
</div>

<style>
  .map { padding: 10px 12px 12px; display: flex; flex-direction: column; gap: 8px; }
  .row { display: flex; align-items: center; gap: 8px; }
  .name { width: 44px; font-size: 11.5px; color: var(--text-2); flex-shrink: 0; }
  .cells { flex: 1; display: grid; gap: 2px; }
  .cell { height: 24px; display: flex; align-items: center; justify-content: center; font-size: 11px; background: var(--panel); border: 1px solid var(--line-soft); color: var(--text-2); }
  .cell.res { background: var(--reserved); border-color: var(--reserved); }
  .cell.off { opacity: 0.4; text-decoration: line-through; }
  .legend { display: flex; flex-wrap: wrap; gap: 14px; font-size: 12px; color: var(--text-2); padding-left: 52px; }
  .legend span { display: inline-flex; align-items: center; gap: 5px; }
  .legend i { width: 10px; height: 10px; display: inline-block; border: 1px solid transparent; }
  .legend i.res { background: var(--reserved); }
  .legend i.free { background: var(--panel); border-color: var(--line-soft); }
</style>
