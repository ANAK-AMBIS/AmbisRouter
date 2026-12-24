<script lang="ts">
  import { onMount } from 'svelte';
  import ProviderLogo from '../components/ProviderLogo.svelte';
  import { api } from '../lib/api';
  import { data, ui } from '../lib/stores';

  interface Tool {
    id: string;
    name: string;
    installed: boolean;
    state: 'off' | 'connected' | 'stale' | 'error';
    model: string;
    quick: string;
    files: string[];
    error: string | null;
  }

  // Logo alat memakai logo provider yang mereknya sama.
  const logos: Record<string, string> = { claude: 'claude', codex: 'codex', opencode: 'opencode', cline: 'cline', copilot: 'github' };
  const after: Record<string, string> = {
    claude: 'Buka ulang Claude Code supaya pengaturannya dibaca.',
    codex: 'Buka ulang Codex supaya pengaturannya dibaca.',
    opencode: 'Buka ulang OpenCode supaya pengaturannya dibaca.',
    cline: 'Tutup Cline sebelum mengatur, lalu buka lagi. Cline yang sedang berjalan bisa menimpa pengaturannya.',
    copilot: 'Muat ulang VS Code, lalu pilih model AmbisRouter di daftar model Copilot Chat.',
  };
  const badges: Record<Tool['state'], [string, string]> = {
    off: ['Belum tersambung', ''],
    connected: ['Tersambung', 'badge-live'],
    stale: ['Perlu disambung ulang', 'badge-warn'],
    error: ['Config tidak terbaca', 'badge-error'],
  };

  let tools = $state<Tool[]>([]);
  let baseUrl = $state('');
  let models = $state<string[]>([]);
  let model = $state<Record<string, string>>({});
  let quick = $state('');
  let busy = $state('');
  let notes = $state<Record<string, { text: string; bad: boolean }>>({});

  const choices = $derived([...new Set([...$data.combos.map((c) => c.name), ...models])]);
  const usable = $derived($data.connections.some((c) => c.is_active));

  const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

  onMount(async () => {
    try {
      const answer = await api.get('/cli-tools');
      baseUrl = answer.baseUrl;
      tools = answer.tools;
      model = Object.fromEntries(tools.map((tool) => [tool.id, tool.model]));
      quick = tools.find((tool) => tool.id === 'claude')?.quick ?? '';
    } catch (e) {
      ui.update((u) => ({ ...u, error: message(e) }));
    }
    try {
      const answer = await api.plainGet('v1/models');
      models = (answer?.data ?? []).map((item: any) => String(item.id));
    } catch {
      // Nama model tetap bisa diketik sendiri.
    }
  });

  async function run(tool: Tool, action: 'apply' | 'restore') {
    busy = tool.id;
    try {
      const body = action === 'apply' ? { model: model[tool.id], ...(tool.id === 'claude' ? { haiku: quick } : {}) } : {};
      const answer = await api.post(`/cli-tools/${tool.id}/${action}`, body);
      tools = tools.map((t) => (t.id === tool.id ? answer.tool : t));
      const text = action === 'apply' ? `Tersambung. ${after[tool.id]}` : 'Pengaturan lama sudah dikembalikan.';
      notes = { ...notes, [tool.id]: { text, bad: false } };
    } catch (e) {
      notes = { ...notes, [tool.id]: { text: message(e), bad: true } };
    } finally {
      busy = '';
    }
  }
</script>

<div class="page-head">
  <div>
    <h2 class="page-title">CLI Tools</h2>
    <p class="page-sub">
      Arahkan alat coding di komputer ini ke <span class="mono">{baseUrl || 'router ini'}</span>. Pengaturan lama
      dicadangkan dan bisa dikembalikan.
    </p>
  </div>
</div>

{#if !usable}
  <p class="banner">Belum ada akun provider yang aktif. Tambahkan dulu di menu Providers supaya ada model yang bisa dipakai.</p>
{/if}

<datalist id="model-choices">{#each choices as name (name)}<option value={name}></option>{/each}</datalist>

<div class="tool-list">
  {#each tools as tool (tool.id)}
    {@const [label, tone] = badges[tool.state]}
    <section class="card">
      <div class="tool-head">
        <ProviderLogo id={logos[tool.id] ?? tool.id} class="p-avatar" />
        <div class="p-info">
          <div class="p-name">{tool.name}</div>
          <div class="p-meta">
            <span class="badge {tone}">{label}</span>
            {#if !tool.installed}<span class="badge">Tidak ditemukan di komputer ini</span>{/if}
          </div>
        </div>
        {#if tool.state === 'connected' || tool.state === 'stale'}
          <button class="btn btn-ghost" disabled={busy !== ''} onclick={() => run(tool, 'restore')}>
            Kembalikan yang lama
          </button>
        {/if}
      </div>

      {#if tool.error}<p class="hint oauth-error">{tool.error}</p>{/if}

      <form
        class="tool-form"
        onsubmit={(event) => {
          event.preventDefault();
          void run(tool, 'apply');
        }}
      >
        <label class="field">
          <span>Model atau combo</span>
          <input list="model-choices" placeholder="Pilih atau ketik nama model" required bind:value={model[tool.id]} />
        </label>
        <button class="btn btn-primary" disabled={busy !== ''}>
          {busy === tool.id ? 'Menyimpan…' : tool.state === 'off' || tool.state === 'error' ? 'Sambungkan' : 'Simpan'}
        </button>
        {#if tool.id === 'claude'}
          <label class="field">
            <span>Model cepat untuk tugas kecil (boleh kosong)</span>
            <input list="model-choices" placeholder="Sama dengan model di atas" bind:value={quick} />
          </label>
        {/if}
      </form>

      {#if notes[tool.id]}
        <p class="hint" class:oauth-error={notes[tool.id].bad} role="status">{notes[tool.id].text}</p>
      {/if}
      <details class="tool-more">
        <summary>File yang diubah</summary>
        <ul>{#each tool.files as file (file)}<li class="mono">{file}</li>{/each}</ul>
      </details>
    </section>
  {/each}
</div>
