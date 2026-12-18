import type { VmState } from './api/types';

/** Fill colour for a VM's state mark; `transparent` when stopped. */
export function stateFill(state: VmState | undefined, valid = true): string {
  if (!valid) return 'var(--bad)';
  if (state === 'running') return 'var(--ok-dot)';
  if (state === 'paused') return 'var(--warn-dot)';
  if (state === 'starting' || state === 'stopping' || state === 'shutting_down') return 'var(--accent)';
  return 'transparent';
}
