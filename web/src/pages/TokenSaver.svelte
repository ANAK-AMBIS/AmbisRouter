<script lang="ts">
  import { onMount } from 'svelte';
  import StatCard from '../components/StatCard.svelte';
  import { api } from '../lib/api';
  import { data, saveSettings } from '../lib/stores';
  import { asString } from '../lib/utils';

  // Nama setelannya sama dengan 9router.
  const savers = [
    {
      key: 'rtkEnabled',
      title: 'RTK',
      text: 'Memadatkan hasil alat yang panjang, misalnya log dan isi file. Bagian tengah log panjang ikut dipotong.',
    },
    { key: 'cavemanEnabled', level: 'cavemanLevel', title: 'Caveman', text: 'Meminta model menjawab singkat.' },
    { key: 'ponytailEnabled', level: 'ponytailLevel', title: 'Ponytail', text: 'Meminta model menulis kode sesederhana mungkin.' },
    { key: 'customPromptEnabled', title: 'Pesan sistem sendiri', text: 'Ditambahkan ke setiap permintaan.' },
    {
      key: 'headroomEnabled',
      title: 'Headroom',
      text: 'Memadatkan percakapan lewat layanan Headroom yang dipasang terpisah. Kalau layanannya mati, permintaan tetap jalan tanpa dipadatkan.',
    },
  ];
  const levels = ['lite', 'full', 'ultra'];
  const periods = [
    { id: 'today', label: 'Hari ini' },
    { id: '7d', label: '7 hari' },
    { id: '30d', label: '30 hari' },
    { id: 'all', label: 'Sejak awal' },
  ];

  const settings = $derived($data.settings);
  let prompt = $state('');
  let address = $state('');
  let error = $state('');
  let saved = $state<Record<string, { tokens: number; share: number }>>({});
  let headroom = $state<{ url: string; reachable: boolean } | null>(null);

  $effect(() => {
    prompt = asString(settings.customPrompt);
    address = asString(settings.headroomUrl);
  });

  async function save(patch: Record<string, unknown>) {
    error = '';
    try {
      await saveSettings(patch);
      if ('headroomUrl' in patch || patch.headroomEnabled) await checkHeadroom();
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    }
  }

  async function checkHeadroom() {
    headroom = null;
    headroom = await api.get('/headroom/status').catch(() => null);
  }

  onMount(async () => {
    void checkHeadroom();
    await Promise.all(
      periods.map(async ({ id }) => {
        const stats = await api.get(`/usage/stats?period=${id}`).catch(() => null);
        if (!stats) return;
        const tokens = Number(stats.totalSavedTokens) || 0;
        const sent = Number(stats.totalPromptTokens) || 0;
        saved[id] = { tokens, share: tokens ? Math.round((tokens / (tokens + sent)) * 100) : 0 };
      }),
    );
  });
</script>

<div class="page-head">
  <div>
    <h2 class="page-title">Token Saver</h2>
    <p class="page-sub">Kurangi token yang dikirim ke provider. Perubahan langsung berlaku.</p>
  </div>
</div>

{#if error}<p class="banner">{error}</p>{/if}

<div class="stats-grid">
  {#each periods as period (period.id)}
    <StatCard
      label="Dihemat · {period.label}"
      value={(saved[period.id]?.tokens ?? 0).toLocaleString('id-ID')}
      foot={saved[period.id]?.share ? `${saved[period.id].share}% dari token masuk (perkiraan)` : 'token (perkiraan)'}
    />
  {/each}
</div>

<section class="card">
  <ul class="ts-list">
    {#each savers as saver (saver.key)}
      {@const on = Boolean(settings[saver.key])}
      <li class="ts-row">
        <div class="ts-text">
          <div class="ts-title">
            {saver.title}
            {#if saver.key === 'headroomEnabled' && headroom}
              <span class="badge {headroom.reachable ? 'badge-live' : ''}">
                {headroom.reachable ? 'Layanan berjalan' : 'Layanan tidak ditemukan'}
              </span>
            {/if}
          </div>
          <p class="hint">{saver.text}</p>
          {#if on && saver.level}
            <label class="field ts-level" style="max-width:180px">
              <span>Tingkat</span>
              <select
                value={asString(settings[saver.level]) || 'full'}
                onchange={(e) => save({ [saver.level]: e.currentTarget.value })}
              >
                {#each levels as level (level)}<option value={level}>{level}</option>{/each}
              </select>
            </label>
          {/if}
          {#if on && saver.key === 'customPromptEnabled'}
            <div class="field ts-level">
              <textarea rows="3" maxlength="4000" aria-label="Pesan sistem" bind:value={prompt}></textarea>
              <button class="btn btn-small" style="align-self:flex-start" onclick={() => save({ customPrompt: prompt })}>
                Simpan pesan
              </button>
            </div>
          {/if}
          {#if on && saver.key === 'headroomEnabled'}
            <div class="field ts-level">
              <input placeholder={headroom?.url ?? 'http://localhost:8787'} aria-label="Alamat Headroom" bind:value={address} />
              <button class="btn btn-small" style="align-self:flex-start" onclick={() => save({ headroomUrl: address.trim() })}>
                Simpan alamat
              </button>
            </div>
          {/if}
        </div>
        <label class="ts-switch">
          <input
            type="checkbox"
            role="switch"
            aria-label={saver.title}
            checked={on}
            onchange={(e) => save({ [saver.key]: e.currentTarget.checked })}
          />
          <span></span>
        </label>
      </li>
    {/each}
  </ul>
</section>
