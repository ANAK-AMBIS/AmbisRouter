import { describe, expect, it } from 'vitest';
import { formatAgo, formatTs, maskKey, segment } from './utils';

describe('segment', () => {
  it('mirrors Rust segment byte-for-byte', () => {
    expect(segment("aA0-_.~")).toBe('aA0-_.~');
    expect(segment("!'()*")).toBe('%21%27%28%29%2A');
    expect(segment(' Ş')).toBe('%20%C5%9E');
  });
});

describe('maskKey', () => {
  it('keeps only edges', () => {
    expect(maskKey('abcd')).toBe('••••');
    expect(maskKey('sk-1234567890')).toBe('sk-1••••7890');
  });
});

describe('formatTs', () => {
  it('renders local date and time', () => {
    const ms = new Date(2026, 11, 4, 7, 6, 17).getTime();
    expect(formatTs(ms)).toBe('2026-12-04 07:06:17');
  });

  it('falls back for invalid input', () => {
    expect(formatTs(null)).toBe('—');
    expect(formatTs('abc')).toBe('—');
    expect(formatTs(0)).toBe('—');
  });
});

describe('formatAgo', () => {
  const now = new Date(2026, 11, 4, 12, 0, 0).getTime();

  it('describes relative distance', () => {
    expect(formatAgo(now - 30_000, now)).toBe('baru saja');
    expect(formatAgo(now - 5 * 60_000, now)).toBe('5 menit lalu');
    expect(formatAgo(now - 3 * 3_600_000, now)).toBe('3 jam lalu');
    expect(formatAgo(now - 2 * 86_400_000, now)).toBe('2 hari lalu');
  });

  it('returns empty for invalid input', () => {
    expect(formatAgo(null, now)).toBe('');
  });
});
