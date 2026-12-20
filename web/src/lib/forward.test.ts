import { describe, expect, it } from 'vitest';
import { formatForward, parseForward } from './forward';

describe('port forwards', () => {
  it('reads every form kilnd reads', () => {
    expect(parseForward('2222-22')).toEqual({ protocol: 'tcp', addr: '127.0.0.1', host: 2222, guest: 22 });
    expect(parseForward('udp:0.0.0.0:53-53')).toEqual({ protocol: 'udp', addr: '0.0.0.0', host: 53, guest: 53 });
    expect(parseForward('tcp:host:1-2')).toBeNull();
  });
  it('writes the default address short', () => {
    expect(formatForward({ protocol: 'tcp', addr: '127.0.0.1', host: 2222, guest: 22 })).toBe('tcp:2222-22');
    expect(formatForward({ protocol: 'udp', addr: '0.0.0.0', host: 53, guest: 53 })).toBe('udp:0.0.0.0:53-53');
    expect(formatForward({ protocol: 'tcp', addr: '', host: null, guest: 22 })).toBeNull();
  });
});
