<script lang="ts">
  import { ui } from '../lib/stores';

  const titles = [
    'Endpoint & Key', 'Providers', 'Combo & Vision Adapter', 'Usage',
    'Quota Tracker', 'Token Saver', 'CLI Tools', 'Media Providers',
    'Proxy Pools', 'Skills', 'Console Log', 'Translator', 'Settings', 'Playground', 'Keamanan',
  ];
  const mediaNames = ['Embedding', 'Image', 'Video', 'TTS', 'STT', 'System One', 'Web Fetch & Search'];

  let title = $derived($ui.activeTab === 7 ? mediaNames[$ui.mediaChild] : titles[$ui.activeTab]);
</script>

<header class="topbar">
  <div>
    <div class="crumb-title">{title}</div>
    <div class="crumb-sub">Dashboard / {titles[$ui.activeTab]}</div>
  </div>
  <div class="top-actions">
    <label class="search">
      <span class="search-glyph">⌕</span>
      <input placeholder="Cari key, provider, combo, usage…" bind:value={$ui.query} />
    </label>
    <span class="pill mono">{window.location.origin}/v1</span>
  </div>
</header>
