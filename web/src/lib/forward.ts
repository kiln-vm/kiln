// `user`-mode port forwards as the configuration writes them
// (`[tcp|udp:][addr:]host_port-guest_port`) and as forms edit them.

export type Forward = { protocol: 'tcp' | 'udp'; addr: string; host: number | null; guest: number | null };

/** The same rules as kilnd's `parse_forward`; `null` when it does not read. */
export function parseForward(text: string): Forward | null {
  const m = /^\s*(?:(tcp|udp):)?(?:([\d.]+):)?(\d+)-(\d+)\s*$/.exec(text ?? '');
  if (!m) return null;
  return { protocol: (m[1] as 'tcp' | 'udp') ?? 'tcp', addr: m[2] ?? '127.0.0.1', host: Number(m[3]), guest: Number(m[4]) };
}

/** Back to text; the default address is left out. `null` until both ports are set. */
export function formatForward(f: Forward): string | null {
  if (!f.host || !f.guest) return null;
  const addr = f.addr.trim() && f.addr.trim() !== '127.0.0.1' ? `${f.addr.trim()}:` : '';
  return `${f.protocol}:${addr}${f.host}-${f.guest}`;
}
