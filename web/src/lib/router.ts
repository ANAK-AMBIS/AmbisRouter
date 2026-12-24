/** Setelan gaya 9router yang dibaca server, dan status akun untuk ditampilkan. */

export const comboStrategies = [
  { value: 'fallback', label: 'Fallback', desc: 'Berurutan; pindah kalau yang di depan gagal.' },
  { value: 'round-robin', label: 'Round robin', desc: 'Model bergiliran di depan.' },
  { value: 'fusion', label: 'Fusion', desc: 'Semua model menjawab, lalu satu model merangkum.' },
  { value: 'smart', label: 'Smart', desc: 'Satu model kecil memilih model yang paling cocok.' },
];

type Settings = Record<string, any>;

const normal = (strategy: unknown): string => {
  const name = String(strategy ?? '').replace('_', '-');
  return comboStrategies.some((s) => s.value === name) ? name : '';
};

/** Strategi yang berlaku untuk combo ini; server memakai aturan yang sama. */
export function comboStrategy(settings: Settings, combo: string): string {
  return normal(settings.comboStrategies?.[combo]?.fallbackStrategy) || normal(settings.comboStrategy) || 'fallback';
}

/** `comboStrategies` baru setelah satu combo diubah; setelan lain di dalamnya dipertahankan. */
export function withComboStrategy(
  settings: Settings,
  oldName: string,
  name: string,
  patch: Record<string, unknown>,
): Record<string, any> {
  const { [oldName]: own, ...rest } = settings.comboStrategies ?? {};
  return { ...rest, [name]: { ...own, ...patch } };
}

export function accountStrategy(settings: Settings, provider: string): { roundRobin: boolean; sticky: number } {
  const own = settings.providerStrategies?.[provider] ?? {};
  const strategy = String(own.fallbackStrategy ?? settings.fallbackStrategy ?? '');
  return {
    roundRobin: normal(strategy) === 'round-robin',
    sticky: Number(own.stickyRoundRobinLimit ?? settings.stickyRoundRobinLimit ?? 3) || 3,
  };
}

function duration(seconds: number): string {
  if (seconds < 60) return `${Math.max(1, Math.round(seconds))} dtk`;
  if (seconds < 3600) return `${Math.round(seconds / 60)} mnt`;
  return `${Math.round(seconds / 360) / 10} jam`;
}

export function accountStatus(conn: Record<string, any>): string {
  if (!conn.is_active) return 'Nonaktif';
  if (conn.needsLogin) return 'Perlu login ulang';
  if (conn.resting) {
    const models = conn.resting.models ?? [];
    return `Istirahat ${duration(conn.resting.seconds)}${models.length ? ` (${models.join(', ')})` : ''}`;
  }
  return 'Aktif';
}

interface Quota {
  used: number;
  total: number;
  remaining: number;
  resetAt: string | null;
  unlimited: boolean;
  /** Saldo, bukan kuota: hanya sisanya yang diketahui. */
  currency?: string;
}

export interface QuotaAnswer {
  plan?: string | null;
  message?: string;
  quotas?: Record<string, Quota>;
}

const amount = (n: number): string => n.toLocaleString('id-ID', { maximumFractionDigits: 2 });

/** Baris kuota siap tampil; `left` = sisa dalam persen, atau null kalau tidak ada batasnya. */
export function quotaRows(quotas: QuotaAnswer['quotas']): { name: string; text: string; left: number | null }[] {
  return Object.entries(quotas ?? {}).map(([name, q]) => {
    if (q.unlimited) return { name, text: 'tanpa batas', left: null };
    if (q.currency) return { name, text: `${amount(q.remaining)} ${q.currency}`, left: null };
    const left = q.total > 0 ? Math.min(100, Math.max(0, Math.round((q.remaining / q.total) * 100))) : 0;
    const count = q.total === 100 ? '' : ` (${amount(q.remaining)} dari ${amount(q.total)})`;
    const reset = q.resetAt ? ` · terisi lagi ${new Date(q.resetAt).toLocaleString('id-ID')}` : '';
    return { name, text: `sisa ${left}%${count}${reset}`, left };
  });
}

/** Isi `data` koneksi setelah pool diganti; '' = ikut setelan umum, '__none__' = tanpa proxy. */
export function withProxyPool(data: Record<string, any> | null, pool: string): Record<string, any> {
  const { proxyPoolId: _old, ...own } = data?.providerSpecificData ?? {};
  return { ...data, providerSpecificData: pool ? { ...own, proxyPoolId: pool } : own };
}
