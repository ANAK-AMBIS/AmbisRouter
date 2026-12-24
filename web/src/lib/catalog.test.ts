import { describe, expect, it } from 'vitest';
import { modelsFor, presetOf, syncedAt, visiblePresets, type Catalog } from './catalog';
import type { ProviderPreset } from './types.generated';

const preset = (id: string, alias: string, hidden = false) => ({ id, alias, hidden }) as ProviderPreset;
const catalog: Catalog = {
  presets: [preset('deepseek', 'ds'), preset('lama', 'lm', true)],
  models: { ds: [{ id: 'chat', name: 'Chat', kind: '' }] },
  synced: { ds: 5 },
};

describe('catalog', () => {
  it('finds a provider by id and by alias', () => {
    expect(presetOf(catalog, 'ds')?.id).toBe('deepseek');
    expect(modelsFor(catalog, 'deepseek')).toEqual(modelsFor(catalog, 'ds'));
    expect(syncedAt(catalog, 'deepseek')).toBe(5);
  });

  it('answers for providers it does not know', () => {
    expect(modelsFor(catalog, 'tidak-ada')).toEqual([]);
    expect(syncedAt(catalog, 'lama')).toBeUndefined();
  });

  it('leaves hidden providers out', () => {
    expect(visiblePresets(catalog).map((p) => p.id)).toEqual(['deepseek']);
  });
});
