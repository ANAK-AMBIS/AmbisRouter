<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { api } from '../lib/api';
  import { filtering, ui } from '../lib/stores';

  interface Line {
    id: number;
    ts: number;
    level: string;
    text: string;
  }
  const KEEP = 1000;

  let lines = $state.raw<Line[]>([]);
  let problemsOnly = $state(false);
  let live = $state(false);
  let paused = $state(false);
  let box = $state<HTMLElement>();
  let waiting: Line[] = [];

  const shown = $derived(
    lines.filter(
      (line) =>
        (!problemsOnly || line.level === 'WARN' || line.level === 'ERROR') &&
        (!$filtering || line.text.toLowerCase().includes($filtering)),
    ),
  );
  const time = (ts: number) => new Date(ts).toLocaleTimeString('id-ID', { hour12: false });

  /** Digabung per frame: banyak baris sekaligus tidak menggambar halaman berkali-kali. */
  async function flush() {
    if (paused || !waiting.length) return;
    const stick = !box || box.scrollHeight - box.scrollTop - box.clientHeight < 40;
    const last = lines.at(-1)?.id ?? 0;
    // Setelah tersambung ulang server mengirim baris tersimpan lagi; server yang baru mulai dari 1.
    const fresh = waiting[0].id === 1 && last > 1 ? waiting : waiting.filter((line) => line.id > last);
    lines = [...(fresh === waiting ? [] : lines), ...fresh].slice(-KEEP);
    waiting = [];
    await tick();
    if (stick && box) box.scrollTop = box.scrollHeight;
  }

  onMount(() => {
    const source = new EventSource('/api/logs/stream');
    source.onopen = () => (live = true);
    source.onerror = () => (live = false);
    source.onmessage = (event) => {
      waiting.push(JSON.parse(event.data));
      if (waiting.length > KEEP) waiting.shift();
    };
    const timer = setInterval(() => void flush(), 200);
    return () => {
      clearInterval(timer);
      source.close();
    };
  });

  async function clear() {
    try {
      await api.del('/logs');
      waiting = [];
      lines = [];
    } catch (e) {
      ui.update((u) => ({ ...u, error: e instanceof Error ? e.message : String(e) }));
    }
  }
</script>

<div class="page-head">
  <div>
    <h2 class="page-title">Console Log</h2>
    <p class="page-sub">Yang sedang dikerjakan router, langsung. Isi percakapan tidak ikut dicatat.</p>
  </div>
  <div class="row-actions">
    <button class="btn btn-ghost" aria-pressed={problemsOnly} onclick={() => (problemsOnly = !problemsOnly)}>
      {problemsOnly ? 'Tampilkan semua' : 'Masalah saja'}
    </button>
    <button class="btn btn-ghost" onclick={() => (paused = !paused)}>{paused ? 'Lanjutkan' : 'Jeda'}</button>
    <button class="btn" onclick={clear}>Bersihkan</button>
  </div>
</div>

<div class="card">
  <div class="section-head">
    <h3 class="section-title">Log</h3>
    <span class="badge {live && !paused ? 'badge-live' : ''}">
      {paused ? 'Dijeda' : live ? 'Langsung' : 'Menyambung…'}
    </span>
  </div>
  <div class="console" bind:this={box}>
    {#each shown as line (line.id)}
      <div class="log-line" class:warn={line.level === 'WARN'} class:bad={line.level === 'ERROR'}>
        <span class="log-time">{time(line.ts)}</span> {line.text}
      </div>
    {/each}
    {#if !shown.length}<div class="muted" style="padding:14px">Belum ada log.</div>{/if}
  </div>
</div>

<style>
  .console {
    height: calc(100vh - 300px);
    min-height: 280px;
    overflow-y: auto;
    background: var(--inset);
    border: 1px solid var(--border);
    border-radius: 10px;
    padding: 8px 0;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
  }
  .log-line {
    padding: 3px 14px;
    white-space: pre-wrap;
    word-break: break-word;
    border-left: 2px solid transparent;
  }
  .log-line:hover { background: var(--surface-2); }
  .log-time { color: var(--text-muted); }
  .warn { color: var(--warning); border-left-color: var(--warning); }
  .bad { color: var(--danger); border-left-color: var(--danger); }
</style>
