import { derived, get, writable } from 'svelte/store';
import { api, onUnauthorized } from './api';
import { catalog, emptyCatalog, loadCatalog } from './catalog';
import type { ApiKey, Combo, Connection, Settings, UsageEvent } from './types.generated';

export interface SessionState {
  authenticated: boolean;
  requireLogin: boolean;
  hasPassword: boolean;
  checked: boolean;
}

export interface DataState {
  connections: Connection[];
  combos: Combo[];
  aliases: Record<string, string>;
  keys: ApiKey[];
  settings: Record<string, any>;
  /** Request terbaru saja; jumlah seluruhnya ada di `usageTotals`. */
  usage: UsageEvent[];
  usageTotals: UsageTotals;
}

export interface UsageTotals {
  totalRequests: number;
  totalErrors: number;
  averageLatencyMs: number;
  totalPromptTokens: number;
  totalCompletionTokens: number;
  totalSavedTokens: number;
  totalCost: number;
}

const noUsage: UsageTotals = {
  totalRequests: 0,
  totalErrors: 0,
  averageLatencyMs: 0,
  totalPromptTokens: 0,
  totalCompletionTokens: 0,
  totalSavedTokens: 0,
  totalCost: 0,
};

export interface UiState {
  activeTab: number;
  mediaOpen: boolean;
  mediaChild: number;
  query: string;
  loading: boolean;
  error: string;
}

export const session = writable<SessionState>({
  authenticated: false,
  requireLogin: false,
  hasPassword: false,
  checked: false,
});

export const data = writable<DataState>({
  connections: [],
  combos: [],
  aliases: {},
  keys: [],
  settings: {},
  usage: [],
  usageTotals: noUsage,
});

export const ui = writable<UiState>({
  activeTab: 0,
  mediaOpen: false,
  mediaChild: 0,
  query: '',
  loading: false,
  error: '',
});

export const filtering = derived([ui], ([$ui]) => $ui.query.trim().toLowerCase());

onUnauthorized(() => {
  session.update((s) => ({ ...s, authenticated: false }));
  ui.update((u) => ({ ...u, error: 'Sesi berakhir. Silakan login ulang.' }));
});

export async function checkAuth(): Promise<void> {
  try {
    const status = await api.get('/auth/status');
    session.set({
      authenticated: Boolean(status.authenticated),
      requireLogin: Boolean(status.requireLogin),
      hasPassword: Boolean(status.hasPassword),
      checked: true,
    });
  } catch {
    session.set({ authenticated: false, requireLogin: true, hasPassword: false, checked: true });
  }
}

export async function login(password: string): Promise<void> {
  ui.update((u) => ({ ...u, error: '' }));
  await api.post('/auth/login', { password });
  await checkAuth();
  await loadAll();
}

export async function logout(): Promise<void> {
  try {
    await api.post('/auth/logout', {});
  } finally {
    session.update((s) => ({ ...s, authenticated: false }));
  }
}

export async function loadAll(): Promise<void> {
  ui.update((u) => ({ ...u, loading: true, error: '' }));
  try {
    const [connections, combos, aliases, keys, settings, usage, usageTotals] = await Promise.all([
      api.get('/connections'),
      api.get('/combos'),
      api.get('/aliases'),
      api.get('/keys'),
      api.get('/settings'),
      api.get('/usage'),
      api.get('/usage/stats?period=all'),
      // Besar dan jarang berubah, jadi tidak ikut dimuat ulang setelah setiap perubahan.
      get(catalog) === emptyCatalog ? loadCatalog() : null,
    ]);
    data.set({
      connections: Array.isArray(connections) ? connections : [],
      combos: Array.isArray(combos) ? combos : [],
      aliases: aliases && typeof aliases === 'object' ? aliases : {},
      keys: Array.isArray(keys) ? keys : [],
      settings: settings && typeof settings === 'object' ? settings : {},
      usage: Array.isArray(usage) ? usage : [],
      usageTotals: { ...noUsage, ...usageTotals },
    });
  } catch (e) {
    ui.update((u) => ({ ...u, error: e instanceof Error ? e.message : String(e) }));
  } finally {
    ui.update((u) => ({ ...u, loading: false }));
  }
}

export async function mutate(
  method: 'post' | 'put' | 'patch' | 'del',
  path: string,
  body: unknown = {},
): Promise<any> {
  ui.update((u) => ({ ...u, error: '' }));
  try {
    const result = await api[method](path, body);
    await loadAll();
    return result;
  } catch (e) {
    const message = e instanceof Error ? e.message : String(e);
    ui.update((u) => ({ ...u, error: message }));
    throw e;
  }
}

export function currentSettings(): Record<string, any> {
  return get(data).settings;
}

export async function saveSettings(patch: Record<string, any>): Promise<void> {
  const merged = { ...currentSettings(), ...patch };
  await mutate('put', '/settings', merged);
}
