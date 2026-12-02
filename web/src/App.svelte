<script lang="ts">
  import { onMount } from 'svelte';
  import Sidebar from './components/Sidebar.svelte';
  import Topbar from './components/Topbar.svelte';
  import EmptyPage from './components/EmptyPage.svelte';
  import EndpointKeys from './pages/EndpointKeys.svelte';
  import Providers from './pages/Providers.svelte';
  import ProviderDetail from './pages/ProviderDetail.svelte';
  import Combos from './pages/Combos.svelte';
  import Usage from './pages/Usage.svelte';
  import Playground from './pages/Playground.svelte';
  import Settings from './pages/Settings.svelte';
  import Security from './pages/Security.svelte';
  import { checkAuth, data, loadAll, login, session, ui } from './lib/stores';

  // Placeholder pages keyed by tab index (tab 7 = Media Providers is handled separately).
  const placeholders: Record<number, { title: string; text: string }> = {
    4: { title: 'Quota Tracker', text: 'Pantau kuota provider dan batas harian.' },
    5: { title: 'Token Saver', text: 'Hemat token lewat kompresi riwayat chat.' },
    6: { title: 'CLI Tools', text: 'Status dan pengaturan CLI tools lokal.' },
    8: { title: 'Proxy Pools', text: 'Konfigurasi proxy pool untuk routing.' },
    9: { title: 'Skills', text: 'Daftar skill yang tersedia.' },
    10: { title: 'Console Log', text: 'Log konsol gateway real-time.' },
    11: { title: 'Translator', text: 'Pengaturan penerjemah permintaan.' },
  };
  const mediaNames = ['Embedding', 'Image', 'Video', 'TTS', 'STT', 'System One', 'Web Fetch & Search'];
  const slugs = [
    'endpoint-key', 'providers', 'combos', 'usage', 'quota-tracker', 'token-saver',
    'cli-tools', 'media-providers', 'proxy-pools', 'skills', 'console-log',
    'translator', 'settings', 'playground', 'keamanan',
  ];

  function hashFor(tab: number, child: number): string {
    return tab === 7 ? `#/media/${child}` : `#/${slugs[tab] ?? 'endpoint-key'}`;
  }

  function applyHash() {
    const raw = location.hash.replace(/^#\/?/, '');
    if (raw.startsWith('media/')) {
      const child = Number(raw.split('/')[1]);
      ui.update((u) => ({
        ...u,
        activeTab: 7,
        mediaChild: Number.isInteger(child) && child >= 0 && child < mediaNames.length ? child : 0,
      }));
      return;
    }
    const tab = slugs.indexOf(raw);
    if (tab >= 0) ui.update((u) => ({ ...u, activeTab: tab }));
  }

  let detailId = $state<string | null>(null);
  let password = $state('');
  let loginError = $state('');
  let busy = $state(false);

  const needsLogin = $derived($session.checked && $session.requireLogin && !$session.authenticated);

  onMount(() => {
    applyHash();
    let lastHash = '';
    const off = ui.subscribe((u) => {
      const hash = hashFor(u.activeTab, u.mediaChild);
      if (hash !== lastHash) {
        lastHash = hash;
        history.replaceState(null, '', hash);
      }
    });
    window.addEventListener('hashchange', applyHash);
    void (async () => {
      await checkAuth();
      if (!$session.requireLogin) await loadAll();
    })();
    return () => {
      off();
      window.removeEventListener('hashchange', applyHash);
    };
  });

  async function submitLogin(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    loginError = '';
    try {
      await login(password);
      password = '';
    } catch (e) {
      loginError = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
    }
  }
</script>

{#if needsLogin}
  <div class="login-wrap">
    <div class="card" style="max-width:380px;margin:12vh auto;padding:28px">
      <div class="brand-mark" style="margin-bottom:16px">AR</div>
      <h2 style="margin:0 0 6px">AmbisRouter</h2>
      <p class="hint" style="margin-bottom:20px">Masukkan password dashboard untuk melanjutkan.</p>
      <form onsubmit={submitLogin}>
        <label class="field">
          <span>Password</span>
          <input type="password" bind:value={password} autocomplete="current-password" required />
        </label>
        {#if loginError}<p class="banner" style="margin-top:12px">{loginError}</p>{/if}
        <button class="btn btn-primary" style="width:100%;margin-top:16px" disabled={busy}>
          {busy ? 'Masuk…' : 'Masuk'}
        </button>
      </form>
    </div>
  </div>
{:else}
  <div class="app-shell">
    <Sidebar />
    <div class="main-column">
      <Topbar />
      <main class="content">
        {#if $ui.error}<div class="banner">{$ui.error}</div>{/if}
        {#if $ui.loading}<div class="status">Memuat data…</div>{/if}
        <div class="page">
          {#if $ui.activeTab === 0}
            <EndpointKeys />
          {:else if $ui.activeTab === 1}
            {#if detailId}
              <ProviderDetail providerId={detailId} onback={() => (detailId = null)} />
            {:else}
              <Providers onopen={(id: string) => (detailId = id)} />
            {/if}
          {:else if $ui.activeTab === 2}
            <Combos />
          {:else if $ui.activeTab === 3}
            <Usage />
          {:else if $ui.activeTab === 12}
            <Settings />
          {:else if $ui.activeTab === 14}
            <Security />
          {:else if $ui.activeTab === 13}
            <Playground />
          {:else if $ui.activeTab === 7}
            <EmptyPage
              title={mediaNames[$ui.mediaChild]}
              text="Endpoint media belum tersedia di build Rust."
            />
          {:else}
            <EmptyPage
              title={placeholders[$ui.activeTab]?.title ?? 'Halaman'}
              text={placeholders[$ui.activeTab]?.text ?? 'Belum tersedia.'}
            />
          {/if}
        </div>
      </main>
    </div>
  </div>
{/if}
