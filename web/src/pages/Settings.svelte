<script lang="ts">
  import { api } from '../lib/api';
  import { data, mutate, saveSettings, ui } from '../lib/stores';
  import { comboStrategies, comboStrategy as defaultStrategy } from '../lib/router';
  import { setTheme, theme, themes } from '../lib/theme';
  import AppCard from '../components/AppCard.svelte';

  let comboStrategy = $state('fallback');
  let comboStickyRoundRobinLimit = $state<number | undefined>(0);
  let saved = $state({ comboStrategy: 'fallback', limit: 0 });

  let notice = $state('');
  let error = $state('');
  let busy = $state<'' | 'gateway' | 'import'>('');

  // Stored settings arrive after mount; mirror them into the form whenever they change.
  $effect(() => {
    const settings = $data.settings;
    comboStrategy = defaultStrategy(settings, '');
    comboStickyRoundRobinLimit = Number(settings.comboStickyRoundRobinLimit ?? 0);
    saved = { comboStrategy, limit: Number(comboStickyRoundRobinLimit ?? 0) };
  });

  const dirty = $derived(
    comboStrategy !== saved.comboStrategy || Number(comboStickyRoundRobinLimit ?? 0) !== saved.limit,
  );

  function reset() {
    notice = '';
    error = '';
  }
  function fail(cause: unknown) {
    error = cause instanceof Error ? cause.message : String(cause);
  }

  async function saveGateway(event: SubmitEvent) {
    event.preventDefault();
    reset();
    busy = 'gateway';
    try {
      await saveSettings({
        comboStrategy,
        comboStickyRoundRobinLimit: Number(comboStickyRoundRobinLimit ?? 0),
      });
      notice = 'Pengaturan tersimpan.';
    } catch (cause) {
      fail(cause);
    } finally {
      busy = '';
    }
  }

  interface ImportItem {
    added: number;
    different: number;
    same: number;
    names: string[];
  }
  interface ImportReport {
    found?: boolean;
    path?: string;
    items: Record<string, ImportItem>;
    usage: { added: number; same: number };
    backup?: string | null;
  }

  const importLabels: Record<string, string> = {
    connections: 'Koneksi provider',
    nodes: 'Provider kustom',
    combos: 'Combo',
    apiKeys: 'API key',
    aliases: 'Alias model',
    customModels: 'Model kustom',
    disabledModels: 'Model dimatikan',
    proxyPools: 'Proxy pool',
    pricing: 'Harga',
    settings: 'Pengaturan',
  };

  let preview = $state<ImportReport | null>(null);
  let overwrite = $state(false);
  const importing = $derived(busy === 'import');

  const importRows = $derived(
    Object.entries(importLabels)
      .map(([key, label]) => ({ label, item: preview?.items[key] }))
      .filter((row) => row.item && row.item.added + row.item.different + row.item.same > 0),
  );
  const differentNames = $derived(
    Object.values(preview?.items ?? {}).flatMap((item) => item.names),
  );
  const hasWork = $derived(
    Boolean(preview) &&
      (preview!.usage.added > 0 ||
        importRows.some((row) => row.item!.added > 0) ||
        (overwrite && differentNames.length > 0)),
  );

  async function previewImport() {
    reset();
    busy = 'import';
    preview = null;
    overwrite = false;
    try {
      const report = await api.get('/import/9router');
      if (report.found) preview = report;
      else notice = 'Data 9router tidak ditemukan di komputer ini.';
    } catch (cause) {
      fail(cause);
    } finally {
      busy = '';
    }
  }

  async function runImport() {
    reset();
    busy = 'import';
    try {
      const report: ImportReport = await mutate('post', '/import/9router', { overwrite });
      const items = Object.values(report.items);
      const added = items.reduce((sum, item) => sum + item.added, 0);
      const replaced = overwrite ? items.reduce((sum, item) => sum + item.different, 0) : 0;
      notice =
        `Impor selesai: ${added} data ditambahkan, ${replaced} diganti, ` +
        `${report.usage.added} riwayat pemakaian.` +
        (report.backup ? ` Cadangan sebelum impor: ${report.backup}` : '');
      preview = null;
    } catch (cause) {
      fail(cause);
    } finally {
      busy = '';
    }
  }
</script>

<div class="settings-page">
  <div class="page-head">
    <div>
      <h2 class="page-title">Settings</h2>
      <p class="page-sub">
        Routing, tampilan, pembaruan, dan migrasi. Password dan API key ada di
        <button class="link-btn" type="button" onclick={() => ui.update((u) => ({ ...u, activeTab: 14 }))}>Keamanan</button>.
      </p>
    </div>
  </div>

  {#if notice}<p class="settings-notice">{notice}</p>{/if}
  {#if error}<p class="banner">{error}</p>{/if}

  <form class="settings-section" onsubmit={saveGateway}>
    <h3 class="settings-title">Routing combo</h3>

    <div class="settings-row">
      <div class="settings-label">
        <strong>Strategi combo</strong>
        <span>Dipakai combo yang tidak punya aturan sendiri.</span>
      </div>
      <select class="settings-control" bind:value={comboStrategy}>
        {#each comboStrategies as s (s.value)}
          <option value={s.value}>{s.label}</option>
        {/each}
      </select>
    </div>

    <div class="settings-row">
      <div class="settings-label">
        <strong>Sticky limit</strong>
        <span>Jumlah request berturut-turut ke model yang sama sebelum digilir, untuk combo round robin. 0 = selalu gilir.</span>
      </div>
      <input class="settings-control settings-number" type="number" min="0" bind:value={comboStickyRoundRobinLimit} />
    </div>

    <div class="settings-footer">
      <button class="btn btn-primary" type="submit" disabled={!dirty || busy === 'gateway'}>
        {busy === 'gateway' ? 'Menyimpan…' : 'Simpan'}
      </button>
    </div>
  </form>

  <div class="settings-section">
    <h3 class="settings-title">Tampilan</h3>
    <fieldset class="theme-options settings-body">
      <legend class="hidden">Tema</legend>
      {#each themes as option (option.id)}
        <label class="theme-option">
          <input type="radio" name="theme" checked={$theme === option.id} onchange={() => setTheme(option.id)} />
          <span class="theme-swatch" aria-hidden="true">
            {#each option.panes as pane (pane)}
              <span class="theme-swatch-pane" data-theme={pane}><i></i><i></i><i></i></span>
            {/each}
          </span>
          <span class="theme-text">
            <span class="theme-name">{option.label}</span>
            <span class="theme-hint">{option.hint}</span>
          </span>
        </label>
      {/each}
    </fieldset>
  </div>

  <AppCard />

  <div class="settings-section">
    <h3 class="settings-title">Migrasi</h3>
    <p class="settings-hint">
      Salin koneksi, combo, key, dan riwayat dari 9router di komputer ini. Data 9router hanya
      dibaca, dan tidak ada yang berubah sebelum Anda menekan Impor sekarang.
    </p>
    {#if preview}
      <p class="hint mono import-path">{preview.path}</p>
      <div class="table-wrap">
        <table>
          <thead><tr><th>Data</th><th>Baru</th><th>Berbeda</th><th>Sama</th></tr></thead>
          <tbody>
            {#each importRows as { label, item } (label)}
              <tr><td>{label}</td><td>{item!.added}</td><td>{item!.different}</td><td>{item!.same}</td></tr>
            {/each}
            <tr>
              <td>Riwayat pemakaian</td><td>{preview.usage.added}</td><td>–</td><td>{preview.usage.same}</td>
            </tr>
          </tbody>
        </table>
      </div>
      {#if differentNames.length}
        <label class="checkbox-row import-overwrite">
          <input type="checkbox" bind:checked={overwrite} />
          <span>Ganti juga yang berbeda dengan versi 9router</span>
        </label>
        <p class="hint">
          Berbeda: {differentNames.slice(0, 20).join(', ')}{differentNames.length > 20
            ? `, dan ${differentNames.length - 20} lainnya`
            : ''}
        </p>
      {/if}
      <div class="form-actions">
        <button class="btn btn-primary" onclick={runImport} disabled={importing || !hasWork}>
          {importing ? 'Mengimpor…' : hasWork ? 'Impor sekarang' : 'Tidak ada yang baru'}
        </button>
        <button class="btn btn-ghost" onclick={() => (preview = null)} disabled={importing}>Batal</button>
      </div>
    {:else}
      <button class="btn btn-ghost import-start" onclick={previewImport} disabled={importing}>
        {importing ? 'Memeriksa…' : 'Periksa data 9router'}
      </button>
    {/if}
  </div>
</div>

<style>
  .settings-section th, .settings-section td { padding: 8px 6px; }
  .settings-body { margin-top: 14px; }
  .import-start { margin-top: 14px; }
  .import-path { word-break: break-all; }
  .import-overwrite { margin-top: 12px; }
</style>
