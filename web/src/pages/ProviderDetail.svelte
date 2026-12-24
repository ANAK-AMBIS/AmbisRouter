<script lang="ts">
  import { onDestroy } from 'svelte';
  import DataTable from '../components/DataTable.svelte';
  import { api } from '../lib/api';
  import { modelsFor, visiblePresets } from '../lib/catalog.generated';
  import { accountStatus, accountStrategy } from '../lib/router';
  import { data, loadAll, mutate, saveSettings } from '../lib/stores';
  import { asString, maskKey, segment } from '../lib/utils';

  let { providerId, onback }: { providerId: string; onback: () => void } = $props();

  const preset = $derived(visiblePresets().find((p) => p.id === providerId || p.alias === providerId));
  const displayName = $derived(preset?.name ?? providerId);
  const logo = $derived(`/providers/${providerId}.png`);
  const useLogo = $derived(providerId !== 'runcrate' && providerId !== 'nace');
  const rows = $derived($data.connections.filter((c) => c.provider === providerId));
  const models = $derived(modelsFor(providerId));
  // Server mengenali provider lewat id-nya, bukan alias halaman ini.
  const strategyKey = $derived(preset?.id ?? providerId);
  const strategy = $derived(accountStrategy($data.settings ?? {}, strategyKey));

  // Login yang selesai dengan bertanya berkala ke server
  // (src/oauth/codebuddy.rs dan src/oauth/login.rs).
  const oauthIds = ['workbuddy', 'codebuddy-intl', 'codebuddy-cn', 'github', 'gemini-cli'];
  const quotaIds = ['claude', 'codex', 'github', 'kiro', 'gemini-cli', 'codebuddy-cn', 'glm', 'glm-cn'];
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
  let oauthCode = $state('');
  let pollTimer: ReturnType<typeof setTimeout> | undefined;

  async function startOAuth() {
    if (!oauthKey) return;
    oauthState = 'waiting';
    oauthMessage = 'Meminta kode login…';
    oauthUrl = '';
    oauthCode = '';
    try {
      const res = await api.get(`/oauth/${oauthKey}/device-code`);
      const state = asString(res?.state ?? res?.device_code);
      oauthUrl = asString(res?.authUrl ?? res?.verification_uri);
      if (!state || !oauthUrl) throw new Error('respons OAuth tidak lengkap');
      oauthCode = asString(res?.user_code);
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
    // ~5s per percobaan, dibatasi 10 menit supaya tidak menggantung selamanya.
    if (attempt > 120) {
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
    { key: 'status', label: 'Status', format: accountStatus },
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

  async function saveStrategy(patch: Record<string, unknown>) {
    const all = $data.settings?.providerStrategies ?? {};
    try {
      await saveSettings({ providerStrategies: { ...all, [strategyKey]: { ...all[strategyKey], ...patch } } });
    } catch {
      // mutate inside saveSettings already sets ui.error
    }
  }

  const setStrategy = (event: Event) =>
    saveStrategy({
      fallbackStrategy: (event.currentTarget as HTMLInputElement).checked ? 'round-robin' : 'fill-first',
    });

  const setSticky = (event: Event) =>
    saveStrategy({
      stickyRoundRobinLimit: Math.max(1, Number((event.currentTarget as HTMLInputElement).value) || 1),
    });

  interface Quota {
    used: number;
    total: number;
    remaining: number;
    resetAt: string | null;
    unlimited: boolean;
  }
  let quotaName = $state('');
  let quota = $state<{ plan?: string; message?: string; quotas: Record<string, Quota> } | null>(null);
  const amount = (n: number) => String(Math.round(n * 100) / 100);

  async function checkQuota(c: any) {
    quotaName = asString(c.name) || asString(c.email) || displayName;
    quota = { message: 'Bertanya ke provider…', quotas: {} };
    try {
      quota = await api.get(`/usage/${segment(c.id)}`);
    } catch (e) {
      quota = { message: e instanceof Error ? e.message : 'Kuota gagal diperiksa.', quotas: {} };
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
        {#if quotaIds.includes(strategyKey)}
          <button class="btn btn-small btn-ghost" onclick={() => checkQuota(c)}>Kuota</button>
        {/if}
        <button class="btn btn-small btn-ghost" onclick={() => toggle(c)}>
          {c.is_active ? 'Matikan' : 'Aktifkan'}
        </button>
        <button class="btn btn-small btn-danger" onclick={() => remove(c)}>Hapus</button>
      {/snippet}
    </DataTable>
    {#if quota}
      <p class="section-sub">
        <strong>Kuota {quotaName}</strong>{quota.plan ? ` · ${quota.plan}` : ''}{quota.message ? ` · ${quota.message}` : ''}
      </p>
      {#if Object.keys(quota.quotas).length}
        <DataTable
          columns={[
            { key: 'name', label: 'Kuota' },
            { key: 'used', label: 'Terpakai' },
            { key: 'remaining', label: 'Sisa' },
            { key: 'reset', label: 'Terisi lagi' },
          ]}
          rows={Object.entries(quota.quotas).map(([name, q]) => ({
            id: name,
            name,
            used: q.unlimited ? '–' : `${amount(q.used)} / ${amount(q.total)}`,
            remaining: q.unlimited ? 'tanpa batas' : amount(q.remaining),
            reset: q.resetAt ? new Date(q.resetAt).toLocaleString('id-ID') : '–',
          }))}
        />
      {/if}
    {/if}
  </section>

  <section class="card section-card detail-card">
    <div class="section-head"><h3 class="section-title">Round Robin</h3></div>
    <div class="form-grid">
      <label class="field checkbox-row">
        <input type="checkbox" checked={strategy.roundRobin} onchange={setStrategy} />
        <span>Gilir akun provider ini. Kalau mati, akun pertama dipakai sampai gagal.</span>
      </label>
      <label class="field">
        <span>Request per akun sebelum berganti</span>
        <input type="number" min="1" value={strategy.sticky} onchange={setSticky} />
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
            Provider bisa membatasi akun langganan yang dipakai lewat router; periksa ketentuannya dulu.
          </p>
        </div>
        <button class="btn btn-primary" onclick={startOAuth} disabled={oauthState === 'waiting'}>
          {oauthState === 'waiting' ? 'Menunggu…' : 'Login dengan OAuth'}
        </button>
      </div>
      {#if oauthMessage}
        <p class="section-sub" class:oauth-error={oauthState === 'error'}>
          {oauthMessage}
          {#if oauthState === 'waiting' && oauthCode}
            Masukkan kode <strong class="mono">{oauthCode}</strong> di halaman itu.
          {/if}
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
