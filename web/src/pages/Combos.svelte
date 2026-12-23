<script lang="ts">
  import { onMount } from 'svelte';
  import Dropdown from '../components/Dropdown.svelte';
  import { data, mutate, ui } from '../lib/stores';
  import { api } from '../lib/api';
  import { segment } from '../lib/utils';

  let formOpen = $state(false);
  let editingId = $state<string | null>(null);
  let name = $state('');
  let kind = $state('');
  let modelsText = $state('');
  let saving = $state(false);
  let available = $state<{ id: string; provider: string }[]>([]);
  let pickerError = $state('');

  const pickerOptions = $derived(
    available.map((m) => ({ value: m.id, label: m.id, group: m.provider })),
  );

  onMount(() => {
    (async () => {
      try {
        const result = await api.plainGet('v1/models');
        const list = Array.isArray(result?.data)
          ? result.data
              .map((item: any) => {
                const id = item?.id ? String(item.id) : '';
                if (!id) return null;
                const slash = id.indexOf('/');
                return { id, provider: slash > 0 ? id.slice(0, slash) : 'lain' };
              })
              .filter(Boolean)
          : [];
        available = list;
      } catch {
        pickerError = 'Gagal memuat daftar model.';
      }
    })();
  });

  function pickModel(id: string) {
    if (!id) return;
    const list = modelsText
      .split(',')
      .map((m) => m.trim())
      .filter(Boolean);
    if (!list.includes(id)) list.push(id);
    modelsText = list.join(', ');
  }

  function removeModel(id: string) {
    modelsText = modelsText
      .split(',')
      .map((m) => m.trim())
      .filter(Boolean)
      .filter((m) => m !== id)
      .join(', ');
  }

  const modelChips = $derived(
    modelsText
      .split(',')
      .map((m) => m.trim())
      .filter(Boolean),
  );

  const combos = $derived(
    $data.combos.filter((c) => {
      const q = $ui.query.trim().toLowerCase();
      return !q || c.name.toLowerCase().includes(q) || c.models.some((m) => m.toLowerCase().includes(q));
    }),
  );

  function openCreate() {
    editingId = null;
    name = '';
    kind = '';
    modelsText = '';
    formOpen = true;
  }

  function openEdit(c: any) {
    editingId = c.id;
    name = c.name;
    kind = c.kind ?? 'llm';
    modelsText = (c.models ?? []).join(', ');
    formOpen = true;
  }

  function closeForm() {
    formOpen = false;
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    const title = name.trim();
    const models = modelsText
      .split(',')
      .map((m) => m.trim())
      .filter(Boolean);
    if (!title || models.length === 0) return;

    saving = true;
    try {
      if (editingId) {
        await mutate('del', `/combos/${segment(editingId)}`, {});
      }
      await mutate('post', '/combos', {
        ...(editingId ? { id: editingId } : {}),
        name: title,
        kind: kind.trim(),
        models,
      });
      closeForm();
      editingId = null;
      name = '';
      kind = '';
      modelsText = '';
    } catch {
      // mutate already sets ui.error
    } finally {
      saving = false;
    }
  }

  async function move(id: string, delta: number) {
    const list = $data.combos.slice();
    const pos = list.findIndex((c) => c.id === id);
    const target = pos + delta;
    if (pos < 0 || target < 0 || target >= list.length) return;

    [list[pos], list[target]] = [list[target], list[pos]];
    saving = true;
    try {
      // ponytail: API belum punya PUT /combos/{id}; DELETE semua lalu POST ulang
      // supaya urutan tersimpan di Vec. Add when endpoint reorder ada.
      for (const c of list) await mutate('del', `/combos/${segment(c.id)}`, {});
      for (const c of list) await mutate('post', '/combos', c);
    } catch {
      // mutate already sets ui.error
    } finally {
      saving = false;
    }
  }

  async function remove(c: any) {
    try {
      await mutate('del', `/combos/${segment(c.id)}`, {});
    } catch {
      // mutate already sets ui.error
    }
  }
</script>

<div class="page">
  <div class="page-head">
    <div>
      <h2 class="page-title">Combo &amp; Vision Adapter</h2>
      <p class="page-sub">Rantai fallback model untuk Cursor / Claude.</p>
    </div>
    <button class="btn btn-primary" onclick={openCreate}>+ Buat combo</button>
  </div>

  <div class="combo-banner">
    <span class="banner-icon">i</span>
    <div>
      <strong>Cursor / Claude Default</strong>
      <p>Susun model ids berurutan; yang gagal otomatis lanjut ke model berikutnya.</p>
    </div>
  </div>

  <form class="card form-card" class:hidden={!formOpen} onsubmit={submit}>
    <label class="field"><span>Nama</span><input placeholder="cursor-default" bind:value={name} /></label>
    <label class="field"><span>Kind</span><input placeholder="llm" bind:value={kind} /></label>
    <label class="field field-wide">
      <span>Models (pisah koma)</span>
      <div class="combo-picker">
        <Dropdown
          options={pickerOptions}
          onselect={pickModel}
          placeholder={pickerError || '— tambah dari model tersedia —'}
        />
      </div>
      {#if modelChips.length}
        <div class="chips">
          {#each modelChips as m (m)}
            <span class="chip">
              {m}
              <button type="button" class="chip-x" aria-label="Hapus {m}" onclick={() => removeModel(m)}>×</button>
            </span>
          {/each}
        </div>
      {/if}
      <textarea rows="3" placeholder="openai/gpt-4o, anthropic/claude-sonnet" bind:value={modelsText}></textarea>
      <span class="hint">Pilih dari dropdown untuk mengisi model yang sudah tersedia; atau ketik manual.</span>
    </label>
    <div class="form-actions">
      <button class="btn btn-ghost" type="button" onclick={closeForm}>Batal</button>
      <button class="btn btn-primary" type="submit" disabled={saving}>
        {saving ? 'menyimpan…' : 'Simpan combo'}
      </button>
    </div>
  </form>

  <div class="combo-toolbar">
    <span class="muted">{saving ? 'menyimpan…' : `${$data.combos.length} combo tersimpan`}</span>
    <span class="badge badge-cookie">fallback — urutan penting</span>
  </div>

  {#if saving}<div class="status">menyimpan…</div>{/if}

  <div class="combo-grid">
    {#each combos as c (c.id)}
      <div class="combo-card" class:hidden={saving}>
        <div class="combo-head">
          <div>
            <div class="combo-name">{c.name}</div>
            <div class="combo-kind">{c.kind ?? 'llm'}</div>
          </div>
          <div class="combo-actions">
            <button class="btn-icon" title="Naik" aria-label="Naik" disabled={saving} onclick={() => move(c.id, -1)}>↑</button>
            <button class="btn-icon" title="Turun" aria-label="Turun" disabled={saving} onclick={() => move(c.id, 1)}>↓</button>
            <button class="btn-icon" title="Edit" aria-label="Edit" disabled={saving} onclick={() => openEdit(c)}>✎</button>
            <button class="btn-icon btn-danger" title="Hapus" aria-label="Hapus" disabled={saving} onclick={() => remove(c)}>×</button>
          </div>
        </div>
        <div class="chips">
          {#each c.models as m (m)}<span class="chip">{m}</span>{/each}
        </div>
      </div>
    {/each}
  </div>
</div>
