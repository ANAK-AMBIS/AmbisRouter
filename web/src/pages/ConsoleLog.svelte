<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { api } from '../lib/api';
  import { ui } from '../lib/stores';

  let lines: string[] = $state([]);
  let errorsOnly = $state(false);
  let polling = $state(false);
  let timer: ReturnType<typeof setInterval> | undefined;

  const isError = (line: string): boolean => {
    const status = line.split('|').pop()?.trim();
    return /^\d+$/.test(status ?? '') && Number(status) >= 400;
  };

  async function refresh(): Promise<void> {
    try {
      const logs = await api.get('/usage/logs');
      lines = Array.isArray(logs) ? logs.map(String) : [];
    } catch (e) {
      ui.update((u) => ({ ...u, error: e instanceof Error ? e.message : String(e) }));
    }
  }

  function toggleAuto(): void {
    polling = !polling;
    if (polling) {
      void refresh();
      timer = setInterval(() => void refresh(), 2000);
    } else {
      if (timer) clearInterval(timer);
      timer = undefined;
    }
  }

  onMount(() => {
    void refresh();
    toggleAuto();
    return () => {
      if (timer) clearInterval(timer);
    };
  });

  onDestroy(() => {
    if (timer) clearInterval(timer);
  });
</script>

<div class="page-head">
  <div>
    <h2 class="page-title">Console Log</h2>
    <p class="page-sub">Log request gateway real-time. Status ≥ 400 = error.</p>
  </div>
  <div class="row-actions">
    <button class="btn btn-ghost" onclick={() => (errorsOnly = !errorsOnly)}>
      {errorsOnly ? 'Semua' : 'Error saja'}
    </button>
    <button class="btn" onclick={toggleAuto}>
      {polling ? 'Jeda' : 'Live'}
    </button>
  </div>
</div>

<div class="card console-card">
  <div class="section-head">
    <h3 class="section-title">Log</h3>
    <span class="muted">{lines.length} baris · auto-refresh 2 detik</span>
  </div>
  <div class="console">
    {#each lines as line, i (i)}
      {#if !errorsOnly || isError(line)}
        <div class="log-line" class:log-error={isError(line)}>{line}</div>
      {/if}
    {/each}
    {#if lines.length === 0}
      <div class="muted" style="padding:14px">Belum ada log.</div>
    {/if}
  </div>
</div>

<style>
  .console {
    max-height: 560px;
    overflow-y: auto;
    background: #0a0a0a;
    border: 1px solid var(--border);
    border-radius: 10px;
    padding: 8px 0;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 12px;
  }
  .log-line {
    padding: 4px 14px;
    white-space: pre-wrap;
    word-break: break-word;
    color: var(--muted);
    border-left: 2px solid transparent;
  }
  .log-line:hover { background: #141414; color: var(--text); }
  .log-error { color: #f0a0a0; border-left-color: #c05050; }
</style>
