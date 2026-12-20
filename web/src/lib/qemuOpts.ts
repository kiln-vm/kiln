// QEMU option strings (`virtio-net-pci,id=net0,mac=…`) and the edits the
// start plan page makes to them. Parsing matches kiln-plan's `Opts`: `,,`
// is a literal comma, a part without `=` is a bare value.

import type { Arg, ArgEdit } from './api/types';

export type Opt = { key: string | null; value: string };

export function parseOpts(s: string | null | undefined): Opt[] {
  if (!s) return [];
  const parts: string[] = [];
  let cur = '';
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (c === ',') {
      if (s[i + 1] === ',') {
        cur += ',';
        i++;
      } else {
        parts.push(cur);
        cur = '';
      }
    } else {
      cur += c;
    }
  }
  parts.push(cur);
  return parts.map((p) => {
    const at = p.indexOf('=');
    return at < 0 ? { key: null, value: p } : { key: p.slice(0, at), value: p.slice(at + 1) };
  });
}

export function formatOpts(opts: Opt[]): string {
  return opts.map((o) => (o.key != null ? `${o.key}=` : '') + o.value.replaceAll(',', ',,')).join(',');
}

/**
 * The edit that turns `before` into `after` for argument `id`: options set
 * and dropped by key when only keyed options changed, else the whole value.
 * `null` when nothing changed.
 */
export function diffEdit(id: string, before: string | null | undefined, after: string): ArgEdit | null {
  const a = parseOpts(before);
  const b = parseOpts(after.trim());
  if (formatOpts(a) === formatOpts(b)) return null;
  const bare = (o: Opt[]) => o.filter((x) => x.key == null).map((x) => x.value);
  const keys = (o: Opt[]) => o.filter((x) => x.key != null).map((x) => x.key!);
  const unique = (k: string[]) => new Set(k).size === k.length;
  // Bare values (a driver name, `host`) and repeated keys only survive a
  // whole-value edit; so does an emptied value.
  if (!b.length || bare(a).join('\0') !== bare(b).join('\0') || !unique(keys(a)) || !unique(keys(b))) {
    return { id, value: formatOpts(b) };
  }
  const was = new Map(a.filter((x) => x.key != null).map((x) => [x.key!, x.value]));
  const now = new Map(b.filter((x) => x.key != null).map((x) => [x.key!, x.value]));
  const set: Record<string, string> = {};
  for (const [k, v] of now) if (was.get(k) !== v) set[k] = v;
  const unset = [...was.keys()].filter((k) => !now.has(k));
  const e: ArgEdit = { id };
  if (Object.keys(set).length) e.set = set;
  if (unset.length) e.unset = unset;
  return e;
}

/** One line in Chinese saying what an edit does. */
export function describeEdit(e: ArgEdit): string {
  if (e.flag) return `新加 ${e.flag}${e.value ? ` ${e.value}` : ''}`;
  if (e.remove) return `去掉 ${e.id}`;
  const parts: string[] = [];
  if (e.value != null) parts.push(`整个值换成 ${e.value}`);
  for (const [k, v] of Object.entries(e.set ?? {})) parts.push(`${k}=${v}`);
  for (const k of e.unset ?? []) parts.push(`去掉 ${k}`);
  return `${e.id}：${parts.join('，')}`;
}

/** The configuration page that sets an argument, when one does. */
export function configPage(a: Arg): { page: string; label: string } | null {
  const head = parseOpts(a.value)[0]?.value ?? '';
  if (a.id === 'smp') return { page: 'cpu', label: '处理器' };
  if (a.id === 'm' || a.id === 'object:kiln-ram') return { page: 'memory', label: '内存' };
  if (head === 'vfio-pci') return { page: 'pci', label: 'PCI 直通' };
  if (head === 'usb-host') return { page: 'usb', label: 'USB 设备' };
  if (/^(blockdev:)?(disk|cdrom)\d+(-|$)/.test(a.id)) return { page: 'storage', label: '存储' };
  if (/^(netdev:)?net\d+$/.test(a.id)) return { page: 'network', label: '网络' };
  if (a.id.startsWith('extra:')) return { page: 'file', label: '配置文件（extra_args）' };
  return null;
}

/** The plugin that added an argument (not just changed one of Kiln's). */
export function addedByPlugin(a: Arg): string | null {
  const s = a.source ?? '';
  return s.startsWith('plugin:') ? s.slice('plugin:'.length).split('+')[0] ?? null : null;
}

// ---- The command line as text, one argument per line ----

/** The command as editable text: one argument per line, `-flag value`. */
export function argsToText(args: Arg[]): string {
  return args.map((a) => (a.value != null && a.value !== '' ? `${a.flag} ${a.value}` : a.flag)).join('\n');
}

export type Line = { flag: string; value: string; line: number };

/** Parses the text back: blank lines and `#` comments are skipped. */
export function parseText(text: string): { lines: Line[]; problems: string[] } {
  const lines: Line[] = [];
  const problems: string[] = [];
  text.split('\n').forEach((raw, i) => {
    const t = raw.trim();
    if (!t || t.startsWith('#')) return;
    const sp = t.search(/\s/);
    const flag = sp < 0 ? t : t.slice(0, sp);
    const value = sp < 0 ? '' : t.slice(sp).trim();
    if (!/^-[A-Za-z0-9][\w.-]*$/.test(flag)) {
      problems.push(`第 ${i + 1} 行：每行要以参数开头，例如 -device，后面跟它的值`);
      return;
    }
    lines.push({ flag, value, line: i + 1 });
  });
  return { lines, problems };
}

/** What identifies an argument among others with the same flag. */
function identity(flag: string, value: string): string {
  const o = parseOpts(value);
  const get = (k: string) => o.find((x) => x.key === k)?.value;
  switch (flag) {
    case '-device':
    case '-netdev':
    case '-object':
    case '-chardev':
    case '-tpmdev':
    case '-fsdev':
      return get('id') ?? '';
    case '-blockdev':
      return get('node-name') ?? '';
    case '-smbios':
      return get('type') ?? '';
    case '-global': {
      const d = get('driver');
      if (d) return `${d}.${get('property') ?? ''}`;
      return (o[0]?.value ?? '').split('=')[0] ?? '';
    }
    default:
      return '';
  }
}

/**
 * The edits that turn Kiln's arguments into the text: lines equal to an
 * argument keep it; a changed line is matched to its argument by flag and
 * ID (or by flag, for flags used once); arguments without a line are
 * removed and lines without an argument are added. Order is Kiln's.
 */
export function textToEdits(args: Arg[], text: string, freeId: (taken: Set<string>) => string): { edits: ArgEdit[]; problems: string[] } {
  const { lines, problems } = parseText(text);
  const left = new Set(args.map((_, i) => i));
  const unmatched: Line[] = [];
  const edits: ArgEdit[] = [];
  const render = (a: Arg) => (a.value != null && a.value !== '' ? `${a.flag} ${a.value}` : a.flag);
  // Unchanged lines first, so a changed one cannot take their argument.
  for (const l of lines) {
    const i = [...left].find((k) => render(args[k]!) === (l.value ? `${l.flag} ${l.value}` : l.flag));
    if (i === undefined) unmatched.push(l);
    else left.delete(i);
  }
  const added: Line[] = [];
  for (const l of unmatched) {
    const same = [...left].filter((k) => args[k]!.flag === l.flag);
    const id = identity(l.flag, l.value);
    let i: number | undefined;
    if (id) i = same.find((k) => identity(args[k]!.flag, args[k]!.value ?? '') === id);
    if (i === undefined && same.length === 1 && args.filter((a) => a.flag === l.flag).length === 1) i = same[0];
    if (i === undefined) {
      added.push(l);
      continue;
    }
    left.delete(i);
    const e = diffEdit(args[i]!.id, args[i]!.value, l.value);
    if (e) edits.push(e);
  }
  for (const i of [...left].sort((a, b) => a - b)) edits.push({ id: args[i]!.id, remove: true });
  const taken = new Set(args.map((a) => a.id));
  for (const l of added) {
    // Named the way Kiln names its own: a device by its ID, other kinds
    // prefixed (`netdev:net1`, `blockdev:disk1-file`).
    const own = identity(l.flag, l.value);
    const named = own && ['-device', '-netdev', '-object', '-chardev', '-tpmdev', '-blockdev'].includes(l.flag)
      ? (l.flag === '-device' ? own : `${l.flag.slice(1)}:${own}`)
      : '';
    const id = named && !taken.has(named) ? named : freeId(taken);
    taken.add(id);
    edits.push(l.value ? { flag: l.flag, id, value: l.value } : { flag: l.flag, id });
  }
  return { edits, problems };
}
