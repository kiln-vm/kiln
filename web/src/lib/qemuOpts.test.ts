import { describe, expect, it } from 'vitest';
import { argsToText, configPage, describeEdit, diffEdit, formatOpts, parseOpts, textToEdits } from './qemuOpts';

describe('parseOpts', () => {
  it('splits keys, bare values and escaped commas like kiln-plan', () => {
    expect(parseOpts('usb-host,product=A,, B,port=1')).toEqual([
      { key: null, value: 'usb-host' },
      { key: 'product', value: 'A, B' },
      { key: 'port', value: '1' },
    ]);
    expect(formatOpts(parseOpts('usb-host,product=A,, B,port=1'))).toBe('usb-host,product=A,, B,port=1');
    expect(parseOpts('')).toEqual([]);
    expect(parseOpts(null)).toEqual([]);
  });
});

describe('diffEdit', () => {
  it('is null when nothing changed', () => {
    expect(diffEdit('rtc', 'base=utc,driftfix=slew', ' base=utc,driftfix=slew ')).toBeNull();
  });
  it('sets and unsets keyed options', () => {
    expect(diffEdit('rtc', 'base=utc,driftfix=slew', 'base=localtime,clock=host')).toEqual({
      id: 'rtc',
      set: { base: 'localtime', clock: 'host' },
      unset: ['driftfix'],
    });
  });
  it('replaces the whole value when a bare value changes', () => {
    expect(diffEdit('cpu', 'host,invtsc=on', 'EPYC,invtsc=on')).toEqual({ id: 'cpu', value: 'EPYC,invtsc=on' });
  });
  it('replaces the whole value when it is emptied or keys repeat', () => {
    expect(diffEdit('msg', 'timestamp=on', '')).toEqual({ id: 'msg', value: '' });
    expect(diffEdit('x', 'a=1,a=2', 'a=1,a=3')).toEqual({ id: 'x', value: 'a=1,a=3' });
  });
});

describe('describeEdit', () => {
  it('says what each kind does', () => {
    expect(describeEdit({ flag: '-device', value: 'virtio-rng-pci' })).toBe('新加 -device virtio-rng-pci');
    expect(describeEdit({ id: 'usb1', remove: true })).toBe('去掉 usb1');
    expect(describeEdit({ id: 'rtc', set: { base: 'utc' }, unset: ['driftfix'] })).toBe('rtc：base=utc，去掉 driftfix');
  });
});

describe('configPage', () => {
  it('sends config-driven arguments to their page', () => {
    expect(configPage({ id: 'smp', flag: '-smp', value: '16' })?.page).toBe('cpu');
    expect(configPage({ id: 'kiln-hostdev-0000-01-00-0', flag: '-device', value: 'vfio-pci,host=0000:01:00.0' })?.page).toBe('pci');
    expect(configPage({ id: 'blockdev:disk0-fmt', flag: '-blockdev', value: 'driver=qcow2' })?.page).toBe('storage');
    expect(configPage({ id: 'netdev:net0', flag: '-netdev', value: 'user,id=net0' })?.page).toBe('network');
    expect(configPage({ id: 'rtc', flag: '-rtc', value: 'base=utc' })).toBeNull();
  });
});

describe('textToEdits', () => {
  const args = [
    { id: 'rtc', flag: '-rtc', value: 'base=localtime,driftfix=slew' },
    { id: 'msg', flag: '-msg', value: 'timestamp=on' },
    { id: 'S', flag: '-S' },
    { id: 'net0', flag: '-device', value: 'e1000e,id=net0,netdev=net0' },
    { id: 'usb1', flag: '-device', value: 'usb-host,id=usb1,vendorid=0x1' },
    { id: 'smbios-type1', flag: '-smbios', value: 'type=1,serial=A' },
  ];
  const free = (t: Set<string>) => { let n = 0; while (t.has(`user:${n}`)) n++; return `user:${n}`; };

  it('finds nothing in the unchanged text', () => {
    expect(textToEdits(args, argsToText(args), free)).toEqual({ edits: [], problems: [] });
  });
  it('turns changed, deleted and new lines into edits', () => {
    const text = argsToText(args)
      .replace('base=localtime,driftfix=slew', 'base=utc,driftfix=slew')
      .replace('-msg timestamp=on\n', '')
      .replace('e1000e,id=net0,netdev=net0', 'virtio-net-pci,id=net0,netdev=net0')
      .replace('type=1,serial=A', 'type=1,serial=B')
      + '\n-device virtio-rng-pci\n\n# a comment\n';
    expect(textToEdits(args, text, free).edits).toEqual([
      { id: 'rtc', set: { base: 'utc' } },
      { id: 'net0', value: 'virtio-net-pci,id=net0,netdev=net0' },
      { id: 'smbios-type1', set: { serial: 'B' } },
      { id: 'msg', remove: true },
      { flag: '-device', id: 'user:0', value: 'virtio-rng-pci' },
    ]);
  });
  it('treats a device whose ID changed as removed and added', () => {
    const text = argsToText(args).replace('usb-host,id=usb1,vendorid=0x1', 'usb-host,id=usb9,vendorid=0x1');
    expect(textToEdits(args, text, free).edits).toEqual([
      { id: 'usb1', remove: true },
      { flag: '-device', id: 'usb9', value: 'usb-host,id=usb9,vendorid=0x1' },
    ]);
  });
  it('reports lines that do not start with a flag', () => {
    expect(textToEdits(args, 'rtc base=utc', free).problems).toEqual(['第 1 行：每行要以参数开头，例如 -device，后面跟它的值']);
  });
});
