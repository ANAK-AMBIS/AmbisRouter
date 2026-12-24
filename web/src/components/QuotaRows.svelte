<script lang="ts">
  import { quotaRows, type QuotaAnswer } from '../lib/router';

  let { answer }: { answer: QuotaAnswer } = $props();
  const rows = $derived(quotaRows(answer.quotas));
</script>

{#if answer.message}<p class="hint">{answer.message}</p>{/if}
{#if rows.length}
  <div class="quota-rows">
    {#each rows as row (row.name)}
      <div>
        <div class="quota-line"><span>{row.name}</span><span>{row.text}</span></div>
        {#if row.left !== null}
          <div class="quota-bar" role="progressbar" aria-label="Sisa {row.name}" aria-valuenow={row.left}>
            <i class:low={row.left < 25} class:empty={row.left < 5} style="width:{row.left}%"></i>
          </div>
        {/if}
      </div>
    {/each}
  </div>
{/if}
