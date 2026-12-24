<script lang="ts">
  import { api } from '../lib/api';
  import {
    data,
    session,
    mutate,
    saveSettings,
    loadAll,
    checkAuth,
    logout,
  } from '../lib/stores';
  import { comboStrategies, comboStrategy as defaultStrategy } from '../lib/router';
  import { asString } from '../lib/utils';

  const levels = ['lite', 'full', 'ultra'];

  let requireApiKey = $state(false);
  let comboStrategy = $state('fallback');
  let comboStickyRoundRobinLimit = $state<number | undefined>(0);

  // Penghemat token: nama kuncinya sama dengan 9router.
  let saver = $state({
    rtkEnabled: false,
    cavemanEnabled: false,
    cavemanLevel: 'full',
    ponytailEnabled: false,
    ponytailLevel: 'full',
    customPromptEnabled: false,
    customPrompt: '',
    headroomEnabled: false,
    headroomUrl: '',
  });

  let currentPassword = $state('');
  let newPassword = $state('');
  let notice = $state('');
  let error = $state('');

  // Stored settings arrive after mount; mirror them into the form whenever they change.
  $effect(() => {
    const settings = $data.settings;
    requireApiKey = Boolean(settings.requireApiKey ?? settings.require_api_key ?? true);
    comboStrategy = defaultStrategy(settings, '');
    comboStickyRoundRobinLimit = Number(settings.comboStickyRoundRobinLimit ?? 0);
    saver = {
      rtkEnabled: Boolean(settings.rtkEnabled),
      cavemanEnabled: Boolean(settings.cavemanEnabled),
      cavemanLevel: asString(settings.cavemanLevel) || 'full',
      ponytailEnabled: Boolean(settings.ponytailEnabled),
      ponytailLevel: asString(settings.ponytailLevel) || 'full',
      customPromptEnabled: Boolean(settings.customPromptEnabled),
      customPrompt: asString(settings.customPrompt),
      headroomEnabled: Boolean(settings.headroomEnabled),
      headroomUrl: asString(settings.headroomUrl),
    };
  });

  async function saveSaver(event: SubmitEvent) {
    event.preventDefault();
    reset();
    try {
      await saveSettings({ ...saver });
      notice = 'Penghemat token tersimpan.';
    } catch (cause) {
      fail(cause);
    }
  }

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
    try {
      await saveSettings({
        requireApiKey,
        comboStrategy,
        comboStickyRoundRobinLimit: Number(comboStickyRoundRobinLimit ?? 0),
      });
      notice = 'Pengaturan tersimpan.';
    } catch (cause) {
      fail(cause);
    }
  }

  async function changePassword(event: SubmitEvent) {
    event.preventDefault();
    reset();
    try {
      await api.post('/auth/reset-password', { currentPassword, newPassword });
      currentPassword = '';
      newPassword = '';
      await loadAll();
      await checkAuth();
      notice = 'Password admin berhasil diperbarui.';
    } catch (cause) {
      fail(cause);
    }
  }

  async function doLogout() {
    reset();
    try {
      await logout();
      notice = 'Sesi admin sudah diakhiri.';
    } catch (cause) {
      fail(cause);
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
  let importing = $state(false);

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
    importing = true;
    preview = null;
    overwrite = false;
    try {
      const report = await api.get('/import/9router');
      if (report.found) preview = report;
      else notice = 'Data 9router tidak ditemukan di komputer ini.';
    } catch (cause) {
      fail(cause);
    } finally {
      importing = false;
    }
  }

  async function runImport() {
    reset();
    importing = true;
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
      importing = false;
    }
  }
</script>

<div class="page-head">
  <div>
    <h2 class="page-title">Settings</h2>
    <p class="page-sub">Konfigurasi gateway, akses admin, dan migrasi.</p>
  </div>
</div>

{#if notice}<p class="banner">{notice}</p>{/if}
{#if error}<p class="banner">{error}</p>{/if}

<div class="settings-grid">
  <div class="card">
    <div class="section-head"><h3 class="section-title">Gateway</h3></div>
    <form class="form-grid" onsubmit={saveGateway}>
      <label class="field field-wide checkbox-row">
        <input type="checkbox" bind:checked={requireApiKey} />
        <span>Wajibkan API key untuk /v1</span>
      </label>
      <label class="field field-wide">
        <span>Cara kerja combo yang tidak diatur sendiri</span>
        <select bind:value={comboStrategy}>
          {#each comboStrategies as s (s.value)}<option value={s.value}>{s.label}</option>{/each}
        </select>
      </label>
      <label class="field field-wide">
        <span>Sticky round-robin limit</span>
        <input type="number" bind:value={comboStickyRoundRobinLimit} />
      </label>
      <div class="form-actions">
        <button class="btn btn-primary" type="submit">Simpan pengaturan</button>
      </div>
    </form>
  </div>

  <div class="card">
    <div class="section-head"><h3 class="section-title">Penghemat token</h3></div>
    <form class="form-grid" onsubmit={saveSaver}>
      <label class="field field-wide checkbox-row">
        <input type="checkbox" bind:checked={saver.rtkEnabled} />
        <span>RTK: padatkan hasil alat yang panjang. Bagian tengah log panjang ikut dipotong.</span>
      </label>
      <label class="field field-wide checkbox-row">
        <input type="checkbox" bind:checked={saver.cavemanEnabled} />
        <span>Caveman: minta jawaban singkat</span>
        <select aria-label="Tingkat Caveman" bind:value={saver.cavemanLevel}>
          {#each levels as level (level)}<option value={level}>{level}</option>{/each}
        </select>
      </label>
      <label class="field field-wide checkbox-row">
        <input type="checkbox" bind:checked={saver.ponytailEnabled} />
        <span>Ponytail: minta kode sesederhana mungkin</span>
        <select aria-label="Tingkat Ponytail" bind:value={saver.ponytailLevel}>
          {#each levels as level (level)}<option value={level}>{level}</option>{/each}
        </select>
      </label>
      <label class="field field-wide checkbox-row">
        <input type="checkbox" bind:checked={saver.customPromptEnabled} />
        <span>Tambahkan pesan sistem sendiri</span>
      </label>
      {#if saver.customPromptEnabled}
        <label class="field field-wide">
          <span>Pesan sistem</span>
          <textarea rows="3" maxlength="4000" bind:value={saver.customPrompt}></textarea>
        </label>
      {/if}
      <label class="field field-wide checkbox-row">
        <input type="checkbox" bind:checked={saver.headroomEnabled} />
        <span>Headroom: padatkan lewat layanan Headroom yang sudah dipasang terpisah</span>
      </label>
      {#if saver.headroomEnabled}
        <label class="field field-wide">
          <span>Alamat Headroom</span>
          <input placeholder="http://localhost:8787" bind:value={saver.headroomUrl} />
        </label>
      {/if}
      <div class="form-actions">
        <button class="btn btn-primary" type="submit">Simpan penghemat token</button>
      </div>
    </form>
  </div>

  <div class="card">
    <div class="section-head">
      <h3 class="section-title">Login admin</h3>
      <span class="badge badge-count">
        {$session.hasPassword ? 'password aktif' : 'belum ada password'}
      </span>
    </div>
    <form class="form-grid" onsubmit={changePassword}>
      <label class="field field-wide">
        <span>Password saat ini</span>
        <input type="password" bind:value={currentPassword} autocomplete="current-password" />
      </label>
      <label class="field field-wide">
        <span>Password baru</span>
        <input type="password" bind:value={newPassword} autocomplete="new-password" />
      </label>
      <div class="form-actions">
        <button class="btn btn-primary" type="submit">Ubah password</button>
        <button class="btn btn-ghost" type="button" onclick={doLogout}>Logout</button>
      </div>
    </form>
  </div>

  <div class="card">
    <div class="section-head"><h3 class="section-title">Migrasi</h3></div>
    <p class="hint">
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
      <button class="btn btn-ghost" onclick={previewImport} disabled={importing}>
        {importing ? 'Memeriksa…' : 'Periksa data 9router'}
      </button>
    {/if}
  </div>
</div>

<style>
  .settings-grid th, .settings-grid td { padding: 8px 6px; }
  .import-path { word-break: break-all; }
  .import-overwrite { margin-top: 12px; }
</style>
