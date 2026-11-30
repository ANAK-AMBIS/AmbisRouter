<script lang="ts">
  import DataTable from '../components/DataTable.svelte';
  import { modelsFor, visiblePresets } from '../lib/catalog.generated';
  import { data, mutate, saveSettings } from '../lib/stores';
  import { asString, maskKey, segment } from '../lib/utils';

  let { providerId, onback }: { providerId: string; onback: () => void } = $props();

  const preset = $derived(visiblePresets().find((p) => p.id === providerId || p.alias === providerId));
  const displayName = $derived(preset?.name ?? providerId);
  const logo = $derived(`/providers/${providerId}.png`);
  const useLogo = $derived(providerId !== 'runcrate' && providerId !== 'nace');
  const rows = $derived($data.connections.filter((c) => c.provider === providerId));
  const models = $derived(modelsFor(providerId));
  const roundRobin = $derived(asString($data.settings?.comboStrategy) === 'round_robin');
  const sticky = $derived(Number($data.settings?.comboStickyRoundRobinLimit ?? 1) || 1);

  const columns = [
    { key: 'name', label: 'Nama', format: (c: any) => asString(c.name) || displayName },
    { key: 'apiKey', label: 'API Key', mono: true, format: (c: any) => maskKey(asString(c.data?.apiKey)) },
    { key: 'baseUrl', label: 'Base URL', mono: true, format: (c: any) => asString(c.data?.baseUrl) || '—' },
    { key: 'status', label: 'Status', format: (c: any) => (c.is_active ? 'Aktif' : 'Nonaktif') },
  ];

  async function toggle(c: any) {
    try {
      await mutate('patch', `/connections/${segment(c.id)}`, { isActive: !c.is_active });
    } catch {
      // mutate already sets ui.error
    }
  }

  async function remove(c: any) {
    try {
      await mutate('del', `/connections/${segment(c.id)}`, {});
    } catch {
      // mutate already sets ui.error
    }
  }

  async function setStrategy(event: Event) {
    const checked = (event.currentTarget as HTMLInputElement).checked;
    try {
      await saveSettings({ comboStrategy: checked ? 'round_robin' : '' });
    } catch {
      // mutate inside saveSettings already sets ui.error
    }
  }

  async function setSticky(event: Event) {
    const n = Math.max(1, Number((event.currentTarget as HTMLInputElement).value) || 1);
    try {
      await saveSettings({ comboStickyRoundRobinLimit: n });
    } catch {
      // mutate inside saveSettings already sets ui.error
    }
  }
</script>

<div class="page">
  <section class="card section-card detail-card">
    <button class="btn btn-ghost" onclick={onback}>← Back to Providers</button>
    <div class="detail-hero">
      {#if useLogo}
        <img class="detail-logo" src={logo} alt={displayName} />
      {:else}
        <div class="detail-logo detail-initial">{providerId.slice(0, 2).toUpperCase()}</div>
      {/if}
      <div>
        <h3 class="section-title">{displayName}</h3>
        <p class="section-sub">{providerId} · {preset?.category ?? '—'}</p>
      </div>
    </div>
  </section>

  <section class="card section-card detail-card">
    <div class="section-head">
      <div>
        <h3 class="section-title">Connections</h3>
        <p class="section-sub">Kredensial tersimpan untuk provider ini.</p>
      </div>
    </div>
    <DataTable columns={columns} rows={rows} empty="Belum ada koneksi untuk provider ini.">
      {#snippet actions(c)}
        <button class="btn btn-small btn-ghost" onclick={() => toggle(c)}>Toggle</button>
        <button class="btn btn-small btn-danger" onclick={() => remove(c)}>Hapus</button>
      {/snippet}
    </DataTable>
  </section>

  <section class="card section-card detail-card">
    <div class="section-head"><h3 class="section-title">Round Robin</h3></div>
    <div class="form-grid">
      <label class="field checkbox-row">
        <input type="checkbox" checked={roundRobin} onchange={setStrategy} />
        <span>Aktifkan round robin untuk provider ini</span>
      </label>
      <label class="field">
        <span>Sticky:</span>
        <input type="number" min="1" value={sticky} onchange={setSticky} />
      </label>
    </div>
  </section>

  <section class="card section-card detail-card">
    <div class="section-head">
      <div>
        <h3 class="section-title">Available Models</h3>
        <p class="section-sub">{models.length} model dari katalog 9router.</p>
      </div>
    </div>
    {#if models.length === 0}
      <div class="empty-state">
        <div class="empty-shape"></div>
        <p>Tidak ada model statis untuk provider ini.</p>
      </div>
    {:else}
      <div class="model-grid">
        {#each models as m (m.id)}
          <div class="model-card">
            <div class="model-name">{m.name}</div>
            <div class="model-id mono">{m.id}</div>
            {#if m.kind}<span class="badge badge-count">{m.kind}</span>{/if}
          </div>
        {/each}
      </div>
    {/if}
  </section>
</div>
