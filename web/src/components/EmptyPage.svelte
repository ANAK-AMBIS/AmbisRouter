<script lang="ts">
  let { title, text, tag = 'Belum tersedia di build Rust' }: { title: string; text: string; tag?: string } = $props();
</script>

<div class="empty-state">
  <div class="empty-art"><i class="art-bar"></i><i class="art-bar"></i><i class="art-bar"></i><i class="art-dot"></i></div>
  <h3 class="empty-title">{title}</h3>
  <p class="empty-text">{text}</p>
  <span class="empty-tag">{tag}</span>
</div>
