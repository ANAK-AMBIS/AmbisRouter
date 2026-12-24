import { describe, expect, it } from 'vitest';
import { changes, formError, formFrom, keyState, meter, usableKey, type KeyRow } from './keys';

const key = (over: Partial<KeyRow> = {}): KeyRow => ({
  id: 'k',
  key: 'sk-1••••abcd',
  name: 'Laptop',
  isActive: true,
  access_restricted: false,
  access_allow: [],
  ...over,
});

describe('changes', () => {
  it('sends nothing when nothing changed', () => {
    const full = key({
      note: 'catatan',
      access_restricted: true,
      access_allow: ['openai/gpt-4o'],
      limit: { type: 'usd', value: 5, reset: 'weekly' },
      expiresAt: '2030-01-02T03:04:05.000Z',
    });
    expect(changes(formFrom(full), full)).toEqual({});
    expect(changes(formFrom(key()), key())).toEqual({});
  });

  it('sends only the edited part', () => {
    const row = key({ limit: { type: 'usd', value: 5, reset: 'weekly' } });
    const form = { ...formFrom(row), amount: 7 };
    expect(changes(form, row)).toEqual({ limit: { type: 'usd', value: 7, reset: 'weekly' } });
    expect(changes({ ...form, mode: 'none' }, row)).toEqual({ limit: null });
  });

  it('keeps a key valid through the end of the chosen day', () => {
    const sent = changes({ ...formFrom(key()), expires: '2030-05-06' }, key());
    expect(sent.expiresAt).toBe(new Date(2030, 4, 6, 23, 59, 59, 999).toISOString());
  });
});

describe('formError', () => {
  it('explains what is wrong', () => {
    const form = formFrom(key());
    expect(formError(form, key())).toBe('');
    expect(formError({ ...form, mode: 'usd', amount: null }, key())).toContain('lebih besar dari 0');
    expect(formError({ ...form, mode: 'tokens', amount: 1.5 }, key())).toContain('bilangan bulat');
    expect(formError({ ...form, expires: '2020-01-01' }, key())).toContain('masa depan');
    // Key yang sudah kedaluwarsa tetap bisa diganti namanya.
    const old = key({ expiresAt: '2020-01-01T00:00:00.000Z' });
    expect(formError(formFrom(old), old)).toBe('');
  });
});

describe('status', () => {
  const limit = { type: 'tokens', value: 1000, reset: 'daily' } as const;
  const status = (used: number) => ({
    expired: false, expiresAt: null, limit, used, ratio: used / 1000, blocked: used >= 1000,
  });

  it('describes the meter', () => {
    expect(meter(null)).toBeNull();
    expect(meter(status(850))).toMatchObject({ percent: 85, warn: true, full: false });
    expect(meter(status(2000))).toMatchObject({ percent: 100, warn: false, full: true });
  });

  it('picks a key that still works', () => {
    const spent = key({ id: 'habis', limitStatus: status(1000) });
    const narrow = key({ id: 'sempit', access_restricted: true });
    expect(keyState(spent).label).toBe('batas habis');
    expect(usableKey([spent, key({ isActive: false }), narrow, key({ id: 'bebas' })])?.id).toBe('bebas');
    expect(usableKey([spent, narrow])?.id).toBe('sempit');
    expect(usableKey([spent])).toBeUndefined();
  });
});
