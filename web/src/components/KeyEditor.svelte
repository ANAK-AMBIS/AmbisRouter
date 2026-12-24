<script lang="ts">
  import { onMount } from 'svelte';
  import { api } from '../lib/api';
  import { changes, formError, formFrom, RESETS, type KeyRow } from '../lib/keys';
  import { mutate } from '../lib/stores';
  import { segment } from '../lib/utils';
  import Modal from './Modal.svelte';

  let { row, onclose }: { row: KeyRow; onclose: () => void } = $props();

  // Komponen dibuat ulang untuk tiap key, jadi isian awalnya cukup dibaca sekali.
  // svelte-ignore state_referenced_locally
  let form = $state(formFrom(row));
  let models = $state<string[]>([]);
  let entry = $state('');
  let error = $state('');
  let saving = $state(false);

  onMount(async () => {
    try {
      const list = await api.plainGet('v1/models');
      models = (list?.data ?? []).map((m: { id: string }) => m.id);
    } catch {
      // Daftar hanya membantu mengetik; nama model tetap bisa diisi sendiri.
    }
  });

  function add() {
    const name = entry.trim();
    if (name && !form.allow.some((m) => m.toLowerCase() === name.toLowerCase())) form.allow.push(name);
    entry = '';
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (form.restricted) add();
    error = formError(form, row);
    if (error) return;
    const body = changes(form, row);
    if (!Object.keys(body).length) return onclose();
    saving = true;
    try {
      await mutate('put', `/keys/${segment(row.id)}`, body);
      onclose();
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      saving = false;
    }
  }
</script>

<Modal title="Atur API key" open {onclose}>
  <form class="form-grid" onsubmit={save}>
    <label class="field">
      <span>Nama</span>
      <input maxlength="100" bind:value={form.name} />
    </label>
    <label class="field">
      <span>Berlaku sampai</span>
      <input type="date" bind:value={form.expires} />
    </label>
    <label class="field field-wide">
      <span>Catatan</span>
      <input maxlength="500" placeholder="Opsional" bind:value={form.note} />
    </label>

    <label class="field">
      <span>Batas pemakaian</span>
      <select bind:value={form.mode}>
        <option value="none">Tanpa batas</option>
        <option value="usd">Dolar</option>
        <option value="tokens">Token</option>
      </select>
    </label>
    {#if form.mode !== 'none'}
      <label class="field">
        <span>{form.mode === 'usd' ? 'Jumlah dolar' : 'Jumlah token'}</span>
        <input type="number" min="0" step={form.mode === 'usd' ? '0.01' : '1'} bind:value={form.amount} />
      </label>
      <label class="field">
        <span>Dihitung ulang</span>
        <select bind:value={form.reset}>
          {#each RESETS as option (option.value)}<option value={option.value}>{option.label}</option>{/each}
        </select>
      </label>
      {#if form.mode === 'usd'}
        <p class="hint field-wide">Dolar dihitung dari harga API resmi, termasuk untuk akun langganan.</p>
      {/if}
    {/if}

    <label class="field field-wide">
      <span>Model yang boleh dipakai</span>
      <select value={String(form.restricted)} onchange={(e) => (form.restricted = e.currentTarget.value === 'true')}>
        <option value="false">Semua model</option>
        <option value="true">Hanya yang dipilih</option>
      </select>
    </label>
    {#if form.restricted}
      <div class="field field-wide">
        <span>Tambah model atau combo</span>
        <div class="key-model">
          <input
            list="key-models"
            aria-label="Nama model atau combo"
            placeholder="openai/gpt-4o"
            bind:value={entry}
            onkeydown={(e) => {
              if (e.key !== 'Enter') return;
              e.preventDefault();
              add();
            }}
          />
          <button class="btn btn-ghost" type="button" onclick={add}>Tambah</button>
        </div>
        <datalist id="key-models">{#each models as id (id)}<option value={id}></option>{/each}</datalist>
        <div class="chips">
          {#each form.allow as id, i (id)}
            <span class="chip">
              {id}
              <button type="button" class="chip-x" aria-label="Hapus {id}" onclick={() => form.allow.splice(i, 1)}>×</button>
            </span>
          {:else}
            <span class="hint">Belum ada. Key ini akan ditolak untuk semua model.</span>
          {/each}
        </div>
      </div>
    {/if}

    {#if error}<p class="banner field-wide" role="alert">{error}</p>{/if}
    <div class="form-actions field-wide">
      <button class="btn btn-ghost" type="button" onclick={onclose}>Batal</button>
      <button class="btn btn-primary" type="submit" disabled={saving}>Simpan</button>
    </div>
  </form>
</Modal>
