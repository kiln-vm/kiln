import { describe, expect, it } from 'vitest';
import { duration, gib } from './format';

describe('format', () => {
  it('durations', () => {
    expect(duration(59)).toBe('0 分钟');
    expect(duration(3 * 3600 + 120)).toBe('3 小时 2 分');
    expect(duration(2 * 86400 + 5 * 3600)).toBe('2 天 5 小时');
  });
  it('sizes', () => {
    expect(gib(15148)).toBe('14.8 GiB');
  });
});
