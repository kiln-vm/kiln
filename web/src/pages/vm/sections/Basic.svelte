<!-- 基本: name and description, guest system, firmware and platform, QEMU. -->
<script lang="ts">
  import { Select, SelectItem, TextInput } from 'carbon-components-svelte';
  import { call } from '../../../lib/api/client';
  import type { VmSpec } from '../../../lib/api/types';
  import QemuPath from '../../../lib/ui/QemuPath.svelte';
  import type { VmDraft } from '../../../lib/vmDraft.svelte';

  let { draft, spec }: { draft: VmDraft; spec: VmSpec } = $props();

  // The QEMU used when this VM names none (host.toml's, else kilnd's).
  let defaultQemu = $state('');
  call('check_qemu', { query: {} }).then((c) => (defaultQemu = c.binary), () => {});

  const os = $derived(spec.guest?.os ?? 'other');
  const auto = (on: string) => `自动（${on}）`;
  const forWindows = $derived(os === 'windows' ? '开' : '关');
  const str = (d: unknown) => String(d ?? '').trim();
</script>

<section class="panel" aria-labelledby="b-id">
  <h2 id="b-id">名称与系统</h2>
  <div class="grid">
    <TextInput labelText="名称" value={spec.name} readonly helperText="名称也是文件名；改名要新建一台" />
    <Select labelText="客户机系统" selected={os} helperText="决定时钟、Hyper-V、设备型号等默认值"
      on:update={(e) => draft.set(['guest', 'os'], e.detail, 'other')}>
      <SelectItem value="windows" text="Windows" />
      <SelectItem value="linux" text="Linux" />
      <SelectItem value="other" text="其他" />
    </Select>
    <div class="span2">
      <TextInput labelText="说明" placeholder="比如用途、所在产线" value={spec.description ?? ''}
        on:change={(e) => draft.set(['description'], str(e.detail))} />
    </div>
  </div>
</section>

<section class="panel" aria-labelledby="b-fw">
  <h2 id="b-fw">固件与平台</h2>
  <div class="grid">
    <Select labelText="固件" selected={spec.firmware?.type ?? 'uefi'} on:update={(e) => draft.set(['firmware', 'type'], e.detail, 'uefi')}>
      <SelectItem value="uefi" text="UEFI" />
      <SelectItem value="bios" text="BIOS（传统）" />
    </Select>
    <Select labelText="安全启动" selected={spec.firmware?.secure_boot ?? 'auto'} disabled={(spec.firmware?.type ?? 'uefi') === 'bios'}
      helperText={(spec.firmware?.type ?? 'uefi') === 'bios' ? '只有 UEFI 有' : undefined}
      on:update={(e) => draft.set(['firmware', 'secure_boot'], e.detail, 'auto')}>
      <SelectItem value="auto" text={auto(forWindows)} />
      <SelectItem value="on" text="开" />
      <SelectItem value="off" text="关" />
    </Select>
    <Select labelText="TPM 2.0" selected={spec.tpm?.enable ?? 'auto'} on:update={(e) => draft.set(['tpm', 'enable'], e.detail, 'auto')}>
      <SelectItem value="auto" text={auto(forWindows)} />
      <SelectItem value="on" text="开" />
      <SelectItem value="off" text="关" />
    </Select>
    <Select labelText="Hyper-V 优化" selected={spec.hyperv?.enable ?? 'auto'} on:update={(e) => draft.set(['hyperv', 'enable'], e.detail, 'auto')}>
      <SelectItem value="auto" text={auto(forWindows)} />
      <SelectItem value="on" text="开" />
      <SelectItem value="off" text="关" />
    </Select>
    <TextInput labelText="机器类型" placeholder="q35" value={spec.qemu?.machine ?? ''}
      helperText="留空用最新的 q35；也可写带版本的，如 pc-q35-11.1"
      on:change={(e) => draft.set(['qemu', 'machine'], str(e.detail), 'q35')} />
  </div>
</section>

<section class="panel" aria-labelledby="b-qemu">
  <h2 id="b-qemu">QEMU</h2>
  <div class="pad">
    <QemuPath id="b-qbin" value={spec.qemu?.binary ?? ''} fallback={defaultQemu} fallbackNote="「系统 → 设置」里的默认"
      onchange={(v) => draft.set(['qemu', 'binary'], v)} />
  </div>
</section>

<p class="rest">时钟、身份（序列号、UUID）、插件、ACPI 表、QEMU 附加参数等不常改的设置，在「配置文件」里改。</p>

<style>
  .grid { padding: 12px; display: grid; grid-template-columns: repeat(auto-fill, minmax(240px, 1fr)); gap: 16px; }
  .span2 { grid-column: span 2; }
  .pad { padding: 12px; }
  .rest { margin: 0; font-size: 12px; color: var(--text-3); }
</style>
