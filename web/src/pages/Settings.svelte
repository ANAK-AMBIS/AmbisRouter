<script lang="ts">
  import { data, mutate, saveSettings, ui } from '../lib/stores';
  import { asString } from '../lib/utils';

  const STRATEGIES = [
    { value: 'fallback', label: 'Fallback — coba model berurutan' },
    { value: 'round-robin', label: 'Round-robin — gilir antar model' },
  ];

  let comboStrategy = $state('fallback');
  let comboStickyRoundRobinLimit = $state<number | undefined>(0);
  let saved = $state({ comboStrategy: 'fallback', limit: 0 });

  let notice = $state('');
  let error = $state('');
  let busy = $state<'' | 'gateway' | 'import'>('');

  // Stored settings arrive after mount; mirror them into the form whenever they change.
  $effect(() => {
    const settings = $data.settings;
    comboStrategy = asString(settings.comboStrategy ?? settings.combo_strategy ?? 'fallback') || 'fallback';
    comboStickyRoundRobinLimit = Number(settings.comboStickyRoundRobinLimit ?? 0);
    saved = { comboStrategy, limit: Number(comboStickyRoundRobinLimit ?? 0) };
  });

  const strategies = $derived(
    STRATEGIES.some((s) => s.value === comboStrategy)
      ? STRATEGIES
      : [...STRATEGIES, { value: comboStrategy, label: comboStrategy }],
  );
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

  async function importData() {
    reset();
    busy = 'import';
    try {
      await mutate('post', '/import/9router');
      notice = 'Impor dari 9router selesai.';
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
        Perilaku routing dan migrasi. Password dan API key ada di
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
        <span>Cara memilih model di dalam sebuah combo.</span>
      </div>
      <select class="settings-control" bind:value={comboStrategy}>
        {#each strategies as s (s.value)}
          <option value={s.value}>{s.label}</option>
        {/each}
      </select>
    </div>

    {#if comboStrategy === 'round-robin'}
      <div class="settings-row">
        <div class="settings-label">
          <strong>Sticky limit</strong>
          <span>Jumlah request berturut-turut ke model yang sama sebelum digilir. 0 = selalu gilir.</span>
        </div>
        <input class="settings-control settings-number" type="number" min="0" bind:value={comboStickyRoundRobinLimit} />
      </div>
    {/if}

    <div class="settings-footer">
      <button class="btn btn-primary" type="submit" disabled={!dirty || busy === 'gateway'}>
        {busy === 'gateway' ? 'Menyimpan…' : 'Simpan'}
      </button>
    </div>
  </form>

  <div class="settings-section">
    <h3 class="settings-title">Migrasi</h3>
    <div class="settings-row">
      <div class="settings-label">
        <strong>Import dari 9router</strong>
        <span>Salin koneksi, combo, dan key dari instalasi 9router lokal.</span>
      </div>
      <button class="btn btn-ghost" type="button" onclick={importData} disabled={busy === 'import'}>
        {busy === 'import' ? 'Mengimpor…' : 'Import'}
      </button>
    </div>
  </div>
</div>
