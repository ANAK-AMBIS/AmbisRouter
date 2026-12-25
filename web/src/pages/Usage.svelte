<script lang="ts">
  import UsageGraph from '../components/UsageGraph.svelte';
  import { data, ui } from '../lib/stores';
  import { fmtCompact, fullTime, timeAgo } from '../lib/format';

  const PAGE = 20;

  const num = (v: unknown): number => {
    const n = Number(v);
    return Number.isFinite(n) ? n : 0;
  };
  const str = (v: unknown): string => (v == null ? '' : String(v));

  let selected = $state<string | null>(null);
  let limit = $state(PAGE);

  const events = $derived($data.usage ?? []);
  const total = $derived(events.length);
  const totals = $derived($data.usageTotals);

  // Graph selection ids: "p:<provider>" or "m:<provider>:<model>" ("sun" = all).
  const matchesSelection = (e: any): boolean => {
    if (!selected || selected === 'sun') return true;
    if (selected.startsWith('p:')) {
      const p = selected.slice(2);
      return p === 'Lainnya' ? true : str(e.provider) === p;
    }
    if (selected.startsWith('m:')) {
      const provider = str(e.provider);
      if (!selected.startsWith(`m:${provider}:`)) return false;
      const model = selected.slice(provider.length + 3);
      return model === 'Lainnya' || str(e.model) === model;
    }
    return true;
  };
  const filterLabel = $derived(
    !selected || selected === 'sun'
      ? ''
      : selected.startsWith('p:')
        ? selected.slice(2)
        : selected.slice(2).replace(':', ' / '),
  );

  // Numbers at the top follow the graph selection. Nothing picked = everything ever recorded, which
  // the server counts because `events` only holds the latest requests.
  const scoped = $derived(events.filter(matchesSelection));
  const stats = $derived.by(() => {
    if (!filterLabel) {
      return {
        requests: totals.totalRequests,
        errors: totals.totalErrors,
        errorRate: totals.totalRequests ? ((totals.totalErrors * 100) / totals.totalRequests).toFixed(1) : '0',
        latency: Math.round(totals.averageLatencyMs),
        tokens: totals.totalPromptTokens + totals.totalCompletionTokens,
      };
    }
    const n = scoped.length;
    const errors = scoped.filter((e) => num(e.status) >= 400).length;
    return {
      requests: n,
      errors,
      errorRate: n ? ((errors * 100) / n).toFixed(1) : '0',
      latency: n ? Math.round(scoped.reduce((s, e) => s + num(e.latency_ms), 0) / n) : 0,
      tokens: scoped.reduce((s, e) => s + num(e.prompt_tokens) + num(e.completion_tokens), 0),
    };
  });

  const query = $derived($ui.query.trim().toLowerCase());
  const rows = $derived(
    events
      .filter(
        (e) =>
          matchesSelection(e) &&
          (str(e.model).toLowerCase().includes(query) ||
            str(e.provider).toLowerCase().includes(query) ||
            str(e.connection_id).toLowerCase().includes(query)),
      )
      .sort((a, b) => num(b.ts_ms) - num(a.ts_ms)),
  );
  const shown = $derived(rows.slice(0, limit));

  $effect(() => {
    // Reset paging whenever the filter changes.
    void selected;
    void query;
    limit = PAGE;
  });
</script>

<div class="page-head">
  <div>
    <h2 class="page-title">Usage</h2>
    <p class="page-sub">Pemakaian di komputer ini. Grafik dan tabel memuat 1.000 request terbaru.</p>
  </div>
</div>

<div class="usage-stats">
  <div class="usage-stats-head">
    <strong>{filterLabel || 'AmbisRouter'}</strong>
    {#if filterLabel}
      <button class="filter-chip" type="button" onclick={() => (selected = null)} title="Kembali ke semua">✕</button>
    {:else}
      <span class="badge badge-count">semua traffic</span>
    {/if}
  </div>
  <div class="graph-detail-grid">
    <div class="graph-detail-item"><span>Request</span><b>{fmtCompact(stats.requests)}</b></div>
    <div class="graph-detail-item"><span>Error</span><b>{fmtCompact(stats.errors)} <small>({stats.errorRate}%)</small></b></div>
    <div class="graph-detail-item"><span>Avg latency</span><b>{fmtCompact(stats.latency)} ms</b></div>
    <div class="graph-detail-item"><span>Token</span><b>{fmtCompact(stats.tokens)}</b></div>
    {#if !filterLabel}
      <div class="graph-detail-item" title="Menurut harga API; akun langganan tidak ditagih segini">
        <span>Taksiran biaya</span><b>${totals.totalCost.toFixed(2)}</b>
      </div>
      <div class="graph-detail-item" title="Taksiran dari penghemat token">
        <span>Token dihemat</span><b>{fmtCompact(totals.totalSavedTokens)}</b>
      </div>
    {/if}
  </div>
</div>

<UsageGraph {events} bind:selected />

{#if total > 0}
  <div class="card table-card">
    <div class="section-head">
      <h3 class="section-title">Request terbaru</h3>
      {#if filterLabel}
        <button class="filter-chip" type="button" onclick={() => (selected = null)} title="Hapus filter">
          {filterLabel} ✕
        </button>
      {/if}
    </div>
    <div class="table-wrap">
      <table class="usage-table">
        <thead>
          <tr><th>Waktu</th><th>Model</th><th>Status</th><th>Latensi</th><th>Token</th></tr>
        </thead>
        <tbody>
          {#each shown as event, i (`${i}:${str(event.ts_ms)}:${str(event.model)}`)}
            {@const status = num(event.status)}
            {@const p = num(event.prompt_tokens)}
            {@const c = num(event.completion_tokens)}
            <tr>
              <td class="muted" title={fullTime(num(event.ts_ms))}>{timeAgo(num(event.ts_ms))}</td>
              <td>
                {str(event.model)}
                <span class="row-sub">{str(event.provider)}</span>
              </td>
              <td>
                <span class="status-dot" class:error={status >= 400} title={String(status)}></span>
                {#if status >= 400}<span class="status-code">{status}</span>{/if}
              </td>
              <td>{fmtCompact(num(event.latency_ms))} ms</td>
              <td title={`prompt ${p} · completion ${c}`}>{fmtCompact(p + c)}</td>
            </tr>
          {/each}
          {#if rows.length === 0}
            <tr><td colspan="5" class="muted">Tidak ada data.</td></tr>
          {/if}
        </tbody>
      </table>
    </div>
    {#if rows.length > limit}
      <button class="more-btn" type="button" onclick={() => (limit += PAGE)}>
        Tampilkan lebih banyak ({rows.length - limit} lagi)
      </button>
    {/if}
  </div>
{/if}
