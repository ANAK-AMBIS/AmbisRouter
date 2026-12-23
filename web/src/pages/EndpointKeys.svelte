<script lang="ts">
  import { api } from '../lib/api';
  import { data, ui, mutate } from '../lib/stores';
  import { asString, segment } from '../lib/utils';

  let keyName = $state('');
  let keyValue = $state('');
  let aliasName = $state('');
  let aliasTarget = $state('');

  const query = $derived($ui.query.trim().toLowerCase());

  const keys = $derived(
    $data.keys.filter(
      (key) =>
        asString(key.name).toLowerCase().includes(query) ||
        asString(key.key).toLowerCase().includes(query),
    ),
  );

  const aliases = $derived(
    Object.entries($data.aliases).filter(
      ([name, target]) =>
        name.toLowerCase().includes(query) || asString(target).toLowerCase().includes(query),
    ),
  );

  async function addKey(event: SubmitEvent) {
    event.preventDefault();
    const value = keyValue.trim();
    if (!value) return;
    try {
      await mutate('post', '/keys', { key: value, name: keyName });
    } catch {
      // mutate surfaces the failure through $ui.error
    }
    keyValue = '';
    keyName = '';
  }

  let generated = $state<string>('');
  async function generateKey() {
    generated = '';
    try {
      const result = await mutate('post', '/keys/generate', { name: keyName || undefined });
      generated = result?.key ?? '';
      keyValue = '';
      keyName = '';
    } catch {
      // mutate surfaces the failure through $ui.error
    }
  }

  function copyKey() {
    navigator.clipboard?.writeText(generated).catch(() => {});
  }

  // Daftar kunci dikirim tersamar; nilai utuh diambil hanya saat disalin.
  let copied = $state('');
  async function copyStoredKey(id: string) {
    try {
      const { key } = await api.get(`/keys/${segment(id)}/reveal`);
      await navigator.clipboard.writeText(key);
      copied = id;
      setTimeout(() => (copied = ''), 1500);
    } catch (e) {
      ui.update((u) => ({ ...u, error: e instanceof Error ? e.message : String(e) }));
    }
  }

  async function removeKey(id: string) {
    try {
      await mutate('del', `/keys/${segment(id)}`);
    } catch {
      // mutate surfaces the failure through $ui.error
    }
  }

  async function addAlias(event: SubmitEvent) {
    event.preventDefault();
    const name = aliasName.trim();
    const target = aliasTarget.trim();
    if (!name || !target) return;
    try {
      await mutate('put', '/aliases', { name, target });
    } catch {
      // mutate surfaces the failure through $ui.error
    }
    aliasName = '';
    aliasTarget = '';
  }

  async function removeAlias(name: string) {
    try {
      await mutate('del', `/aliases/${segment(name)}`);
    } catch {
      // mutate surfaces the failure through $ui.error
    }
  }
</script>

<div class="page-head">
  <div>
    <h2 class="page-title">Endpoint &amp; Key</h2>
    <p class="page-sub">Base URL, API key, dan alias routing.</p>
  </div>
</div>

<div class="cards-two">
  <div class="card endpoint-card">
    <div class="section-head">
      <h3 class="section-title">Endpoint</h3>
      <span class="badge badge-live">aktif</span>
    </div>
    <div class="endpoint-url">{window.location.origin}/v1</div>
    <p class="hint">Kompatibel dengan OpenAI SDK. Gunakan API key di bawah bila diwajibkan.</p>
  </div>

  <div class="card">
    <div class="section-head"><h3 class="section-title">Tambah API key</h3></div>
    <form class="form-grid" onsubmit={addKey}>
      <label class="field">
        <span>Nama</span>
        <input placeholder="Opsional" bind:value={keyName} />
      </label>
      <label class="field">
        <span>Key</span>
        <input placeholder="sk-..." bind:value={keyValue} />
      </label>
      <div class="form-actions">
        <button class="btn btn-ghost" type="button" onclick={generateKey}>⚡ Generate key</button>
        <button class="btn btn-primary" type="submit">Tambah key</button>
      </div>
      {#if generated}
        <p class="hint mono generated-key">
          <button type="button" class="chip-x" title="Salin" onclick={copyKey}>⧉</button>
          {generated}
        </p>
      {/if}
    </form>
  </div>
</div>

<div class="card table-card">
  <div class="section-head">
    <h3 class="section-title">API keys</h3>
    <span class="muted">{keys.length} key</span>
  </div>
  <div class="table-wrap">
    <table>
      <thead>
        <tr><th>Nama</th><th>Key</th><th>Status</th><th>Aksi</th></tr>
      </thead>
      <tbody>
        {#each keys as key (key.id)}
          <tr>
            <td>{asString(key.name) || '—'}</td>
            <td class="mono">{key.key}</td>
            <td>
              <span class={key.isActive ? 'badge badge-live' : 'badge badge-off'}>
                {key.isActive ? 'aktif' : 'nonaktif'}
              </span>
            </td>
            <td>
              <button class="btn btn-small btn-ghost" onclick={() => copyStoredKey(key.id)}>
                {copied === key.id ? 'Tersalin' : 'Salin'}
              </button>
              <button class="btn btn-small btn-danger" onclick={() => removeKey(key.id)}>Hapus</button>
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
</div>

<div class="card table-card">
  <div class="section-head">
    <h3 class="section-title">Aliases</h3>
    <span class="muted">Nama model alternatif → target</span>
  </div>
  <form class="form-grid" onsubmit={addAlias}>
    <label class="field">
      <span>Alias</span>
      <input placeholder="model-alias" bind:value={aliasName} />
    </label>
    <label class="field">
      <span>Target</span>
      <input placeholder="provider/model" bind:value={aliasTarget} />
    </label>
    <div class="form-actions">
      <button class="btn btn-primary" type="submit">Simpan alias</button>
    </div>
  </form>
  <div class="table-wrap">
    <table>
      <thead>
        <tr><th>Alias</th><th>Target</th><th>Aksi</th></tr>
      </thead>
      <tbody>
        {#each aliases as alias (alias[0])}
          <tr>
            <td class="mono">{alias[0]}</td>
            <td class="mono">{alias[1]}</td>
            <td>
              <button class="btn btn-small btn-danger" onclick={() => removeAlias(alias[0])}>Hapus</button>
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
</div>
