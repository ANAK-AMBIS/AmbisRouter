import { writable } from 'svelte/store';
import { api } from './api';
import type { ModelPreset, ProviderPreset } from './types.generated';

/** Katalog dari server, supaya provider dan model baru tampil tanpa versi dashboard baru. */
export interface Catalog {
  presets: ProviderPreset[];
  /** Kuncinya alias provider, atau id untuk provider buatan sendiri. */
  models: Record<string, ModelPreset[]>;
  /** Kapan daftar model diambil langsung dari provider (milidetik), dengan kunci yang sama. */
  synced: Record<string, number>;
}

export const emptyCatalog: Catalog = { presets: [], models: {}, synced: {} };

export const catalog = writable<Catalog>(emptyCatalog);

export async function loadCatalog(): Promise<void> {
  catalog.set(await api.get('/catalog'));
}

export function presetOf({ presets }: Catalog, provider: string): ProviderPreset | undefined {
  return presets.find((p) => p.id === provider || p.alias === provider);
}

/** Provider yang ditampilkan 9router di halaman Add provider. */
export const visiblePresets = ({ presets }: Catalog): ProviderPreset[] => presets.filter((p) => !p.hidden);

function lookup<T>(of: Catalog, table: Record<string, T>, provider: string): T | undefined {
  return table[provider] ?? table[presetOf(of, provider)?.alias ?? ''];
}

export const modelsFor = (of: Catalog, provider: string): ModelPreset[] => lookup(of, of.models, provider) ?? [];

export const syncedAt = (of: Catalog, provider: string): number | undefined => lookup(of, of.synced, provider);
