<script lang="ts">
  import Dropdown from '../components/Dropdown.svelte';
  import Modal from '../components/Modal.svelte';
  import { visiblePresets, type ProviderPreset } from '../lib/catalog.generated';
  import { data, mutate, ui } from '../lib/stores';
  import { segment } from '../lib/utils';

  let { onopen }: { onopen: (id: string) => void } = $props();

  const categories = [
    { key: 'webCookie', title: 'Web Cookie', desc: 'Login browser / cookie sesi.', avatar: 'cat-cookie', badge: 'badge-cookie', label: 'Cookie' },
    { key: 'oauth', title: 'OAuth', desc: 'Koneksi OAuth resmi.', avatar: 'cat-oauth', badge: 'badge-oauth', label: 'OAuth' },
    { key: 'freeTier', title: 'Free Tier', desc: 'Provider dengan kuota gratis.', avatar: 'cat-freetier', badge: 'badge-free', label: 'Free tier' },
    { key: 'apikey', title: 'API Key', desc: 'Provider berbasis kunci API.', avatar: 'cat-apikey', badge: 'badge-apikey', label: 'API key' },
  ];

  const presets = $derived(visiblePresets().slice().sort((a, b) => a.name.localeCompare(b.name)));
  // Provider dengan tombol "Login dengan OAuth" di halaman detailnya
  // (backend: src/oauth/codebuddy.rs dan login.rs).
  const oauthReady = ['workbuddy', 'codebuddy-intl', 'codebuddy-cn', 'github', 'gemini-cli'];
  const options = $derived(
    categories.flatMap((cat) =>
      presets
        .filter((p) => p.category === cat.key)
        .map((p) => ({ value: p.id, label: p.name, group: cat.title })),
    ),
  );

  function presetsFor(key: string): ProviderPreset[] {
    const q = $ui.query.trim().toLowerCase();
    return presets.filter(
      (p) => p.category === key && (!q || p.name.toLowerCase().includes(q) || p.id.toLowerCase().includes(q)),
    );
  }

  function connectionsFor(id: string) {
    return $data.connections.filter((c) => c.provider === id);
  }

  function allOff(id: string): boolean {
    const cs = connectionsFor(id);
    return cs.length > 0 && cs.every((c) => !c.is_active);
  }

  async function toggleProvider(id: string) {
    const active = allOff(id);
    for (const c of connectionsFor(id)) {
      try {
        await mutate('patch', `/connections/${segment(c.id)}`, { isActive: active });
      } catch {
        // mutate already sets ui.error
      }
    }
  }

  let modalOpen = $state(false);
  let presetId = $state('');
  let provider = $state('');
  let connName = $state('');
  let authType = $state('');
  let baseUrl = $state('');
  let credential = $state('');

  function openModal() {
    modalOpen = true;
  }

  function closeModal() {
    modalOpen = false;
  }

  function clearForm() {
    presetId = '';
    provider = '';
    connName = '';
    authType = '';
    baseUrl = '';
    credential = '';
  }

  function choosePreset(id: string) {
    const p = presets.find((item) => item.id === id);
    if (!p) return;
    provider = p.id;
    connName = p.name;
    authType = p.auth_type;
    baseUrl = p.base_url;
    credential = '';
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    const pid = provider.trim();
    if (!pid) return;
    const name = connName.trim();
    try {
      await mutate('post', '/connections', {
        provider: pid,
        name: name || null,
        authType: authType.trim(),
        priority: 0,
        isActive: true,
        data: { baseUrl: baseUrl.trim(), apiKey: credential },
      });
      closeModal();
      clearForm();
    } catch {
      // mutate already sets ui.error
    }
  }
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h2 class="page-title">Providers</h2>
      <p class="page-sub">{presets.length} preset tersedia dari katalog 9router.</p>
    </div>
    <button class="btn btn-primary" onclick={openModal}>+ Tambah koneksi</button>
  </div>

  {#each categories as cat (cat.key)}
    <section class="card section-card">
      <div class="section-head">
        <div>
          <h3 class="section-title">{cat.title}</h3>
          <p class="section-sub">{cat.desc}</p>
        </div>
        <button class="btn btn-ghost" onclick={openModal}>+ Tambah</button>
      </div>
      <div class="providers-grid">
        {#each presetsFor(cat.key) as p (p.id)}
          {@const count = connectionsFor(p.id).length}
          {@const off = allOff(p.id)}
          <div
            class="provider-card"
            class:inactive={off}
            role="button"
            tabindex="0"
            onclick={() => onopen(p.id)}
            onkeydown={(event) => {
              if (event.key === 'Enter' || event.key === ' ') {
                event.preventDefault();
                onopen(p.id);
              }
            }}
          >
            <div class="p-top">
              <div class={`p-avatar ${cat.avatar}`}>
                {#if p.id !== 'runcrate' && p.id !== 'nace'}
                  <img class="p-logo" src={`/providers/${p.id}.png`} alt={p.name} />
                {:else}
                  <span>{p.id.slice(0, 2).toUpperCase()}</span>
                {/if}
              </div>
              <div class="p-info">
                <div class="p-name">{p.name}</div>
                <div class="p-meta">
                  <span class={`badge ${cat.badge}`}>{cat.label}</span>
                  <span class="badge badge-count">{count} koneksi</span>
                  {#if oauthReady.includes(p.id)}
                    <span class="badge badge-oauth">Login OAuth</span>
                  {/if}
                </div>
              </div>
              <button
                class="toggle"
                class:hidden={count === 0}
                class:on={count > 0 && !off}
                title="Aktif / nonaktifkan provider"
                aria-label={`Aktif / nonaktifkan ${p.name}`}
                aria-pressed={count > 0 && !off}
                onclick={(event) => {
                  event.stopPropagation();
                  toggleProvider(p.id);
                }}
              ><span class="toggle-knob"></span></button>
            </div>
          </div>
        {/each}
      </div>
    </section>
  {/each}
</div>

<Modal title="Tambah koneksi provider" open={modalOpen} onclose={closeModal}>
  <form onsubmit={submit}>
    <div class="form-grid">
      <label class="field field-wide">
        <span>Preset 9router</span>
        <Dropdown options={options} bind:value={presetId} onselect={choosePreset} placeholder="— pilih preset —" />
      </label>
      <label class="field"><span>Provider id</span><input placeholder="openrouter" bind:value={provider} /></label>
      <label class="field"><span>Nama</span><input placeholder="Nama koneksi" bind:value={connName} /></label>
      <label class="field"><span>Auth type</span><input placeholder="apikey" bind:value={authType} /></label>
      <label class="field"><span>Base URL</span><input placeholder="https://..." bind:value={baseUrl} /></label>
      <label class="field field-wide">
        <span>API key / token / cookie</span>
        <input placeholder="Masukkan kredensial" bind:value={credential} />
      </label>
    </div>
    <div class="modal-foot">
      <button class="btn btn-ghost" type="button" onclick={closeModal}>Batal</button>
      <button class="btn btn-primary" type="submit">Simpan</button>
    </div>
  </form>
</Modal>
