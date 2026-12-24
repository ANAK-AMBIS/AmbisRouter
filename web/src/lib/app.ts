import { writable } from 'svelte/store';
import { api } from './api';

export interface AppState {
  update: {
    current: string;
    /** `false` kalau exe dibuat dari kode sumber. */
    supported: boolean;
    releases: string | null;
    latest: { version: string; notes: string; size: number } | null;
    checkedAt: string | null;
    error: string | null;
    installing: boolean;
  };
  autoUpdateCheck: boolean;
  /** `null` kalau tidak didukung di sistem ini. */
  autostart: boolean | null;
}

export const app = writable<AppState | null>(null);

export async function loadApp(): Promise<void> {
  app.set(await api.get('/app').catch(() => null));
}

export function fileSize(bytes: number): string {
  return `${(bytes / 1024 / 1024).toLocaleString('id-ID', { maximumFractionDigits: 1 })} MB`;
}
