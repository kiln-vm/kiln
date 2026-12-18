<!--
  A new VM: a few questions, or a copy of an existing VM, then the same
  review as any save, then it is created (never over an existing one).
-->
<script lang="ts">
  import { ApiError, call } from '../lib/api/client';
  import type { DiskStorage, GuestOs } from '../lib/api/types';
  import { live } from '../lib/live.svelte';
  import { router } from '../lib/router.svelte';
  import PageHead from '../lib/ui/PageHead.svelte';
  import Review from './vm/config/Review.svelte';

  const NAME = /^[a-z0-9][a-z0-9_-]{0,62}$/;

  let from = $state('');
  let name = $state('');
  let description = $state('');
  let os = $state<GuestOs>('windows');
  let cores = $state('8');
  let threads = $state('2');
  let memory = $state('16G');
  let disk = $state('');
  // A new qcow2 image, or an image file that exists already.
  let diskMode = $state<'new' | 'existing'>('new');
  let diskSize = $state('128G');
  let diskPath = $state('');
  let pathTouched = $state(false);
  let storage = $state<DiskStorage | null>(null);
  call('disk_storage').then((s) => (storage = s), () => {});
  const autoPath = $derived(storage && name.trim() ? `${storage.dir}/${name.trim()}.qcow2` : '');
  const newPath = $derived(pathTouched ? diskPath.trim() : autoPath);
  const gib = (b: number) => `${(b / 1024 ** 3).toFixed(b >= 100 * 1024 ** 3 ? 0 : 1)} GiB`;
  let iso = $state('');
  let nat = $state(true);
  let vnc = $state(true);

  let text = $state('');
  let reviewing = $state(false);
  let saving = $state(false);
  let error = $state('');

  // Sensible sizes per system; only while the user has not typed their own.
  let touched = $state(false);
  function pickOs(next: GuestOs) {
    os = next;
    if (touched) return;
    if (next === 'windows') { cores = '8'; threads = '2'; memory = '16G'; diskSize = '128G'; }
    else { cores = '4'; threads = '1'; memory = '4G'; diskSize = '32G'; }
  }

  const taken = $derived(live.vms.some((v) => v.name === name.trim()));
  const nameProblem = $derived(
    !name.trim() ? '' : !NAME.test(name.trim()) ? '只能用小写字母、数字、- 和 _，以字母或数字开头' : taken ? '已经有这个名字的虚拟机' : '',
  );
  const ready = $derived(
    !!name.trim() && !nameProblem &&
      (from ? true : /^\d+$/.test(cores) && Number(cores) > 0 && !!memory.trim() &&
        (diskMode === 'new' ? newPath.endsWith('.qcow2') && /^\d+\s*[MGT]/i.test(diskSize.trim()) : !!disk.trim())),
  );

  const q = (s: string) => JSON.stringify(s);

  function generate(): string {
    const lines = [
      'schema = 2',
      `name = ${q(name.trim())}`,
      ...(description.trim() ? [`description = ${q(description.trim())}`] : []),
      '',
      '[guest]',
      `os = ${q(os)}`,
      '',
      '[cpu]',
      `cores = ${Number(cores)}`,
      ...(threads === '2' ? ['threads = 2'] : []),
      '',
      '[memory]',
      `size = ${q(memory.trim())}`,
      '',
      '[[disk]]',
      `path = ${q(diskMode === 'new' ? newPath : disk.trim())}`,
      'boot = 1',
    ];
    if (iso.trim()) lines.push('', '[[disk]]', `path = ${q(iso.trim())}`, 'media = "cdrom"', 'boot = 2');
    if (nat) lines.push('', '[[network]]', 'mode = "user"');
    if (!vnc) lines.push('', '[display]', 'type = "none"');
    return `${lines.join('\n')}\n`;
  }

  async function next() {
    error = '';
    try {
      if (from) {
        // A copy: the other VM's file with a new name and without its
        // identity, so the two never share serials, UUIDs or MACs.
        const src = await call('get_vm', { path: { name: from } });
        const r = await call('edit_text', {
          body: {
            text: src.text,
            edits: [
              { path: ['name'], value: name.trim() },
              { path: ['description'], value: description.trim() || null },
              { path: ['identity'], value: null },
            ],
          },
        });
        text = r.text;
      } else {
        text = generate();
      }
      reviewing = true;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }

  async function create() {
    saving = true;
    error = '';
    let made = '';
    try {
      const n = name.trim();
      if (makesDisk) {
        // The image first: when it cannot be made, nothing is created.
        made = (await call('create_disk', { body: { path: newPath, size: diskSize.trim() } })).path;
      }
      await call('put_vm', { path: { name: n }, query: { create: true }, body: text });
      await live.refresh();
      router.go(`/vms/${encodeURIComponent(n)}/config`);
    } catch (e) {
      reviewing = false;
      error = (made ? `磁盘镜像 ${made} 已经建好，但配置没有创建：` : '') + (e instanceof ApiError && e.issues.length ? e.issues.map((i) => `${i.path ? `${i.path}：` : ''}${i.message}`).join('；') : String(e instanceof Error ? e.message : e));
      if (made) { diskMode = 'existing'; disk = made; }
    } finally {
      saving = false;
    }
  }

  const makesDisk = $derived(!from && diskMode === 'new');
</script>

<PageHead title="新建虚拟机" sub="清单 · 虚拟机" tabs={[]} />

<div class="body">
  {#if error}<div class="banner" role="alert"><strong>没有创建</strong>{error}</div>{/if}

  {#if reviewing}
    <Review before="" after={text} creating {saving} onsave={create} oncancel={() => (reviewing = false)}
      notes={makesDisk ? [`创建时先新建磁盘镜像 ${newPath}（${diskSize.trim()}，qcow2，按写入的数据增长）`] : []} />
    <p class="muted hint">创建之后可以在「配置」里继续改：表单或 TOML 原文。身份种子在创建时生成。</p>
  {:else}
    <form class="panel" onsubmit={(e) => { e.preventDefault(); if (ready) void next(); }}>
      <h2>基本</h2>
      <div class="form">
        <label for="n-name">名称</label>
        <div>
          <input id="n-name" class="input m short" placeholder="如 win11-lab" autocomplete="off" bind:value={name} />
          {#if nameProblem}<span class="bad">{nameProblem}</span>{:else}<span class="muted">配置文件名，也是命令行里用的名字；建好后不能改。</span>{/if}
        </div>
        <label for="n-desc">说明</label>
        <input id="n-desc" class="input" placeholder="可以不填" bind:value={description} />
        <label for="n-from">起点</label>
        <select id="n-from" class="input short" bind:value={from}>
          <option value="">从空白开始</option>
          {#each live.vms as v (v.name)}<option value={v.name}>复制 {v.name}</option>{/each}
        </select>
      </div>

      {#if from}
        <p class="copy muted">复制 {from} 的整份配置（注释也一起），只换名称和说明，并去掉身份：新虚拟机会有自己的序列号、UUID 和 MAC。磁盘路径照抄，两台虚拟机不能同时用同一个磁盘，创建后记得在「配置」里改。</p>
      {:else}
        <h2>系统与资源</h2>
        <div class="form">
          <span class="lbl">客户机系统</span>
          <div class="seg" role="radiogroup" aria-label="客户机系统">
            {#each [['windows', 'Windows'], ['linux', 'Linux'], ['other', '其他']] as [v, l] (v)}
              <button type="button" role="radio" aria-checked={os === v} class:on={os === v} onclick={() => pickOs(v as GuestOs)}>{l}</button>
            {/each}
          </div>
          <label for="n-cores">CPU 核数</label>
          <div class="row">
            <input id="n-cores" class="input m tiny" inputmode="numeric" bind:value={cores} oninput={() => (touched = true)} />
            <select class="input" aria-label="每核线程" bind:value={threads} onchange={() => (touched = true)}>
              <option value="1">每核 1 线程</option>
              <option value="2">每核 2 线程（超线程）</option>
            </select>
            <span class="muted">默认独占整核，启动时自动分配。</span>
          </div>
          <label for="n-mem">内存</label>
          <div class="row"><input id="n-mem" class="input m tiny" bind:value={memory} oninput={() => (touched = true)} /><span class="muted">如 16G、8192M</span></div>
        </div>

        <h2>磁盘与网络</h2>
        <div class="form">
          <span class="lbl">系统盘</span>
          <div class="seg" role="radiogroup" aria-label="系统盘">
            <button type="button" role="radio" aria-checked={diskMode === 'new'} class:on={diskMode === 'new'} onclick={() => (diskMode = 'new')}>新建 qcow2 镜像</button>
            <button type="button" role="radio" aria-checked={diskMode === 'existing'} class:on={diskMode === 'existing'} onclick={() => (diskMode = 'existing')}>用已有的镜像文件</button>
          </div>
          {#if diskMode === 'new'}
            <label for="n-dsize">大小</label>
            <div class="row">
              <input id="n-dsize" class="input m tiny" bind:value={diskSize} oninput={() => (touched = true)} />
              <span class="muted">qcow2 按客户机写入的数据增长，一开始几乎不占空间。{storage?.free_bytes != null ? `默认目录所在的盘还剩 ${gib(storage.free_bytes)}。` : ''}</span>
            </div>
            <label for="n-dpath">镜像文件</label>
            <div>
              <input id="n-dpath" class="input m wide" placeholder={storage ? `${storage.dir}/<名称>.qcow2` : ''} value={newPath}
                oninput={(e) => { pathTouched = true; diskPath = e.currentTarget.value; }} />
              <span class="muted">默认放在 Kiln 的状态目录下（不存在时自动建）；改到别处时目录要已经存在。已有同名文件时不会覆盖，创建会失败。</span>
            </div>
          {:else}
            <label for="n-disk">镜像文件</label>
            <div>
              <input id="n-disk" class="input m wide" placeholder="/var/lib/kiln/disks/win11.qcow2" bind:value={disk} />
              <span class="muted">已有的 qcow2 或 raw 文件。</span>
            </div>
          {/if}
          <label for="n-iso">安装光盘</label>
          <input id="n-iso" class="input m wide" placeholder="可以不填，如 /home/me/Win11.iso" bind:value={iso} />
          <span class="lbl">网络</span>
          <label class="check"><input type="checkbox" bind:checked={nat} />一块 NAT 网卡（客户机能上网，外面连不进来）</label>
          <span class="lbl">远程画面</span>
          <label class="check"><input type="checkbox" bind:checked={vnc} />VNC（网页上只看画面）；画面走直通显卡时不勾</label>
        </div>
      {/if}

      <div class="actions">
        <span class="muted">固件、TPM、Hyper-V、时钟按客户机系统自动选；直通设备和 USB 创建后在「配置」里加。</span>
        <a class="btn" href="/">取消</a>
        <button class="btn primary" type="submit" disabled={!ready}>下一步：检查</button>
      </div>
    </form>
  {/if}
</div>

<style>
  .body { padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 12px; max-width: 1200px; }
  form.panel > h2 { border-top: 1px solid var(--line-soft); }
  form.panel > h2:first-child { border-top: 0; }
  .form { padding: 10px 12px 14px; display: grid; grid-template-columns: 110px 1fr; gap: 10px 12px; align-items: center; font-size: 12.5px; }
  .form > label, .lbl { color: var(--text-3); }
  .form .muted, .bad { display: block; margin-top: 3px; font-size: 12px; }
  .row .muted { display: inline; margin: 0; }
  .bad { color: var(--bad); }
  .row { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  .short { width: 260px; }
  .tiny { width: 90px; }
  .wide { width: 100%; max-width: 640px; }
  .check { display: inline-flex; gap: 6px; align-items: center; color: var(--text) !important; }
  .seg { display: inline-flex; border: 1px solid var(--button-line); width: max-content; }
  .seg button { height: 26px; padding: 0 16px; border: 0; border-right: 1px solid var(--button-line); background: var(--panel); color: var(--text); font: inherit; font-size: 12.5px; cursor: pointer; }
  .seg button:last-child { border-right: 0; }
  .seg button.on { background: var(--select); font-weight: 600; }
  .copy { margin: 0; padding: 0 12px 14px; font-size: 12.5px; line-height: 1.6; }
  .actions { display: flex; gap: 8px; align-items: center; padding: 10px 12px; border-top: 1px solid var(--line-soft); }
  .actions .muted { margin-right: auto; font-size: 12px; }
  .hint { margin: 0; font-size: 12px; }
</style>
