import { describe, expect, it } from 'vitest';
import { changed, diffLines, hunks } from './diff';

describe('diffLines', () => {
  it('marks added and removed lines', () => {
    const d = diffLines('a\nb\nc\n', 'a\nB\nc\nd\n');
    expect(d.map((l) => `${l.kind[0]}${l.text}`)).toEqual(['sa', 'db', 'aB', 'sc', 'ad']);
    expect(changed(d)).toEqual({ added: 2, removed: 1 });
    expect(d[3]).toMatchObject({ old: 3, new: 3 });
  });

  it('handles empty sides', () => {
    expect(diffLines('', 'x\n').map((l) => l.kind)).toEqual(['add']);
    expect(diffLines('x', '').map((l) => l.kind)).toEqual(['del']);
    expect(diffLines('', '')).toEqual([]);
  });

  it('folds unchanged runs', () => {
    const before = Array.from({ length: 20 }, (_, i) => `l${i}`).join('\n');
    const after = before.replace('l10', 'L10');
    const h = hunks(diffLines(before, after), 2);
    expect(h.map((l) => l?.text ?? '…')).toEqual(['l8', 'l9', 'l10', 'L10', 'l11', 'l12']);
    expect(hunks(diffLines(before, before))).toEqual([]);
  });
});
