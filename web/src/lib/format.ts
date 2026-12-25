/** 1234 -> "1,2 rb", 1_500_000 -> "1,5 jt"; small numbers keep thousand separators. */
export function fmtCompact(n: number): string {
  const abs = Math.abs(n);
  const one = (v: number) => v.toLocaleString('id-ID', { maximumFractionDigits: 1 });
  if (abs >= 1e9) return `${one(n / 1e9)} M`;
  if (abs >= 1e6) return `${one(n / 1e6)} jt`;
  if (abs >= 1e4) return `${one(n / 1e3)} rb`;
  return Math.round(n).toLocaleString('id-ID');
}

/** Relative time in Indonesian, e.g. "baru saja", "5 mnt lalu", "3 hr lalu". */
export function timeAgo(ms: number, now = Date.now()): string {
  if (!ms) return '—';
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 10) return 'baru saja';
  if (s < 60) return `${s} dtk lalu`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} mnt lalu`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h} jam lalu`;
  const d = Math.floor(h / 24);
  if (d < 30) return `${d} hr lalu`;
  return new Date(ms).toLocaleDateString('id-ID');
}

export function fullTime(ms: number): string {
  return ms ? new Date(ms).toLocaleString('id-ID') : '';
}
