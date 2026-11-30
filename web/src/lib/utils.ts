/** Byte-for-byte port of Leptos `segment()` — encodeURIComponent is not equivalent. */
export function segment(value: string): string {
  let out = '';
  for (const byte of new TextEncoder().encode(value)) {
    if (
      (byte >= 65 && byte <= 90) ||
      (byte >= 97 && byte <= 122) ||
      (byte >= 48 && byte <= 57) ||
      byte === 45 || byte === 95 || byte === 46 || byte === 126
    ) {
      out += String.fromCharCode(byte);
    } else {
      out += `%${byte.toString(16).toUpperCase().padStart(2, '0')}`;
    }
  }
  return out;
}

export function maskKey(raw: string): string {
  if (raw.length <= 8) return '••••';
  return `${raw.slice(0, 4)}••••${raw.slice(-4)}`;
}

export function asString(value: unknown): string {
  if (value == null) return '';
  return typeof value === 'string' ? value : String(value);
}
