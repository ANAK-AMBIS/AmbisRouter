import { describe, expect, it } from 'vitest';
import { accountStatus, accountStrategy, comboStrategy, quotaRows, withComboStrategy, withProxyPool } from './router';

describe('setelan router', () => {
  it('strategi combo sendiri menang atas setelan umum', () => {
    const settings = { comboStrategy: 'round_robin', comboStrategies: { a: { fallbackStrategy: 'fusion' } } };
    expect(comboStrategy(settings, 'a')).toBe('fusion');
    expect(comboStrategy(settings, 'b')).toBe('round-robin');
    expect(comboStrategy({}, 'b')).toBe('fallback');
  });

  it('ganti nama combo membawa setelannya dan tidak menyentuh combo lain', () => {
    const settings = { comboStrategies: { a: { fallbackStrategy: 'smart', smartPolicy: 'x' }, b: { judgeModel: 'j' } } };
    expect(withComboStrategy(settings, 'a', 'baru', { fallbackStrategy: 'fusion' })).toEqual({
      b: { judgeModel: 'j' },
      baru: { fallbackStrategy: 'fusion', smartPolicy: 'x' },
    });
  });

  it('strategi akun dibaca per provider', () => {
    const settings = { fallbackStrategy: 'round-robin', providerStrategies: { x: { fallbackStrategy: 'fill-first' } } };
    expect(accountStrategy(settings, 'x').roundRobin).toBe(false);
    expect(accountStrategy(settings, 'y').roundRobin).toBe(true);
  });

  it('status akun', () => {
    expect(accountStatus({ is_active: false, needsLogin: true })).toBe('Nonaktif');
    expect(accountStatus({ is_active: true, needsLogin: true })).toBe('Perlu login ulang');
    expect(accountStatus({ is_active: true, resting: { seconds: 90, models: ['m'] } })).toBe('Istirahat 2 mnt (m)');
    expect(accountStatus({ is_active: true })).toBe('Aktif');
  });

  it('kuota ditampilkan sebagai sisa, saldo tanpa persen', () => {
    const base = { used: 0, resetAt: null, unlimited: false };
    expect(
      quotaRows({
        jendela: { ...base, total: 100, remaining: 60 },
        request: { ...base, total: 200, remaining: 10 },
        saldo: { ...base, total: 5, remaining: 5, currency: 'USD' },
        bebas: { ...base, total: 0, remaining: 0, unlimited: true },
      }),
    ).toEqual([
      { name: 'jendela', text: 'sisa 60%', left: 60 },
      { name: 'request', text: 'sisa 5% (10 dari 200)', left: 5 },
      { name: 'saldo', text: '5 USD', left: null },
      { name: 'bebas', text: 'tanpa batas', left: null },
    ]);
    expect(quotaRows(undefined)).toEqual([]);
  });

  it('memilih pool tidak menghapus data koneksi yang lain', () => {
    const data = { apiKey: 'x', providerSpecificData: { region: 'us', proxyPoolId: 'lama' } };
    expect(withProxyPool(data, 'baru')).toEqual({ apiKey: 'x', providerSpecificData: { region: 'us', proxyPoolId: 'baru' } });
    expect(withProxyPool(data, '')).toEqual({ apiKey: 'x', providerSpecificData: { region: 'us' } });
    expect(withProxyPool(null, '__none__')).toEqual({ providerSpecificData: { proxyPoolId: '__none__' } });
  });
});
