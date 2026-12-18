<!--
  The common settings of a VM as a form. Every change goes to the server as
  a field edit (`POST /v1/edit`), which keeps the file's comments; the
  parent replaces `spec` with the parsed result.
-->
<script lang="ts">
  import type { HostInfo, KeyPart, TextEdit, VmSpec } from '../../../lib/api/types';
  import { isPlumbing, pciClass, pciName } from '../../../lib/pci';
  import { isHub, usbKey, usbName } from '../../../lib/usb';
  import { call } from '../../../lib/api/client';
  import QemuPath from '../../../lib/ui/QemuPath.svelte';

  let { spec, host, busy, onedit }: {
    spec: VmSpec;
    host: HostInfo | null;
    busy: boolean;
    onedit: (edits: TextEdit[]) => void;
  } = $props();

  /** Sets a value; `null` (or a value equal to `dflt`) removes the setting. */
  function set(path: KeyPart[], value: unknown, dflt?: unknown) {
    onedit([{ path, value: value === '' || value === dflt ? null : value }]);
  }
  const text = (e: Event) => (e.currentTarget as HTMLInputElement | HTMLSelectElement).value.trim();
  const checked = (e: Event) => (e.currentTarget as HTMLInputElement).checked;
  function int(e: Event): number | null {
    const v = text(e);
    return /^\d+$/.test(v) ? Number(v) : null;
  }

  // Set while 指定 CPU is picked and the list is not typed yet.
  let pinList = $state<string | null>(null);

  // The QEMU used when this VM names none (host.toml's, else kilnd's).
  let defaultQemu = $state('');
  call('check_qemu', { query: {} }).then((c) => (defaultQemu = c.binary), () => {});

  const SWITCH = [['auto', '自动'], ['on', '开'], ['off', '关']] as const;

  const pinKind = $derived(['exclusive', 'shared', 'none'].includes(spec.cpu.pin ?? 'exclusive') ? (spec.cpu.pin ?? 'exclusive') : 'list');
  const disks = $derived(spec.disk ?? []);
  const nets = $derived(spec.network ?? []);
  const pcis = $derived(spec.pci ?? []);
  const usbs = $derived(spec.usb ?? []);

  // New disk row.
  let newPath = $state('');
  let newMedia = $state<'disk' | 'cdrom'>('disk');
  function addDisk() {
    const path = newPath.trim();
    if (!path) return;
    onedit([{ path: ['disk', disks.length], value: newMedia === 'cdrom' ? { path, media: 'cdrom' } : { path } }]);
    newPath = '';
  }

  const pciChoices = $derived(
    (host?.pci ?? []).filter((d) => !isPlumbing(d) && !pcis.some((p) => p.address === d.address)),
  );
  const pciOf = (address: string) => host?.pci.find((d) => d.address === address);
  const usbChoices = $derived(
    (host?.usb ?? []).filter((u) => !isHub(u) && !usbs.some((c) => usbKey(c.vendor, c.product) === usbKey(u.vendor, u.product))),
  );
  const usbOf = (vendor: string, product: string) => host?.usb.find((u) => usbKey(u.vendor, u.product) === usbKey(vendor, product));
</script>

<div class="grid" class:busy>
  <section class="panel" aria-labelledby="f-basic">
    <h2 id="f-basic">基本</h2>
    <div class="form">
      <label for="f-name">名称</label>
      <span class="m">{spec.name}<span class="muted">（改名要新建一台）</span></span>
      <label for="f-desc">说明</label>
      <input id="f-desc" class="input" value={spec.description ?? ''} onchange={(e) => set(['description'], text(e))} />
      <label for="f-os">客户机系统</label>
      <select id="f-os" class="input short" value={spec.guest?.os ?? 'other'} onchange={(e) => set(['guest', 'os'], text(e), 'other')}>
        <option value="windows">Windows</option>
        <option value="linux">Linux</option>
        <option value="other">其他</option>
      </select>
    </div>
  </section>

  <section class="panel" aria-labelledby="f-cpu">
    <h2 id="f-cpu">CPU</h2>
    <div class="form">
      <label for="f-cores">核数</label>
      <input id="f-cores" class="input m short" inputmode="numeric" value={spec.cpu.cores} onchange={(e) => { const n = int(e); if (n) set(['cpu', 'cores'], n); }} />
      <label for="f-threads">每核线程</label>
      <select id="f-threads" class="input short" value={String(spec.cpu.threads ?? 1)} onchange={(e) => set(['cpu', 'threads'], Number(text(e)), 1)}>
        <option value="1">1</option>
        <option value="2">2（超线程）</option>
      </select>
      <label for="f-pin">vCPU 绑核</label>
      <div class="row">
        <select id="f-pin" class="input" value={pinList !== null ? 'list' : pinKind}
          onchange={(e) => { const v = text(e); if (v !== 'list') { pinList = null; set(['cpu', 'pin'], v, 'exclusive'); } else pinList = ''; }}>
          <option value="exclusive">独占（自动分配整核）</option>
          <option value="shared">共享（在共享池里浮动）</option>
          <option value="none">不绑</option>
          <option value="list">指定 CPU</option>
        </select>
        {#if pinKind === 'list' || pinList !== null}
          <input class="input m" placeholder="如 0-7" aria-label="vCPU 所在 CPU" value={pinKind === 'list' ? spec.cpu.pin : ''}
            onchange={(e) => { const v = text(e); if (v) { set(['cpu', 'pin'], v); pinList = null; } }} />
        {/if}
      </div>
      <label for="f-model">CPU 型号</label>
      <input id="f-model" class="input m" placeholder="host（和宿主机一样）" value={spec.cpu.model && spec.cpu.model !== 'host' ? spec.cpu.model : ''}
        onchange={(e) => set(['cpu', 'model'], text(e), 'host')} />
      <span class="lbl">宿主机调优</span>
      <div class="checks">
        <label><input type="checkbox" checked={spec.cpu.isolate_host ?? false} onchange={(e) => set(['cpu', 'isolate_host'], checked(e), false)} />宿主机进程避开 vCPU 的核</label>
        <label><input type="checkbox" checked={spec.cpu.migrate_irqs ?? false} onchange={(e) => set(['cpu', 'migrate_irqs'], checked(e), false)} />中断迁出 vCPU 的核</label>
        <label><input type="checkbox" checked={spec.cpu.performance ?? false} onchange={(e) => set(['cpu', 'performance'], checked(e), false)} />vCPU 的核调频 performance</label>
      </div>
    </div>
  </section>

  <section class="panel" aria-labelledby="f-mem">
    <h2 id="f-mem">内存</h2>
    <div class="form">
      <label for="f-size">大小</label>
      <input id="f-size" class="input m short" placeholder="如 16G" value={spec.memory.size} onchange={(e) => { const v = text(e); if (v) set(['memory', 'size'], v); }} />
      <span class="lbl">选项</span>
      <div class="checks">
        <label><input type="checkbox" checked={spec.memory.hugepages ?? false} onchange={(e) => set(['memory', 'hugepages'], checked(e), false)} />大页（1G / 2M）</label>
        <label><input type="checkbox" checked={spec.memory.prealloc ?? false} onchange={(e) => set(['memory', 'prealloc'], checked(e), false)} />启动时预分配</label>
      </div>
    </div>
  </section>

  <section class="panel" aria-labelledby="f-fw">
    <h2 id="f-fw">固件与平台</h2>
    <div class="form">
      <label for="f-fwt">固件</label>
      <select id="f-fwt" class="input short" value={spec.firmware?.type ?? 'uefi'} onchange={(e) => set(['firmware', 'type'], text(e), 'uefi')}>
        <option value="uefi">UEFI</option>
        <option value="bios">BIOS</option>
      </select>
      <label for="f-sb">安全启动</label>
      <select id="f-sb" class="input short" value={spec.firmware?.secure_boot ?? 'auto'} onchange={(e) => set(['firmware', 'secure_boot'], text(e), 'auto')}>
        {#each SWITCH as [v, l] (v)}<option value={v}>{l}</option>{/each}
      </select>
      <label for="f-tpm">TPM</label>
      <select id="f-tpm" class="input short" value={spec.tpm?.enable ?? 'auto'} onchange={(e) => set(['tpm', 'enable'], text(e), 'auto')}>
        {#each SWITCH as [v, l] (v)}<option value={v}>{l}</option>{/each}
      </select>
      <label for="f-hv">Hyper-V 优化</label>
      <select id="f-hv" class="input short" value={spec.hyperv?.enable ?? 'auto'} onchange={(e) => set(['hyperv', 'enable'], text(e), 'auto')}>
        {#each SWITCH as [v, l] (v)}<option value={v}>{l}</option>{/each}
      </select>
    </div>
  </section>

  <section class="panel" aria-labelledby="f-qemu">
    <h2 id="f-qemu">QEMU</h2>
    <div class="form">
      <label for="f-qbin">QEMU 程序</label>
      <QemuPath id="f-qbin" value={spec.qemu?.binary ?? ''} fallback={defaultQemu} fallbackNote="「系统 → 设置」里的默认"
        onchange={(v) => set(['qemu', 'binary'], v)} />
    </div>
  </section>

  <section class="panel" aria-labelledby="f-disp">
    <h2 id="f-disp">画面</h2>
    <div class="form">
      <label for="f-dt">远程画面</label>
      <select id="f-dt" class="input" value={spec.display?.type ?? 'vnc'} onchange={(e) => set(['display', 'type'], text(e), 'vnc')}>
        <option value="vnc">VNC（网页上看画面）</option>
        <option value="none">无（画面走直通的显卡）</option>
      </select>
      {#if (spec.display?.type ?? 'vnc') !== 'none'}
        <label for="f-vga">虚拟显卡</label>
        <select id="f-vga" class="input short" value={spec.display?.vga ?? ''} onchange={(e) => set(['display', 'vga'], text(e))}>
          <option value="">自动</option>
          <option value="std">std</option>
          <option value="virtio">virtio</option>
          <option value="bochs">bochs</option>
        </select>
        <label for="f-res">分辨率</label>
        <input id="f-res" class="input m short" placeholder="自动" value={spec.display?.resolution ?? ''} onchange={(e) => set(['display', 'resolution'], text(e))} />
        <span class="lbl">键鼠</span>
        <label><input type="checkbox" checked={spec.display?.input ?? false} onchange={(e) => set(['display', 'input'], checked(e), false)} />允许网页接管键鼠（默认只看画面；保存后马上生效）</label>
      {/if}
    </div>
  </section>

  <section class="panel wide" aria-labelledby="f-disk">
    <h2 id="f-disk">磁盘与光盘<span class="aside">磁盘镜像要事先建好</span></h2>
    <table class="t">
      <thead><tr><th scope="col">介质</th><th scope="col">路径</th><th scope="col">总线</th><th scope="col">格式</th><th scope="col">只读</th><th scope="col">启动顺序</th><th scope="col"><span class="sr">操作</span></th></tr></thead>
      <tbody>
        {#each disks as d, i (i)}
          <tr>
            <td>
              <select class="input" aria-label="介质" value={d.media ?? 'disk'} onchange={(e) => set(['disk', i, 'media'], text(e), 'disk')}>
                <option value="disk">硬盘</option><option value="cdrom">光盘</option>
              </select>
            </td>
            <td><input class="input m path" aria-label="路径" value={d.path} onchange={(e) => { const v = text(e); if (v) set(['disk', i, 'path'], v); }} /></td>
            <td>
              <select class="input" aria-label="总线" value={d.bus ?? ''} onchange={(e) => set(['disk', i, 'bus'], text(e))}>
                <option value="">自动</option><option value="nvme">NVMe</option><option value="virtio">virtio</option><option value="sata">SATA</option>
              </select>
            </td>
            <td>
              <select class="input" aria-label="格式" value={d.format ?? ''} onchange={(e) => set(['disk', i, 'format'], text(e))}>
                <option value="">按扩展名</option><option value="qcow2">qcow2</option><option value="raw">raw</option>
              </select>
            </td>
            <td><input type="checkbox" aria-label="只读" checked={d.readonly ?? false} onchange={(e) => set(['disk', i, 'readonly'], checked(e), false)} /></td>
            <td><input class="input m tiny" aria-label="启动顺序" placeholder="—" value={d.boot ?? ''} onchange={(e) => set(['disk', i, 'boot'], int(e))} /></td>
            <td><button class="btn small" type="button" onclick={() => onedit([{ path: ['disk', i] }])}>移除</button></td>
          </tr>
        {:else}
          <tr><td colspan="7" class="muted">没有磁盘。</td></tr>
        {/each}
        <tr class="new">
          <td>
            <select class="input" aria-label="新加的介质" bind:value={newMedia}>
              <option value="disk">硬盘</option><option value="cdrom">光盘</option>
            </select>
          </td>
          <td colspan="5"><input class="input m path" aria-label="新加的路径" placeholder="镜像文件的完整路径，如 /var/lib/kiln/disks/win11.qcow2" bind:value={newPath}
            onkeydown={(e) => { if (e.key === 'Enter') { e.preventDefault(); addDisk(); } }} /></td>
          <td><button class="btn small" type="button" disabled={!newPath.trim()} onclick={addDisk}>加入</button></td>
        </tr>
      </tbody>
    </table>
  </section>

  <section class="panel wide" aria-labelledby="f-net">
    <h2 id="f-net">网络</h2>
    <table class="t">
      <thead><tr><th scope="col">方式</th><th scope="col">网卡型号</th><th scope="col">网桥</th><th scope="col">MAC</th><th scope="col">接上</th><th scope="col"><span class="sr">操作</span></th></tr></thead>
      <tbody>
        {#each nets as n, i (i)}
          <tr>
            <td>
              <select class="input" aria-label="方式" value={n.mode} onchange={(e) => set(['network', i, 'mode'], text(e))}>
                <option value="user">NAT（user）</option><option value="bridge">网桥</option><option value="tap">tap</option>
              </select>
            </td>
            <td>
              <select class="input" aria-label="网卡型号" value={n.model ?? ''} onchange={(e) => set(['network', i, 'model'], text(e))}>
                <option value="">自动</option><option value="virtio">virtio</option><option value="e1000e">e1000e</option>
              </select>
            </td>
            <td>
              {#if n.mode === 'bridge'}
                <input class="input m" aria-label="网桥" placeholder="如 br0" value={n.bridge ?? ''} onchange={(e) => set(['network', i, 'bridge'], text(e))} />
              {:else}<span class="muted">—</span>{/if}
            </td>
            <td><input class="input m" aria-label="MAC" placeholder="由种子生成" value={n.mac ?? ''} onchange={(e) => set(['network', i, 'mac'], text(e))} /></td>
            <td><input type="checkbox" aria-label="接上" checked={n.enable ?? true} onchange={(e) => set(['network', i, 'enable'], checked(e), true)} /></td>
            <td><button class="btn small" type="button" onclick={() => onedit([{ path: ['network', i] }])}>移除</button></td>
          </tr>
        {:else}
          <tr><td colspan="6" class="muted">没有网卡。</td></tr>
        {/each}
      </tbody>
    </table>
    <div class="foot"><button class="btn small" type="button" onclick={() => onedit([{ path: ['network', nets.length], value: { mode: 'user' } }])}>加一块网卡</button></div>
  </section>

  <section class="panel wide" aria-labelledby="f-pci">
    <h2 id="f-pci">直通的 PCI 设备<span class="aside">同一 IOMMU 组的设备要一起直通，启动计划会检查</span></h2>
    <table class="t">
      <thead><tr><th scope="col">地址</th><th scope="col">类型</th><th scope="col">名称</th><th scope="col">IOMMU 组</th><th scope="col">宿主机在用也直通</th><th scope="col"><span class="sr">操作</span></th></tr></thead>
      <tbody>
        {#each pcis as p, i (i)}
          {@const d = pciOf(p.address)}
          <tr>
            <td class="m">{p.address.replace(/^0000:/, '')}</td>
            <td>{d ? pciClass(d) : '—'}</td>
            <td>{d ? pciName(d) : '宿主机上没有这个设备'}</td>
            <td class="m">{d?.iommu_group ?? '—'}</td>
            <td><input type="checkbox" aria-label="宿主机在用也直通" checked={p.force ?? false} onchange={(e) => set(['pci', i, 'force'], checked(e), false)} /></td>
            <td><button class="btn small" type="button" onclick={() => onedit([{ path: ['pci', i] }])}>移除</button></td>
          </tr>
        {:else}
          <tr><td colspan="6" class="muted">没有直通设备。</td></tr>
        {/each}
      </tbody>
    </table>
    <div class="foot">
      <select class="input" aria-label="加入 PCI 设备" value=""
        onchange={(e) => { const v = text(e); if (v) onedit([{ path: ['pci', pcis.length], value: { address: v } }]); (e.currentTarget as HTMLSelectElement).value = ''; }}>
        <option value="">加入宿主机的 PCI 设备…</option>
        {#each pciChoices as d (d.address)}
          <option value={d.address}>{d.address.replace(/^0000:/, '')} · {pciClass(d)} · {pciName(d)}{d.iommu_group != null ? ` · 组 ${d.iommu_group}` : ''}</option>
        {/each}
      </select>
    </div>
  </section>

  <section class="panel wide" aria-labelledby="f-usb">
    <h2 id="f-usb">USB 设备<span class="aside">启动时接入；运行中插拔在「设备」页</span></h2>
    <table class="t">
      <thead><tr><th scope="col">ID</th><th scope="col">名称</th><th scope="col">客户机端口</th><th scope="col">没插时跳过</th><th scope="col"><span class="sr">操作</span></th></tr></thead>
      <tbody>
        {#each usbs as u, i (i)}
          <tr>
            <td class="m">{usbKey(u.vendor, u.product)}</td>
            <td>{usbName(usbOf(u.vendor, u.product), '现在没插')}</td>
            <td><input class="input m tiny" aria-label="客户机端口" placeholder="自动" value={u.port ?? ''} onchange={(e) => set(['usb', i, 'port'], text(e))} /></td>
            <td><input type="checkbox" aria-label="没插时跳过" checked={u.optional ?? false} onchange={(e) => set(['usb', i, 'optional'], checked(e), false)} /></td>
            <td><button class="btn small" type="button" onclick={() => onedit([{ path: ['usb', i] }])}>移除</button></td>
          </tr>
        {:else}
          <tr><td colspan="5" class="muted">没有 USB 设备。</td></tr>
        {/each}
      </tbody>
    </table>
    <div class="foot">
      <select class="input" aria-label="加入 USB 设备" value=""
        onchange={(e) => {
          const v = text(e);
          const u = usbChoices.find((x) => `${x.bus}-${x.device}` === v);
          if (u) onedit([{ path: ['usb', usbs.length], value: { vendor: u.vendor, product: u.product, optional: true } }]);
          (e.currentTarget as HTMLSelectElement).value = '';
        }}>
        <option value="">加入宿主机上插着的 USB 设备…</option>
        {#each usbChoices as u (`${u.bus}-${u.device}`)}
          <option value={`${u.bus}-${u.device}`}>{usbName(u, usbKey(u.vendor, u.product))} · {usbKey(u.vendor, u.product)} · 端口 {u.port_path}</option>
        {/each}
      </select>
    </div>
  </section>

  <p class="rest muted wide">时钟、身份（序列号、UUID）、插件、ACPI 表、QEMU 附加参数等不常改的设置，在「TOML 原文」里改。</p>
</div>


<style>
  .grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(420px, 1fr)); gap: 12px; align-content: start; }
  .grid.busy { opacity: .7; pointer-events: none; }
  .wide { grid-column: 1 / -1; }
  .form { padding: 10px 12px 12px; display: grid; grid-template-columns: 110px 1fr; gap: 8px 12px; align-items: center; font-size: 12.5px; }
  .form > label, .lbl { color: var(--text-3); }
  .row { display: flex; gap: 6px; flex-wrap: wrap; }
  .short { width: 160px; }
  .tiny { width: 64px; }
  .path { width: 100%; min-width: 260px; }
  .checks { display: flex; flex-direction: column; gap: 4px; }
  .checks label { display: inline-flex; align-items: center; gap: 6px; }
  .t td { vertical-align: middle; }
  .t .input { height: 24px; }
  .new td { background: var(--panel-head); }
  .foot { padding: 8px 12px; border-top: 1px solid var(--line-faint); }
  .foot .input { max-width: 100%; }
  .small { height: 24px; padding: 0 10px; font-size: 12px; }
  .rest { margin: 0; font-size: 12px; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); }
</style>
