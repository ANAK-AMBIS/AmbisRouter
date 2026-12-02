<script lang="ts">
  import { api } from '../lib/api';
  import { data, session, saveSettings, loadAll, checkAuth, logout } from '../lib/stores';

  let requireApiKey = $state(false);
  let currentPassword = $state('');
  let newPassword = $state('');
  let notice = $state('');
  let error = $state('');
  let busy = $state<'' | 'apikey' | 'password'>('');

  $effect(() => {
    const settings = $data.settings;
    requireApiKey = Boolean(settings.requireApiKey ?? settings.require_api_key ?? false);
  });

  const hasPassword = $derived(Boolean($session.hasPassword));

  function reset() {
    notice = '';
    error = '';
  }
  function fail(cause: unknown) {
    error = cause instanceof Error ? cause.message : String(cause);
  }

  // The switch saves immediately — no separate "Simpan" button to forget.
  async function toggleApiKey() {
    reset();
    busy = 'apikey';
    try {
      await saveSettings({ requireApiKey });
      notice = requireApiKey
        ? 'API key sekarang wajib untuk request ke /v1.'
        : 'Request ke /v1 tidak lagi memerlukan API key.';
    } catch (cause) {
      requireApiKey = !requireApiKey;
      fail(cause);
    } finally {
      busy = '';
    }
  }

  async function changePassword(event: SubmitEvent) {
    event.preventDefault();
    reset();
    busy = 'password';
    const wasSet = hasPassword;
    try {
      await api.post('/auth/reset-password', { currentPassword, newPassword });
      currentPassword = '';
      newPassword = '';
      await loadAll();
      await checkAuth();
      notice = wasSet ? 'Password dashboard diperbarui.' : 'Password dashboard dibuat. Dashboard sekarang terkunci.';
    } catch (cause) {
      fail(cause);
    } finally {
      busy = '';
    }
  }

  async function doLogout() {
    reset();
    try {
      await logout();
    } catch (cause) {
      fail(cause);
    }
  }
</script>

<div class="settings-page">
  <div class="page-head">
    <div>
      <h2 class="page-title">Keamanan</h2>
      <p class="page-sub">Atur siapa yang boleh membuka dashboard ini dan siapa yang boleh memakai gateway.</p>
    </div>
  </div>

  {#if notice}<p class="settings-notice">{notice}</p>{/if}
  {#if error}<p class="banner">{error}</p>{/if}

  <!-- Dashboard password -->
  <form class="settings-section" onsubmit={changePassword} autocomplete="off">
    <h3 class="settings-title">
      Password dashboard
      <span class={hasPassword ? 'badge badge-live' : 'badge badge-count'}>
        {hasPassword ? 'terkunci' : 'terbuka'}
      </span>
    </h3>
    <p class="settings-hint">
      Melindungi halaman ini (provider, key, pengaturan).
      {#if hasPassword}
        Siapa pun yang membuka dashboard harus memasukkan password dulu.
      {:else}
        Saat ini siapa pun yang bisa membuka <code>localhost:20128</code> bisa mengubah semuanya.
        Opsional kalau hanya Anda yang memakai laptop ini.
      {/if}
    </p>

    {#if hasPassword}
      <div class="settings-row">
        <div class="settings-label"><strong>Password saat ini</strong></div>
        <input class="settings-control" type="password" bind:value={currentPassword} autocomplete="current-password" required />
      </div>
    {/if}
    <div class="settings-row">
      <div class="settings-label"><strong>{hasPassword ? 'Password baru' : 'Password'}</strong></div>
      <input class="settings-control" type="password" bind:value={newPassword} autocomplete="new-password" required />
    </div>

    <div class="settings-footer">
      {#if hasPassword}
        <button class="btn btn-ghost" type="button" onclick={doLogout}>Keluar</button>
      {/if}
      <button class="btn btn-primary" type="submit" disabled={!newPassword || busy === 'password'}>
        {hasPassword ? 'Ganti password' : 'Kunci dashboard'}
      </button>
    </div>
  </form>

  <!-- Gateway API key -->
  <div class="settings-section">
    <h3 class="settings-title">
      Akses gateway
      <span class={requireApiKey ? 'badge badge-live' : 'badge badge-count'}>
        {requireApiKey ? 'pakai key' : 'terbuka'}
      </span>
    </h3>
    <p class="settings-hint">
      Melindungi endpoint <code>/v1</code> yang dipanggil aplikasi dan tool AI Anda (bukan dashboard ini).
    </p>
    <div class="settings-row">
      <div class="settings-label">
        <strong>Wajibkan API key</strong>
        <span>Aplikasi harus mengirim key yang dibuat di halaman Endpoint &amp; Key.</span>
      </div>
      <label class="switch">
        <input
          type="checkbox"
          bind:checked={requireApiKey}
          onchange={toggleApiKey}
          disabled={busy === 'apikey'}
          aria-label="Wajibkan API key"
        />
        <span class="switch-track"></span>
      </label>
    </div>
  </div>
</div>
