/** Tema tampilan, disimpan di browser ini. Warnanya ada di app.css (blok [data-theme]). */
import { writable } from 'svelte/store';

export const themes = [
  { id: 'system', label: 'Ikuti sistem', hint: 'Gelap atau terang mengikuti Windows, macOS, atau Linux.', panes: ['sumi', 'washi'] },
  { id: 'sumi', label: 'Sumi', hint: 'Gelap, warna tinta arang.', panes: ['sumi'] },
  { id: 'washi', label: 'Washi', hint: 'Terang, warna kertas krem.', panes: ['washi'] },
];

const KEY = 'ambis-theme';

function stored(): string {
  try {
    const saved = localStorage.getItem(KEY);
    return themes.some((t) => t.id === saved) ? saved! : 'system';
  } catch {
    // Penyimpanan browser bisa dimatikan; temanya lalu mengikuti sistem.
    return 'system';
  }
}

export const theme = writable('system');

export function setTheme(id: string): void {
  if (id === 'system') delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = id;
  try {
    localStorage.setItem(KEY, id);
  } catch {
    // berlaku sampai halaman ditutup
  }
  theme.set(id);
}

export function startTheme(): void {
  setTheme(stored());
}
