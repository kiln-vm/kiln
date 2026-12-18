import type { UsbDevice } from './api/types';

const hex = (v: string | null | undefined) => (v ?? '').replace(/^0x/i, '').toLowerCase();

/** `vendor:product` in lower-case hex without `0x`, for comparing IDs. */
export const usbKey = (v: string | null | undefined, p: string | null | undefined): string => `${hex(v)}:${hex(p)}`;

/** Manufacturer and product name, or `fallback`. */
export function usbName(u: UsbDevice | undefined, fallback: string): string {
  return u ? [u.manufacturer_name, u.product_name].filter(Boolean).join(' ') || fallback : fallback;
}

/** Hubs are plumbing: never offered for passing through. */
export const isHub = (u: UsbDevice): boolean => /hub/i.test(u.product_name ?? '');
