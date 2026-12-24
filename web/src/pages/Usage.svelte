<script lang="ts">
  import StatCard from '../components/StatCard.svelte';
  import UsageGraph from '../components/UsageGraph.svelte';
  import { data, ui } from '../lib/stores';
  import { formatAgo, formatTs } from '../lib/utils';

  type SortKey = 'ts_ms' | 'model' | 'provider' | 'status' | 'latency_ms';
  type SortDir = 'asc' | 'desc';

  const num = (v: unknown): number => {
    const n = Number(v);
    return Number.isFinite(n) ? n : 0;
  };
  const str = (v: unknown): string => (v == null ? '' : String(v));

  let sortKey = $state<SortKey>('ts_ms');
  let sortDir = $state<SortDir>('desc');
  let statusFilter = $state<'all' | 'ok' | 'error'>('all');

  const events = $derived($data.usage ?? []);
  const totals = $derived($data.usageTotals);
  const total = $derived(totals.totalRequests);
  const errorCount = $derived(totals.totalErrors);
  const errorRate = $derived(total ? ((errorCount * 100) / total).toFixed(1) : '0.0');
  const avgLatency = $derived(Math.round(totals.averageLatencyMs));
  const tokens = $derived(totals.totalPromptTokens + totals.totalCompletionTokens);

  const query = $derived($ui.query.trim().toLowerCase());

  function toggleSort(key: SortKey): void {
    if (sortKey === key) {
      sortDir = sortDir === 'asc' ? 'desc' : 'asc';
    } else {
      sortKey = key;
      sortDir = key === 'ts_ms' ? 'desc' : 'asc';
    }
  }

  function arrow(key: SortKey): string {
    if (sortKey !== key) return '';
    return sortDir === 'asc' ? ' ▲' : ' ▼';
  }

  const rows = $derived.by(() => {
    const filtered = events.filter((e) => {
      const matchesQuery =
        str(e.model).toLowerCase().includes(query) ||
        str(e.provider).toLowerCase().includes(query) ||
        str(e.connection_id).toLowerCase().includes(query);
      if (!matchesQuery) return false;
      const isErr = num(e.status) >= 400;
      if (statusFilter === 'ok') return !isErr;
      if (statusFilter === 'error') return isErr;
      return true;
    });
    const dir = sortDir === 'asc' ? 1 : -1;
    return [...filtered].sort((a, b) => {
      if (sortKey === 'model' || sortKey === 'provider') {
        return str(a[sortKey]).localeCompare(str(b[sortKey])) * dir;
      }
      return (num(a[sortKey]) - num(b[sortKey])) * dir;
    });
  });

  function statusClass(status: unknown): string {
    const s = num(status);
    if (s >= 500) return 'badge badge-err-strong';
    if (s >= 400) return 'badge badge-error';
    if (s >= 200 && s < 300) return 'badge badge-live';
    return 'badge badge-off';
  }
</script>

<div class="page-head">
  <div>
    <h2 class="page-title">Usage</h2>
    <p class="page-sub">Statistik request di komputer ini. Tabel dan grafik memuat 1.000 request terbaru.</p>
  </div>
</div>

<div class="stats-grid">
  <StatCard label="Total request" value={String(total)} foot="semua periode" />
  <StatCard label="Error" value={`${errorCount}`} foot={`${errorRate}% · status ≥ 400`} />
  <StatCard label="Avg latency" value={`${avgLatency} ms`} foot="rata-rata per request" />
  <StatCard label="Tokens" value={String(tokens)} foot="prompt + completion" />
  <StatCard label="Taksiran biaya" value={`$${totals.totalCost.toFixed(2)}`} foot="menurut harga API; akun langganan tidak ditagih segini" />
  <StatCard label="Token dihemat" value={String(totals.totalSavedTokens)} foot="taksiran dari penghemat token" />
</div>

<UsageGraph {events} />

<div class="card table-card">
  <div class="section-head">
    <h3 class="section-title">Detail request</h3>
    <div class="row-actions">
      <button
        class="btn btn-small"
        class:btn-primary={statusFilter === 'all'}
        onclick={() => (statusFilter = 'all')}
      >
        Semua
      </button>
      <button
        class="btn btn-small"
        class:btn-primary={statusFilter === 'ok'}
        onclick={() => (statusFilter = 'ok')}
      >
        OK
      </button>
      <button
        class="btn btn-small"
        class:btn-primary={statusFilter === 'error'}
        onclick={() => (statusFilter = 'error')}
      >
        Error
      </button>
      <span class="muted">{rows.length} baris</span>
    </div>
  </div>
  <div class="table-wrap">
    <table>
      <thead>
        <tr>
          <th class="sortable" onclick={() => toggleSort('ts_ms')}>Waktu{arrow('ts_ms')}</th>
          <th class="sortable" onclick={() => toggleSort('model')}>Model{arrow('model')}</th>
          <th class="sortable" onclick={() => toggleSort('provider')}>Provider{arrow('provider')}</th>
          <th class="sortable" onclick={() => toggleSort('status')}>Status{arrow('status')}</th>
          <th class="sortable" onclick={() => toggleSort('latency_ms')}>Latensi{arrow('latency_ms')}</th>
          <th>Prompt</th><th>Completion</th>
        </tr>
      </thead>
      <tbody>
        {#each rows as event, i (`${i}:${str(event.ts_ms)}:${str(event.model)}`)}
          <tr>
            <td class="mono" title={`${str(event.ts_ms)} ms`}>
              {formatTs(event.ts_ms)}
              <span class="muted"> · {formatAgo(event.ts_ms)}</span>
            </td>
            <td>{str(event.model)}</td>
            <td>{str(event.provider)}</td>
            <td><span class={statusClass(event.status)}>{str(event.status)}</span></td>
            <td>{str(event.latency_ms)} ms</td>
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

<style>
  .sortable { cursor: pointer; user-select: none; }
  .sortable:hover { color: var(--text); }
  .badge-err-strong {
    color: var(--danger);
    border-color: var(--danger);
    background: color-mix(in srgb, var(--danger) 12%, transparent);
  }
</style>
