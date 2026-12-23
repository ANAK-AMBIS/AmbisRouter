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

/** Epoch ms → "2026-12-04 07:06:17" waktu lokal. Nilai tak valid → "—". */
export function formatTs(tsMs: unknown): string {
  const n = Number(tsMs);
  if (!Number.isFinite(n) || n <= 0) return '—';
  const d = new Date(n);
  if (Number.isNaN(d.getTime())) return '—';
  const p = (v: number): string => String(v).padStart(2, '0');
  return (
    `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ` +
    `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`
  );
}

/** Jarak waktu relatif, mis. "3 menit lalu". */
export function formatAgo(tsMs: unknown, now: number = Date.now()): string {
  const n = Number(tsMs);
  if (!Number.isFinite(n) || n <= 0) return '';
  const diff = Math.max(0, now - n);
  const s = Math.floor(diff / 1000);
  if (s < 60) return 'baru saja';
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} menit lalu`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h} jam lalu`;
  return `${Math.floor(h / 24)} hari lalu`;
}
