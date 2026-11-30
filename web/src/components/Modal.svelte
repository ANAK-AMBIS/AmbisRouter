<script lang="ts">
  import { onMount } from 'svelte';

  let {
    title,
    open = false,
    onclose = () => {},
    children,
  }: { title: string; open?: boolean; onclose?: () => void; children?: any } = $props();

  function key(event: KeyboardEvent) {
    if (event.key === 'Escape' && open) onclose();
  }
  onMount(() => {
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  });
</script>

{#if open}
  <div
    class="modal-backdrop"
    onclick={onclose}
    onkeydown={(e) => e.key === 'Escape' && onclose()}
    role="presentation"
    tabindex="-1"
  >
    <div
      class="modal"
      onclick={(e) => e.stopPropagation()}
      onkeydown={(e) => e.stopPropagation()}
      role="dialog"
      aria-modal="true"
      aria-label={title}
      tabindex="-1"
    >
      <div class="modal-head">
        <h3>{title}</h3>
        <button class="modal-close" onclick={onclose} aria-label="Tutup">×</button>
      </div>
      <div class="modal-body">{@render children?.()}</div>
    </div>
  </div>
{/if}
