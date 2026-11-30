<script lang="ts">
  import { onMount } from 'svelte';
  import Dropdown from '../components/Dropdown.svelte';
  import { api } from '../lib/api';

  type Msg = { role: string; content: string };
  type Thread = { id: number; title: string; messages: Msg[] };

  let models = $state<string[]>([]);
  let model = $state('');
  let threads = $state<Thread[]>([{ id: 0, title: 'New chat', messages: [] }]);
  let activeId = $state(0);
  let nextId = 1;
  let draft = $state('');
  let busy = $state(false);
  let chatError = $state('');

  const options = $derived(models.map((id) => ({ value: id, label: id, group: '' })));
  const active = $derived(threads.find((thread) => thread.id === activeId));
  const messages = $derived(active?.messages ?? []);

  onMount(() => {
    (async () => {
      try {
        // api.plainGet prepends '/', so pass path without leading slash.
        const result = await api.plainGet('v1/models');
        const list: string[] = Array.isArray(result?.data)
          ? result.data.map((item: any) => str(item?.id)).filter(Boolean)
          : [];
        models = list;
        if (list.length) model = list[0];
        else chatError = 'Belum ada model. Tambah koneksi provider dulu.';
      } catch (e) {
        chatError = `Gagal memuat model: ${e instanceof Error ? e.message : String(e)}`;
      }
    })();
  });

  function str(v: unknown): string {
    return v == null ? '' : String(v);
  }

  function newChat() {
    const id = nextId++;
    threads.push({ id, title: 'New chat', messages: [] });
    activeId = id;
    draft = '';
    chatError = '';
  }

  async function send(event: SubmitEvent) {
    event.preventDefault();
    const text = draft.trim();
    const selected = model;
    if (!text || !selected || busy) return;

    const threadId = activeId;
    const thread = threads.find((t) => t.id === threadId);
    const history: Msg[] = [
      ...messages.map((m) => ({ role: m.role, content: m.content })),
      { role: 'user', content: text },
    ];
    if (thread) {
      if (thread.messages.length === 0) thread.title = [...text].slice(0, 28).join('');
      thread.messages.push({ role: 'user', content: text });
    }
    draft = '';
    chatError = '';
    busy = true;

    try {
      const result = await api.plainPost('v1/chat/completions', {
        model: selected,
        messages: history,
        stream: false,
        temperature: 0.7,
      });
      const content = str(result?.choices?.[0]?.message?.content ?? '(respons kosong)');
      threads.find((t) => t.id === threadId)?.messages.push({ role: 'assistant', content });
    } catch (e) {
      chatError = e instanceof Error ? e.message : String(e);
      threads.find((t) => t.id === threadId)?.messages.push({
        role: 'assistant',
        content: '(gagal memanggil model)',
      });
    } finally {
      busy = false;
    }
  }
</script>

<div class="chat-layout">
  <aside class="chat-side">
    <button class="chat-new" type="button" onclick={newChat}>+ New chat</button>
    <div class="chat-history">
      {#each threads as thread (thread.id)}
        <button
          class="chat-item"
          class:active={thread.id === activeId}
          type="button"
          onclick={() => (activeId = thread.id)}
        >
          <span class="chat-item-glyph">◌</span>
          <span class="chat-item-title">{thread.title}</span>
        </button>
      {/each}
    </div>
    <div class="chat-side-foot">Playground · lokal</div>
  </aside>

  <div class="chat-main">
    <div class="chat-head">
      <Dropdown options={options} bind:value={model} placeholder="— pilih model —" wide />
      <span class="badge badge-live">OpenAI-compatible /v1</span>
    </div>

    <div class="chat-messages">
      {#if messages.length === 0}
        <div class="chat-welcome">
          <div class="chat-welcome-mark">A</div>
          <h3>Playground</h3>
          <p>Coba route /v1/chat/completions lewat model yang aktif.</p>
        </div>
      {:else}
        {#each messages as msg, i (`${i}:${msg.role}`)}
          <div class="chat-msg" class:user={msg.role === 'user'} class:assistant={msg.role !== 'user'}>
            <div class="chat-avatar">{msg.role === 'user' ? 'You' : 'A'}</div>
            <div class="chat-bubble">{msg.content}</div>
          </div>
        {/each}
      {/if}
    </div>

    <form class="composer" onsubmit={send}>
      <textarea placeholder="Kirim pesan..." bind:value={draft}></textarea>
      <button class="send-btn" type="submit" disabled={busy}>{busy ? '…' : '↑'}</button>
    </form>
    <div class="chat-note" class:hidden={!chatError}>{chatError}</div>
  </div>
</div>
