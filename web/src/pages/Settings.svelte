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
  import { asString } from '../lib/utils';

  let requireApiKey = $state(false);
  let comboStrategy = $state('fallback');
  let comboStickyRoundRobinLimit = $state<number | undefined>(0);

  let currentPassword = $state('');
  let newPassword = $state('');
  let notice = $state('');
  let error = $state('');

  // Stored settings arrive after mount; mirror them into the form whenever they change.
  $effect(() => {
    const settings = $data.settings;
    requireApiKey = Boolean(settings.requireApiKey ?? settings.require_api_key ?? false);
    comboStrategy = asString(settings.comboStrategy ?? settings.combo_strategy ?? 'fallback');
    comboStickyRoundRobinLimit = Number(settings.comboStickyRoundRobinLimit ?? 0);
  });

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

  async function importData() {
    reset();
    try {
      await mutate('post', '/import/9router');
      notice = 'Impor dari 9router selesai.';
    } catch (cause) {
      fail(cause);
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
        <span>Combo strategy</span>
        <input placeholder="fallback" bind:value={comboStrategy} />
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
    <p class="hint">Impor koneksi, combo, dan key dari instalasi 9router lokal.</p>
    <button class="btn btn-ghost" onclick={importData}>Import dari 9router</button>
  </div>
</div>
