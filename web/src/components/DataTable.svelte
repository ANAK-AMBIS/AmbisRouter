<script lang="ts" generics="T extends Record<string, any>">
  let {
    columns,
    rows,
    rowKey = (row: T, i: number) => String(row.id ?? i),
    empty = 'Tidak ada data.',
    actions,
  }: {
    columns: { key: string; label: string; format?: (row: T) => string; mono?: boolean }[];
    rows: T[];
    rowKey?: (row: T, i: number) => string;
    empty?: string;
    actions?: (row: T) => any;
  } = $props();
</script>

<div class="table-wrap">
  <table>
    <thead>
      <tr>
        {#each columns as column}<th>{column.label}</th>{/each}
        {#if actions}<th style="width:1%"></th>{/if}
      </tr>
    </thead>
    <tbody>
      {#each rows as row, i (rowKey(row, i))}
        <tr>
          {#each columns as column}
            <td class:mono={column.mono}>{column.format ? column.format(row) : row[column.key] ?? ''}</td>
          {/each}
          {#if actions}<td><div class="row-actions">{@render actions(row)}</div></td>{/if}
        </tr>
      {/each}
      {#if rows.length === 0}
        <tr><td colspan={columns.length + (actions ? 1 : 0)} class="muted">{empty}</td></tr>
      {/if}
    </tbody>
  </table>
</div>
