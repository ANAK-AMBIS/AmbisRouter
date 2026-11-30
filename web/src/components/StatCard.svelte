<script lang="ts">
  let { label, value, foot = '' }: { label: string; value: string; foot?: string } = $props();
</script>

<div class="stat-card">
  <div class="stat-label">{label}</div>
  <div class="stat-value">{value}</div>
  {#if foot}<div class="stat-foot">{foot}</div>{/if}
</div>
