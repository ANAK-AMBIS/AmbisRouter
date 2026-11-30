<script lang="ts">
  import { onMount } from 'svelte';

  export type Option = { value: string; label: string; group?: string };
  let {
    options,
    value = $bindable(''),
    onselect = (_value: string) => {},
    placeholder = 'Pilih…',
    wide = false,
  }: {
    options: Option[];
    value?: string;
    onselect?: (value: string) => void;
    placeholder?: string;
    wide?: boolean;
  } = $props();

  let open = $state(false);
  const groups = $derived(
    options.reduce<Record<string, Option[]>>((acc, option) => {
      const key = option.group ?? '';
      (acc[key] ||= []).push(option);
      return acc;
    }, {}),
  );
  const chosen = $derived(options.find((o) => o.value === value));

  function choose(option: Option) {
    value = option.value;
    open = false;
    onselect(option.value);
  }
  function key(event: KeyboardEvent) {
    if (event.key === 'Escape') open = false;
  }
  onMount(() => {
    window.addEventListener('keydown', key);
    return () => window.removeEventListener('keydown', key);
  });
</script>

<div class="dropdown" class:chat-model={wide}>
  <button class="dd-trigger" class:open aria-haspopup="listbox" aria-expanded={open} onclick={() => (open = !open)}>
    <span class="dd-value">{chosen?.label ?? placeholder}</span>
    <span class="dd-chevron">⌄</span>
  </button>
  {#if open}
    <div class="dd-scrim" onclick={() => (open = false)} role="presentation"></div>
    <div class="dd-menu" role="listbox">
      {#each Object.entries(groups) as [group, items]}
        {#if group}<div class="dd-group">{group}</div>{/if}
        {#each items as option}
          <button
            class="dd-option"
            class:active={option.value === value}
            role="option"
            aria-selected={option.value === value}
            onclick={() => choose(option)}
          >{option.label}</button>
        {/each}
      {/each}
    </div>
  {/if}
</div>
