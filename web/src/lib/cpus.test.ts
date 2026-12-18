import { describe, expect, it } from 'vitest';
import { formatCpus, parseCpus } from './cpus';

describe('cpu lists', () => {
  it('round-trips', () => {
    expect(parseCpus('0-3,8, 10-11')).toEqual([0, 1, 2, 3, 8, 10, 11]);
    expect(formatCpus([11, 0, 1, 2, 3, 8, 10, 3])).toBe('0-3,8,10-11');
    expect(formatCpus([])).toBe('');
  });
});
