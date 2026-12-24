import type { KeyLimit, LimitReset } from './types.generated';

/** Keadaan batas satu API key dari `GET /api/keys`. */
export type LimitStatus = {
  expired: boolean;
  expiresAt: string | null;
  limit: KeyLimit | null;
  used?: number;
  ratio?: number;
  blocked?: boolean;
  resetsAt?: string | null;
};

export type KeyRow = {
  id: string;
  key: string;
  name?: string | null;
  note?: string | null;
  isActive: boolean;
  access_restricted: boolean;
  access_allow: string[];
  limit?: KeyLimit | null;
  expiresAt?: string | null;
  limitStatus?: LimitStatus | null;
};

export const RESETS: { value: LimitReset; label: string; per: string }[] = [
  { value: 'daily', label: 'Setiap hari', per: 'per hari' },
  { value: 'weekly', label: 'Setiap minggu', per: 'per minggu' },
  { value: 'monthly', label: 'Setiap bulan', per: 'per bulan' },
  { value: 'never', label: 'Tidak pernah', per: 'total' },
];

export type KeyForm = {
  name: string;
  note: string;
  restricted: boolean;
  allow: string[];
  mode: 'none' | 'usd' | 'tokens';
  /** `bind:value` pada input angka mengisi number, atau null saat kosong. */
  amount: number | string | null;
  reset: LimitReset;
  /** `YYYY-MM-DD` waktu lokal; kosong berarti berlaku terus. */
  expires: string;
};

const pad = (n: number) => String(n).padStart(2, '0');

function dateInput(iso: string | null | undefined): string {
  const d = new Date(iso ?? '');
  if (Number.isNaN(d.getTime())) return '';
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

export function formFrom(key: KeyRow): KeyForm {
  return {
    name: key.name ?? '',
    note: key.note ?? '',
    restricted: key.access_restricted,
    allow: [...key.access_allow],
    mode: key.limit?.type ?? 'none',
    amount: key.limit?.value ?? '',
    reset: key.limit?.reset ?? 'monthly',
    expires: dateInput(key.expiresAt),
  };
}

function limitOf(form: KeyForm): KeyLimit | null {
  if (form.mode === 'none') return null;
  return { type: form.mode, value: Number(form.amount), reset: form.reset };
}

/** Berlaku sampai akhir hari yang dipilih. Tanggal yang tidak diubah mempertahankan jam aslinya. */
function expiryOf(form: KeyForm, key: KeyRow): string | null {
  if (!form.expires) return null;
  if (form.expires === dateInput(key.expiresAt)) return key.expiresAt ?? null;
  const [y, m, d] = form.expires.split('-').map(Number);
  return new Date(y, m - 1, d, 23, 59, 59, 999).toISOString();
}

/** Pesan kesalahan isian, atau teks kosong. */
export function formError(form: KeyForm, key: KeyRow, now: number = Date.now()): string {
  if (form.mode !== 'none') {
    const value = Number(form.amount);
    const max = form.mode === 'tokens' ? 1e12 : 1e6;
    if (!(value > 0)) return 'Isi batas yang lebih besar dari 0.';
    if (value > max) return `Batas paling banyak ${formatAmount(form.mode, max)}.`;
    if (form.mode === 'tokens' && !Number.isInteger(value)) return 'Batas token harus bilangan bulat.';
  }
  const expires = expiryOf(form, key);
  if (expires && expires !== key.expiresAt && Date.parse(expires) <= now) {
    return 'Tanggal berakhir harus di masa depan.';
  }
  return '';
}

/** Hanya bagian yang berubah yang dikirim, supaya tidak menimpa perubahan dari tempat lain. */
export function changes(form: KeyForm, key: KeyRow): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
  if (form.name.trim() !== (key.name ?? '')) out.name = form.name;
  if (form.note.trim() !== (key.note ?? '')) out.note = form.note;
  const allow = form.restricted ? form.allow : [];
  if (form.restricted !== key.access_restricted || !same(allow, key.access_allow)) {
    out.access = { restricted: form.restricted, allow };
  }
  const limit = limitOf(form);
  const before = key.limit ?? null;
  if (!same(limit && [limit.type, limit.value, limit.reset], before && [before.type, before.value, before.reset])) {
    out.limit = limit;
  }
  const expires = expiryOf(form, key);
  if (expires !== (key.expiresAt ?? null)) out.expiresAt = expires;
  return out;
}

/** `$3.20` atau `1,2 jt token`. */
export function formatAmount(type: string, value: number): string {
  if (type === 'usd') return `$${value.toFixed(2)}`;
  const short = new Intl.NumberFormat('id-ID', { notation: 'compact', maximumFractionDigits: 1 });
  return `${short.format(value)} token`;
}

/** Baris meter untuk tabel; `null` bila key tidak punya batas. */
export function meter(status: LimitStatus | null | undefined) {
  if (!status?.limit) return null;
  const { limit, used = 0, ratio = 0 } = status;
  const per = RESETS.find((r) => r.value === limit.reset)?.per ?? '';
  return {
    text: `${formatAmount(limit.type, used)} dari ${formatAmount(limit.type, limit.value)} ${per}`,
    percent: Math.min(100, Math.round(ratio * 100)),
    warn: ratio >= 0.8 && ratio < 1,
    full: !!status.blocked,
  };
}

export function keyState(key: KeyRow): { label: string; ok: boolean } {
  if (!key.isActive) return { label: 'dijeda', ok: false };
  if (key.limitStatus?.expired) return { label: 'kedaluwarsa', ok: false };
  if (key.limitStatus?.blocked) return { label: 'batas habis', ok: false };
  return { label: 'aktif', ok: true };
}

/** Key untuk dipakai dashboard sendiri: yang masih bisa dipakai, sebisanya tanpa batasan model. */
export function usableKey(keys: KeyRow[]): KeyRow | undefined {
  const usable = keys.filter((key) => keyState(key).ok);
  return usable.find((key) => !key.access_restricted) ?? usable[0];
}
