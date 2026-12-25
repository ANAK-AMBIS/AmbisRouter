<script lang="ts">
  import { app } from '../lib/app';
  import { ui } from '../lib/stores';

  const titles = [
    'Endpoint & Key', 'Providers', 'Combo & Vision Adapter', 'Usage',
    'Quota Tracker', 'Token Saver', 'CLI Tools', 'Media Providers',
    'Proxy Pools', 'Skills', 'Console Log', 'Translator', 'Settings', 'Playground', 'Keamanan',
  ];
  const icons = ['⌘', '◈', '⤳', '▤', '◷', '◇', '⌨', '▧', '⇄', '✦', '≡', '⇆', '⚙', '▣', '⚿'];
  // Display order (tab ids stay stable; Keamanan = 14 sits just before Settings).
  const order = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 14, 12, 13];
  const mediaNames = ['Embedding', 'Image', 'Video', 'TTS', 'STT', 'System One', 'Web Fetch & Search'];

  function select(index: number) {
    ui.update((u) => ({ ...u, activeTab: index }));
  }
  function toggleMedia() {
    ui.update((u) => ({ ...u, mediaOpen: !u.mediaOpen, activeTab: 7 }));
  }
</script>

<aside class="sidebar">
  <div class="brand">
    <div class="brand-mark">AR</div>
    <div>
      <div class="brand-title">AmbisRouter</div>
      <div class="brand-sub">Gateway • Dashboard</div>
    </div>
  </div>

  <nav class="nav">
    <div class="nav-label">GATEWAY</div>
    {#each order as i (i)}
      {@const title = titles[i]}
      <button class="nav-item" class:active={$ui.activeTab === i} onclick={() => select(i)}>
        <span class="nav-icon">{icons[i]}</span>
        <span class="nav-text">{title}</span>
        {#if i === 7}
          <span class="nav-chevron" class:open={$ui.mediaOpen}>›</span>
        {:else if i === 12 && $app?.update.latest}
          <span class="badge badge-count nav-new">versi baru</span>
        {/if}
      </button>
      {#if i === 7 && $ui.mediaOpen}
        <div class="subnav">
          {#each mediaNames as name, j}
            <button
              class="subnav-item"
              class:active={$ui.activeTab === 7 && $ui.mediaChild === j}
              onclick={() => ui.update((u) => ({ ...u, activeTab: 7, mediaChild: j }))}
            >
              <span class="sub-dot"></span>{name}
            </button>
          {/each}
        </div>
      {/if}
    {/each}
  </nav>

  <div class="sidebar-foot">
    <div class="side-status"><span class="pill-dot"></span> Lokal • {window.location.host}</div>
    <button class="btn side-import" onclick={() => select(12)}>Impor dari 9router</button>
  </div>
</aside>
