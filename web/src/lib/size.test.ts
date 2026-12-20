import { describe, expect, it } from 'vitest';
import { formatSize, parseSize, sizeMib } from './size';

describe('sizes', () => {
  it('reads the ways a size is written', () => {
    expect(parseSize('16G')).toEqual({ value: 16, unit: 'G' });
    expect(parseSize('16GiB')).toEqual({ value: 16, unit: 'G' });
    expect(parseSize(' 8192 m ')).toEqual({ value: 8192, unit: 'M' });
    expect(parseSize('1T')).toEqual({ value: 1024, unit: 'G' });
    expect(parseSize('512')).toEqual({ value: 512, unit: 'M' });
    expect(parseSize('lots')).toBeNull();
  });

  it('writes and measures them', () => {
    expect(formatSize(6, 'G')).toBe('6G');
    expect(sizeMib(6, 'G')).toBe(6144);
    expect(sizeMib(512, 'M')).toBe(512);
  });
});
