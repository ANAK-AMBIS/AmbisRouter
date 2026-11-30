<script lang="ts">
  import StatCard from '../components/StatCard.svelte';
  import UsageGraph from '../components/UsageGraph.svelte';
  import { data, ui } from '../lib/stores';

  const num = (v: unknown): number => {
    const n = Number(v);
    return Number.isFinite(n) ? n : 0;
  };
  const str = (v: unknown): string => (v == null ? '' : String(v));

  const events = $derived($data.usage ?? []);
  const total = $derived(events.length);
  const errorRate = $derived(
    total ? ((events.filter((e) => num(e.status) >= 400).length * 100) / total).toFixed(1) : '0.0',
  );
  const avgLatency = $derived(
    total ? Math.round(events.reduce((sum, e) => sum + num(e.latency_ms), 0) / total) : 0,
  );
  const tokens = $derived(
    events.reduce((sum, e) => sum + num(e.prompt_tokens) + num(e.completion_tokens), 0),
  );

  const query = $derived($ui.query.trim().toLowerCase());
  const rows = $derived(
    events.filter(
      (e) => str(e.model).toLowerCase().includes(query) || str(e.provider).toLowerCase().includes(query),
    ),
  );
</script>

<div class="page-head">
  <div>
    <h2 class="page-title">Usage</h2>
    <p class="page-sub">Statistik request dari log lokal.</p>
  </div>
</div>

<div class="stats-grid">
  <StatCard label="Total request" value={String(total)} foot="semua periode" />
  <StatCard label="Error rate" value={`${errorRate}%`} foot="status ≥ 400" />
  <StatCard label="Avg latency" value={`${avgLatency} ms`} foot="rata-rata per request" />
  <StatCard label="Tokens" value={String(tokens)} foot="prompt + completion" />
</div>

<UsageGraph {events} />

<div class="card table-card">
  <div class="section-head">
    <h3 class="section-title">Detail request</h3>
    <span class="muted">log terbaru</span>
  </div>
  <div class="table-wrap">
    <table>
      <thead>
        <tr>
          <th>Waktu</th><th>Model</th><th>Provider</th><th>Status</th>
          <th>Latensi</th><th>Prompt</th><th>Completion</th>
        </tr>
      </thead>
      <tbody>
        {#each rows as event, i (`${i}:${str(event.ts_ms)}:${str(event.model)}`)}
          <tr>
            <td class="mono">{str(event.ts_ms)}</td>
            <td>{str(event.model)}</td>
            <td>{str(event.provider)}</td>
            <td>
              <span class={num(event.status) >= 400 ? 'badge badge-error' : 'badge badge-live'}>
                {str(event.status)}
              </span>
            </td>
            <td>{str(event.latency_ms)}</td>
            <td>{str(event.prompt_tokens)}</td>
            <td>{str(event.completion_tokens)}</td>
          </tr>
        {/each}
        {#if rows.length === 0}
          <tr><td colspan="7" class="muted">Tidak ada data.</td></tr>
        {/if}
      </tbody>
    </table>
  </div>
</div>
