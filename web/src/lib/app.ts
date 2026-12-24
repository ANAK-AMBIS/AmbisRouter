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
  providerData: {
    revision: number;
    source: string;
    /** `false` selama exe tidak punya kunci rilis. */
    supported: boolean;
    checkedAt: string | null;
    error: string | null;
  } | null;
  /** `null` kalau tidak didukung di sistem ini. */
  autostart: boolean | null;
}

export const app = writable<AppState | null>(null);

export async function loadApp(): Promise<void> {
  app.set(await api.get('/app').catch(() => null));
}

/** `2026122401` menjadi tanggalnya; dua angka terakhir hanya nomor urut. */
export function dataDate(revision: number): string {
  const text = String(revision);
  const date = new Date(`${text.slice(0, 4)}-${text.slice(4, 6)}-${text.slice(6, 8)}T00:00:00`);
  return date.toLocaleDateString('id-ID', { dateStyle: 'medium' });
}

export function fileSize(bytes: number): string {
  return `${(bytes / 1024 / 1024).toLocaleString('id-ID', { maximumFractionDigits: 1 })} MB`;
}
