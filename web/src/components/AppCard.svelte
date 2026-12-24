<script lang="ts">
  import { onMount } from 'svelte';
  import { api } from '../lib/api';
  import { loadCatalog } from '../lib/catalog';
  import { saveSettings } from '../lib/stores';
  import { app, dataDate, fileSize, loadApp } from '../lib/app';

  let busy = $state('');
  let notice = $state('');
  let error = $state('');

  const update = $derived($app?.update);
  const providerData = $derived($app?.providerData);

  onMount(loadApp);

  async function run(name: string, work: () => Promise<string>) {
    busy = name;
    notice = '';
    error = '';
    try {
      notice = await work();
    } catch (cause) {
      error = cause instanceof Error ? cause.message : String(cause);
    } finally {
      busy = '';
    }
  }

  const check = () =>
    run('check', async () => {
      app.set(await api.post('/app/update/check'));
      return $app?.update.latest ? '' : 'Ini sudah versi terbaru.';
    });

  const checkData = () =>
    run('data', async () => {
      const before = providerData?.revision;
      app.set(await api.post('/app/provider-data/check'));
      if (providerData?.revision === before) return 'Data provider sudah yang terbaru.';
      await loadCatalog();
      return 'Data provider diperbarui.';
    });

  const install = (version: string) =>
    run('install', async () => {
      await api.post('/app/update/install', { version });
      return restarted(version);
    });

  /** Server mati sebentar; tunggu versi baru menjawab, atau versi lama kembali. */
  async function restarted(version: string): Promise<string> {
    let stopped = false;
    for (let i = 0; i < 120; i += 1) {
      await new Promise((resolve) => setTimeout(resolve, 1000));
      const state = await api.get('/app').catch(() => null);
      if (!state) {
        stopped = true;
      } else if (state.update.current === version) {
        // Halaman yang sedang terbuka masih milik versi lama.
        location.reload();
        return `Versi ${version} sudah jalan.`;
      } else if (stopped || !state.update.installing) {
        app.set(state);
        throw new Error(state.update.error ?? `Versi ${version} tidak jadi dipasang.`);
      }
    }
    throw new Error('Router belum menjawab. Buka AmbisRouter lagi, lalu muat ulang halaman ini.');
  }

  const setAutostart = (enabled: boolean) =>
    run('autostart', async () => {
      app.set(await api.put('/app/autostart', { enabled }));
      return '';
    }).then(loadApp);

  const setAutoCheck = (enabled: boolean) =>
    run('auto', async () => {
      await saveSettings({ autoUpdateCheck: enabled });
      await loadApp();
      return '';
    });
</script>

<div class="card">
  <div class="section-head">
    <h3 class="section-title">Aplikasi</h3>
    {#if update}<span class="badge badge-count">versi {update.current}</span>{/if}
  </div>

  {#if update?.latest}
    {@const latest = update.latest}
    <p class="app-new">Versi {latest.version} tersedia</p>
    {#if latest.notes}<p class="hint app-notes">{latest.notes}</p>{/if}
    <p class="hint">
      Unduhan {fileSize(latest.size)}. Router mati beberapa detik saat diganti, dan permintaan yang sedang
      berjalan terputus.
    </p>
    <div class="form-actions">
      <button class="btn btn-primary" onclick={() => install(latest.version)} disabled={busy !== ''}>
        {busy === 'install' ? 'Memasang…' : `Pasang versi ${latest.version}`}
      </button>
      <a class="btn btn-ghost" href={update.releases} target="_blank" rel="noreferrer">Halaman rilis</a>
    </div>
  {:else if update?.supported}
    <div class="form-actions">
      <button class="btn btn-ghost" onclick={check} disabled={busy !== ''}>
        {busy === 'check' ? 'Memeriksa…' : 'Periksa pembaruan'}
      </button>
    </div>
  {:else if update}
    <p class="hint">Exe ini dibuat dari kode sumber, jadi diperbarui dengan membangunnya lagi.</p>
  {/if}

  {#if notice}<p class="hint" role="status">{notice}</p>{/if}
  {#if error || (!busy && update?.error)}<p class="banner" role="alert">{error || update?.error}</p>{/if}

  {#if providerData}
    <div class="app-data">
      <p class="hint">Data provider dan harga per {dataDate(providerData.revision)} ({providerData.source})</p>
      {#if providerData.supported}
        <button class="btn btn-ghost" onclick={checkData} disabled={busy !== ''}>
          {busy === 'data' ? 'Memeriksa…' : 'Perbarui data'}
        </button>
      {/if}
    </div>
    {#if !busy && providerData.error && providerData.error !== error}
      <p class="banner" role="alert">{providerData.error}</p>
    {/if}
  {/if}

  {#if update?.supported || providerData?.supported}
    <label class="checkbox-row">
      <input
        type="checkbox"
        checked={$app?.autoUpdateCheck}
        disabled={busy !== ''}
        onchange={(event) => setAutoCheck(event.currentTarget.checked)}
      />
      <span>Periksa sekali sehari. Versi baru hanya diberitahukan; data provider langsung diperbarui.</span>
    </label>
  {/if}
  {#if $app && $app.autostart !== null}
    <label class="checkbox-row">
      <input
        type="checkbox"
        checked={$app.autostart}
        disabled={busy !== ''}
        onchange={(event) => setAutostart(event.currentTarget.checked)}
      />
      <span>Jalankan saat login ke Windows</span>
    </label>
  {/if}
  <p class="hint app-licenses"><a href="/licenses.txt" target="_blank" rel="noreferrer">Lisensi 9router dan pustaka lain</a></p>
</div>

<style>
  .app-data { display: flex; align-items: center; justify-content: space-between; gap: 12px; margin-top: 12px; }
  .app-data .hint { margin: 0; }
  .app-data .btn { flex: none; }
  .app-new { margin: 0 0 6px; font-weight: 600; }
  .app-notes { white-space: pre-line; max-height: 180px; overflow-y: auto; }
  .checkbox-row { display: flex; margin-top: 12px; }
  .form-actions { justify-content: flex-start; margin-top: 10px; }
  a.btn { text-decoration: none; }
  .app-licenses a { color: inherit; }
  .app-licenses { margin-top: 14px; }
</style>
