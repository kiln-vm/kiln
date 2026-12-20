<!--
  存储: one panel per disk or optical drive, then adding one, either an
  image that exists or a new qcow2 image made right away.
-->
<script lang="ts">
  import { Button, Checkbox, InlineNotification, NumberInput, RadioButton, RadioButtonGroup, Select, SelectItem, TextInput, Toggle } from 'carbon-components-svelte';
  import { ApiError, call } from '../../../lib/api/client';
  import type { DiskStorage, VmSpec } from '../../../lib/api/types';
  import type { VmDraft } from '../../../lib/vmDraft.svelte';

  let { draft, spec }: { draft: VmDraft; spec: VmSpec } = $props();

  const disks = $derived(spec.disk ?? []);
  const windows = $derived(spec.guest?.os === 'windows');
  const str = (d: unknown) => String(d ?? '').trim();

  let storage = $state<DiskStorage | null>(null);
  call('disk_storage').then((s) => (storage = s), () => {});

  // Adding one.
  let how = $state<'existing' | 'new'>('existing');
  let media = $state<'disk' | 'cdrom'>('disk');
  let path = $state('');
  let sizeG = $state<number | null>(128);
  let making = $state(false);
  let error = $state('');

  const suggested = $derived(storage ? `${storage.dir}/${spec.name}-disk${disks.length}.qcow2` : '');
  const newPath = $derived(how === 'new' ? path.trim() || suggested : path.trim());
  const pathBad = $derived(!!newPath && !newPath.startsWith('/'));
  const freeG = $derived(storage?.free_bytes != null ? Math.floor(storage.free_bytes / 2 ** 30) : null);

  async function add() {
    error = '';
    if (!newPath || pathBad) return;
    let at = newPath;
    if (how === 'new') {
      if (!sizeG || sizeG < 1) return;
      making = true;
      try {
        at = (await call('create_disk', { body: { path: at, size: `${sizeG}G` } })).path;
      } catch (e) {
        error = `没建成：${e instanceof ApiError ? e.message : String(e)}`;
        return;
      } finally {
        making = false;
      }
    }
    void draft.edit([{ path: ['disk', disks.length], value: how === 'existing' && media === 'cdrom' ? { path: at, media: 'cdrom' } : { path: at } }]);
    path = '';
  }
</script>

{#each disks as d, i (i)}
  {@const cd = d.media === 'cdrom'}
  {@const bus = d.bus ?? (windows ? 'nvme' : 'virtio')}
  <section class="panel" aria-labelledby={`disk-${i}`}>
    <h2 id={`disk-${i}`}>
      {cd ? '光驱' : '硬盘'} <span class="m id">{d.id ?? `disk${i}`}</span>
      <span class="aside"><Button kind="danger-ghost" size="small" on:click={() => void draft.edit([{ path: ['disk', i] }])}>移除</Button></span>
    </h2>
    <div class="grid">
      <div class="span3">
        <TextInput labelText={cd ? '光盘镜像（ISO）' : '镜像文件或块设备'} value={d.path}
          invalid={!d.path.startsWith('/')} invalidText="要写绝对路径"
          on:change={(e) => { const v = str(e.detail); if (v) draft.set(['disk', i, 'path'], v); }} />
      </div>
      <Select labelText="介质" selected={d.media ?? 'disk'} on:update={(e) => draft.set(['disk', i, 'media'], e.detail, 'disk')}>
        <SelectItem value="disk" text="硬盘" />
        <SelectItem value="cdrom" text="光盘" />
      </Select>
      {#if !cd}
        <Select labelText="总线" selected={d.bus ?? ''} on:update={(e) => draft.set(['disk', i, 'bus'], e.detail)}>
          <SelectItem value="" text={`自动（${windows ? 'NVMe' : 'virtio'}）`} />
          <SelectItem value="nvme" text="NVMe" />
          <SelectItem value="virtio" text="virtio" />
          <SelectItem value="sata" text="SATA" />
        </Select>
        <Select labelText="格式" selected={d.format ?? ''} on:update={(e) => draft.set(['disk', i, 'format'], e.detail)}>
          <SelectItem value="" text="按扩展名" />
          <SelectItem value="qcow2" text="qcow2" />
          <SelectItem value="raw" text="raw" />
        </Select>
        <Select labelText="缓存" selected={d.cache ?? 'none'} on:update={(e) => draft.set(['disk', i, 'cache'], e.detail, 'none')}>
          <SelectItem value="none" text="none（绕过宿主机缓存）" />
          <SelectItem value="writeback" text="writeback" />
          <SelectItem value="unsafe" text="unsafe（断电会丢数据）" />
        </Select>
        <Select labelText="异步 IO" selected={d.aio ?? 'io_uring'} on:update={(e) => draft.set(['disk', i, 'aio'], e.detail, 'io_uring')}>
          <SelectItem value="io_uring" text="io_uring" />
          <SelectItem value="native" text="native（要缓存 none）" />
          <SelectItem value="threads" text="threads" />
        </Select>
        <Select labelText="独立 IO 线程" selected={d.iothread ?? 'auto'} disabled={bus !== 'virtio'}
          helperText={bus !== 'virtio' ? '只有 virtio 磁盘有' : undefined}
          on:update={(e) => draft.set(['disk', i, 'iothread'], e.detail, 'auto')}>
          <SelectItem value="auto" text="自动（开）" />
          <SelectItem value="on" text="开" />
          <SelectItem value="off" text="关" />
        </Select>
      {/if}
      <NumberInput labelText="启动顺序" min={1} max={99} allowEmpty value={d.boot ?? null} helperText="数字小的先启动；留空不参与"
        on:change={(e) => draft.set(['disk', i, 'boot'], e.detail ?? null)} />
      {#if !cd}
        <TextInput labelText="序列号" placeholder="由身份种子生成" value={d.serial ?? ''} on:change={(e) => draft.set(['disk', i, 'serial'], str(e.detail))} />
        <div class="checks">
          <Checkbox labelText="把 TRIM 传给镜像" checked={d.discard ?? true} on:check={(e) => draft.set(['disk', i, 'discard'], e.detail, true)} />
          <Checkbox labelText="只读" checked={d.readonly ?? false} on:check={(e) => draft.set(['disk', i, 'readonly'], e.detail, false)} />
        </div>
      {/if}
    </div>
  </section>
{:else}
  <section class="panel"><p class="empty">没有磁盘。下面加一块。</p></section>
{/each}

<section class="panel" aria-labelledby="disk-add">
  <h2 id="disk-add">加入磁盘或光驱</h2>
  <div class="stack">
    <RadioButtonGroup legendText="来源" bind:selected={how}>
      <RadioButton value="existing" labelText="用已有的镜像或块设备" />
      <RadioButton value="new" labelText="新建 qcow2 镜像" />
    </RadioButtonGroup>
    <div class="grid">
      {#if how === 'existing'}
        <Select labelText="介质" bind:selected={media}>
          <SelectItem value="disk" text="硬盘" />
          <SelectItem value="cdrom" text="光盘" />
        </Select>
      {/if}
      <div class="span3">
        <TextInput labelText="路径" bind:value={path}
          placeholder={how === 'new' ? suggested : media === 'cdrom' ? '/srv/iso/win11.iso' : '/var/lib/kiln/disks/data.qcow2'}
          helperText={how === 'new' ? `留空用默认位置${storage ? `（${storage.dir}）` : ''}` : undefined}
          invalid={pathBad} invalidText="要写绝对路径" />
      </div>
      {#if how === 'new'}
        <NumberInput labelText="大小（GiB）" min={1} max={65536} bind:value={sizeG}
          helperText={`按需增长，不会马上占满${freeG !== null ? `；那里还剩 ${freeG} GiB` : ''}`} />
      {/if}
    </div>
    {#if error}<InlineNotification kind="error" lowContrast hideCloseButton title="出错" subtitle={error} />{/if}
    <div>
      <Button size="field" disabled={!newPath || pathBad || making || (how === 'new' && !sizeG)} on:click={add}>
        {how === 'new' ? (making ? '正在新建…' : '新建并加入') : '加入'}
      </Button>
      {#if how === 'new'}<span class="hint">会马上在宿主机上建好镜像文件；配置要另外保存。</span>{/if}
    </div>
  </div>
</section>

<style>
  .grid { padding: 12px; display: grid; grid-template-columns: repeat(auto-fill, minmax(200px, 1fr)); gap: 16px; align-items: start; }
  .stack .grid { padding: 0; }
  .span3 { grid-column: span 3; }
  .stack { padding: 12px; display: flex; flex-direction: column; gap: 16px; }
  .checks { display: flex; flex-direction: column; gap: 2px; padding-top: 18px; }
  .id { font-weight: 400; color: var(--text-3); margin-left: 6px; }
  .aside :global(.bx--btn) { min-height: 0; padding-block: 2px; }
  .empty { margin: 0; padding: 12px; color: var(--text-3); }
  .hint { margin-left: 12px; font-size: 12px; color: var(--text-3); }
</style>
