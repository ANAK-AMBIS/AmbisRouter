import { describe, expect, it } from 'vitest';
import { accountStatus, accountStrategy, comboStrategy, withComboStrategy } from './router';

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
});
