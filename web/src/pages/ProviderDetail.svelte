<script lang="ts">
  import { onDestroy } from 'svelte';
  import DataTable from '../components/DataTable.svelte';
  import { api } from '../lib/api';
  import { modelsFor, visiblePresets } from '../lib/catalog.generated';
  import { data, loadAll, mutate, saveSettings } from '../lib/stores';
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

  // Provider yang punya flow OAuth "browser state polling" di backend
  // (src/oauth/codebuddy.rs): CodeBuddy CN/intl dan WorkBuddy.
  const oauthIds = ['workbuddy', 'codebuddy-intl', 'codebuddy-cn'];
  // Halaman ini bisa dibuka lewat id (`codebuddy-intl`) atau alias (`cbai`);
  // backend menerima keduanya, jadi kirim apa adanya asal dikenali.
  const oauthKey = $derived(
    [providerId, String(preset?.id ?? ''), String(preset?.alias ?? '')].find((id) =>
      oauthIds.includes(id),
    ) ?? null,
  );
  const supportsOAuth = $derived(oauthKey !== null);

  let oauthState = $state<'idle' | 'waiting' | 'done' | 'error'>('idle');
  let oauthMessage = $state('');
  let oauthUrl = $state('');
  let pollTimer: ReturnType<typeof setTimeout> | undefined;

  async function startOAuth() {
    if (!oauthKey) return;
    oauthState = 'waiting';
    oauthMessage = 'Meminta kode login…';
    oauthUrl = '';
    try {
      const res = await api.get(`/oauth/${oauthKey}/device-code`);
      const state = asString(res?.state ?? res?.device_code);
      oauthUrl = asString(res?.authUrl ?? res?.verification_uri);
      if (!state || !oauthUrl) throw new Error('respons OAuth tidak lengkap');
      // Buka tab login; user menyelesaikan login di sana.
      window.open(oauthUrl, '_blank', 'noopener');
      oauthMessage = 'Menunggu login di browser…';
      schedulePoll(oauthKey, state, 0);
    } catch (e) {
      oauthState = 'error';
      oauthMessage = e instanceof Error ? e.message : 'Gagal memulai OAuth';
    }
  }

  function schedulePoll(key: string, state: string, attempt: number) {
    if (pollTimer) clearTimeout(pollTimer);
    // ~5s per percobaan, dibatasi 5 menit supaya tidak menggantung selamanya.
    if (attempt > 60) {
      oauthState = 'error';
      oauthMessage = 'Waktu habis. Coba lagi.';
      return;
    }
    pollTimer = setTimeout(async () => {
      try {
        const res = await api.post(`/oauth/${key}/poll`, { deviceCode: state });
        if (res?.success) {
          oauthState = 'done';
          oauthMessage = 'Berhasil! Koneksi tersimpan.';
          await loadAll();
          return;
        }
        if (res?.fatal) {
          oauthState = 'error';
          oauthMessage = asString(res?.error) || 'Login ditolak.';
          return;
        }
        schedulePoll(key, state, attempt + 1);
      } catch {
        schedulePoll(key, state, attempt + 1);
      }
    }, 5000);
  }

  // Hanya dijalankan saat komponen dilepas. `$effect` tidak dipakai di sini:
  // ia re-run setiap state berubah (mis. oauthMessage), dan cleanup-nya akan
  // membatalkan timer polling yang baru saja dijadwalkan.
  onDestroy(() => {
    if (pollTimer) clearTimeout(pollTimer);
  });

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

  {#if supportsOAuth}
    <section class="card section-card detail-card">
      <div class="section-head">
        <div>
          <h3 class="section-title">Login OAuth</h3>
          <p class="section-sub">
            Buka halaman login {displayName} di browser, lalu koneksi tersimpan otomatis.
          </p>
        </div>
        <button class="btn btn-primary" onclick={startOAuth} disabled={oauthState === 'waiting'}>
          {oauthState === 'waiting' ? 'Menunggu…' : 'Login dengan OAuth'}
        </button>
      </div>
      {#if oauthMessage}
        <p class="section-sub" class:oauth-error={oauthState === 'error'}>
          {oauthMessage}
          {#if oauthState === 'waiting' && oauthUrl}
            · <a href={oauthUrl} target="_blank" rel="noopener">buka ulang halaman login</a>
          {/if}
        </p>
      {/if}
    </section>
  {/if}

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
