import { describe, expect, it } from 'vitest';
import { maskKey, segment } from './utils';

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
