<script lang="ts">
  import { onMount } from 'svelte';
  import DataTable from '../components/DataTable.svelte';
  import Modal from '../components/Modal.svelte';
  import { api } from '../lib/api';
  import { asString, formatAgo, segment } from '../lib/utils';

  const types = [
    { id: 'http', label: 'Proxy HTTP atau SOCKS5' },
    { id: 'cloudflare', label: 'Relay Cloudflare Workers' },
    { id: 'vercel', label: 'Relay Vercel' },
    { id: 'deno', label: 'Relay Deno Deploy' },
    { id: 'netlify', label: 'Relay Netlify' },
  ];
  const blank = { id: '', name: '', proxyUrl: '', type: 'http', noProxy: '', isActive: true, strictProxy: false };

  let pools = $state<any[]>([]);
  let form = $state({ ...blank });
  let open = $state(false);
  let testing = $state('');
  let error = $state('');

  const fail = (e: unknown) => (error = e instanceof Error ? e.message : String(e));

  async function load() {
    try {
      pools = (await api.get('/proxy-pools?includeUsage=true')).proxyPools ?? [];
    } catch (e) {
      fail(e);
    }
  }
  onMount(load);

  function edit(pool: any) {
    error = '';
    form = { ...blank, ...Object.fromEntries(Object.keys(blank).map((key) => [key, pool?.[key] ?? (blank as any)[key]])) };
    open = true;
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    error = '';
    const { id, ...body } = form;
    try {
      if (id) await api.put(`/proxy-pools/${segment(id)}`, body);
      else await api.post('/proxy-pools', body);
      open = false;
      await load();
    } catch (e) {
      fail(e);
    }
  }

  async function test(pool: any) {
    testing = pool.id;
    error = '';
    try {
      await api.post(`/proxy-pools/${segment(pool.id)}/test`);
      await load();
    } catch (e) {
      fail(e);
    } finally {
      testing = '';
    }
  }

  async function remove(pool: any) {
    error = '';
    try {
      await api.del(`/proxy-pools/${segment(pool.id)}`);
      await load();
    } catch (e) {
      fail(e);
    }
  }

  function status(pool: any): string {
    if (!pool.isActive) return 'Nonaktif';
    if (pool.testStatus === 'active') return `Berfungsi, dites ${formatAgo(Date.parse(pool.lastTestedAt))}`;
    if (pool.testStatus === 'error') return asString(pool.lastError) || 'Gagal dites';
    return 'Belum dites';
  }

  const columns = [
    { key: 'name', label: 'Nama' },
    { key: 'proxyUrl', label: 'Alamat', mono: true },
    { key: 'type', label: 'Jenis', format: (p: any) => types.find((t) => t.id === p.type)?.label ?? p.type },
    { key: 'used', label: 'Dipakai', format: (p: any) => `${p.boundConnectionCount ?? 0} akun` },
    { key: 'status', label: 'Status', format: status },
  ];
</script>

<div class="page-head">
  <div>
    <h2 class="page-title">Proxy Pools</h2>
    <p class="page-sub">Proxy untuk akun tertentu. Pilih proxy tiap akun di menu Providers, pada halaman providernya.</p>
  </div>
  <button class="btn btn-primary" onclick={() => edit(null)}>+ Tambah proxy</button>
</div>

{#if error && !open}<p class="banner">{error}</p>{/if}

<section class="card table-card">
  <DataTable {columns} rows={pools} empty="Belum ada proxy. Tanpa proxy, semua akun tersambung langsung.">
    {#snippet actions(pool)}
      <button class="btn btn-small" disabled={testing !== ''} onclick={() => test(pool)}>
        {testing === pool.id ? 'Mengetes…' : 'Tes'}
      </button>
      <button class="btn btn-small btn-ghost" onclick={() => edit(pool)}>Ubah</button>
      <button class="btn btn-small btn-danger" onclick={() => remove(pool)}>Hapus</button>
    {/snippet}
  </DataTable>
</section>

<Modal title={form.id ? 'Ubah proxy' : 'Tambah proxy'} {open} onclose={() => (open = false)}>
  <form onsubmit={save}>
    <div class="form-grid">
      <label class="field"><span>Nama</span><input required bind:value={form.name} /></label>
      <label class="field">
        <span>Jenis</span>
        <select bind:value={form.type}>{#each types as t (t.id)}<option value={t.id}>{t.label}</option>{/each}</select>
      </label>
      <label class="field field-wide">
        <span>Alamat</span>
        <input
          required
          placeholder={form.type === 'http' ? 'http://user:sandi@host:8080 atau socks5://host:1080' : 'https://relay-anda.example'}
          bind:value={form.proxyUrl}
        />
      </label>
      {#if form.type === 'http'}
        <label class="field field-wide">
          <span>Host yang tidak lewat proxy (pisah koma, boleh kosong)</span>
          <input placeholder="localhost, .internal" bind:value={form.noProxy} />
        </label>
        <label class="field field-wide checkbox-row">
          <input type="checkbox" bind:checked={form.strictProxy} />
          <span>Jangan pernah tersambung langsung. Kalau proxy mati, permintaannya gagal.</span>
        </label>
      {/if}
      <label class="field field-wide checkbox-row">
        <input type="checkbox" bind:checked={form.isActive} /><span>Aktif</span>
      </label>
    </div>
    {#if error}<p class="hint oauth-error">{error}</p>{/if}
    <div class="modal-foot">
      <button class="btn btn-ghost" type="button" onclick={() => (open = false)}>Batal</button>
      <button class="btn btn-primary" type="submit">Simpan</button>
    </div>
  </form>
</Modal>
