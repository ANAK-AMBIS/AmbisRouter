<script lang="ts">
  import ProviderLogo from '../components/ProviderLogo.svelte';
  import QuotaRows from '../components/QuotaRows.svelte';
  import { api } from '../lib/api';
  import { PRESETS } from '../lib/catalog.generated';
  import type { QuotaAnswer } from '../lib/router';
  import { data, filtering } from '../lib/stores';
  import { segment } from '../lib/utils';

  let answers = $state<Record<string, QuotaAnswer>>({});
  let busy = $state(false);

  const providerName = (id: string) => PRESETS.find((p) => p.id === id)?.name ?? id;
  const accounts = $derived($data.connections.filter((c: any) => c.hasQuota && c.is_active) as any[]);
  const shown = $derived(
    accounts.filter((c) => `${c.provider} ${c.name ?? ''} ${c.email ?? ''}`.toLowerCase().includes($filtering)),
  );

  async function load(fresh: boolean) {
    busy = true;
    // Server menyimpan jawaban sebentar, jadi membuka halaman ini tidak membanjiri provider.
    await Promise.all(
      accounts.map(async (c) => {
        try {
          answers[c.id] = await api.get(`/usage/${segment(c.id)}${fresh ? '?refresh=1' : ''}`);
        } catch (e) {
          answers[c.id] = { message: e instanceof Error ? e.message : 'Kuota gagal diperiksa.' };
        }
      }),
    );
    busy = false;
  }

  // Daftar akun bisa datang setelah halaman ini terbuka.
  let asked = '';
  $effect(() => {
    const ids = accounts.map((c) => c.id).join();
    if (ids && ids !== asked) {
      asked = ids;
      void load(false);
    }
  });
</script>

<div class="page-head">
  <div>
    <h2 class="page-title">Quota Tracker</h2>
    <p class="page-sub">Sisa kuota tiap akun, langsung dari providernya.</p>
  </div>
  <button class="btn" disabled={busy || !accounts.length} onclick={() => load(true)}>
    {busy ? 'Memeriksa…' : 'Periksa lagi'}
  </button>
</div>

{#if !accounts.length}
  <section class="card">
    <h3 class="section-title">Belum ada akun yang kuotanya bisa diperiksa</h3>
    <p class="hint">
      Yang bisa: Claude, Codex, GitHub Copilot, Kiro, Gemini CLI, CodeBuddy, GLM, Kimi, MiniMax, DeepSeek, OpenCode Go,
      dan Command Code. Tambahkan akunnya di menu Providers.
    </p>
  </section>
{/if}

<div class="cards-two">
  {#each shown as c (c.id)}
    <section class="card">
      <div class="tool-head">
        <ProviderLogo id={c.provider} class="p-avatar" />
        <div class="p-info">
          <div class="p-name">{c.name || c.email || providerName(c.provider)}</div>
          <div class="muted">{providerName(c.provider)}{answers[c.id]?.plan ? ` · ${answers[c.id].plan}` : ''}</div>
        </div>
      </div>
      {#if answers[c.id]}
        <QuotaRows answer={answers[c.id]} />
      {:else}
        <p class="hint">Bertanya ke provider…</p>
      {/if}
    </section>
  {/each}
</div>
