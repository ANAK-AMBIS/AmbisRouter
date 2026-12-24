<script lang="ts">
  import { providerLogo } from '../lib/logos';

  // Logo berwarna tampil apa adanya; logo satu warna menjadi mask berwarna teks, supaya terbaca di
  // tema gelap dan terang. Tanpa logo: dua huruf inisial.
  let { id, class: className }: { id: string; class: string } = $props();

  const logo = $derived(providerLogo(id));
  let failed = $state(false);
</script>

{#if !logo || failed}
  <span class="{className} logo-initial" aria-hidden="true">{id.slice(0, 2).toUpperCase()}</span>
{:else}
  <span
    class="{className} logo-plate {logo.plate ? `plate-${logo.plate}` : ''}"
    class:logo-tile={logo.tile}
    aria-hidden="true"
  >
    {#if logo.mono}
      <span class="logo-mono" style="mask-image:url({logo.src});-webkit-mask-image:url({logo.src})"></span>
    {:else}
      <img src={logo.src} alt="" loading="lazy" decoding="async" onerror={() => (failed = true)} />
    {/if}
  </span>
{/if}
