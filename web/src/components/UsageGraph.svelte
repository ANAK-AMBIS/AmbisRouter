<script lang="ts">
  type Agg = { requests: number; errors: number; latency: number; tokens: number };
  type Node = Agg & { id: string; label: string; kind: 'gateway' | 'provider' | 'model'; x: number; y: number };
  type Edge = { from: string; to: string; weight: number };
  type Drag =
    | { kind: 'pan'; sx: number; sy: number; px: number; py: number }
    | { kind: 'node'; id: string; sx: number; sy: number; x: number; y: number };

  let { events }: { events: any[] } = $props();

  let selected = $state<string | null>(null);
  let offsets = $state<Record<string, [number, number]>>({});
  let pan = $state({ x: 0, y: 0 });
  let zoom = $state(1);
  let drag = $state<Drag | null>(null);

  const num = (v: unknown): number => {
    const n = Number(v);
    return Number.isFinite(n) ? n : 0;
  };
  const str = (v: unknown): string => (v == null ? '' : String(v));
  const blank = (): Agg => ({ requests: 0, errors: 0, latency: 0, tokens: 0 });

  function add(agg: Agg, event: any): void {
    agg.requests += 1;
    agg.errors += num(event.status) >= 400 ? 1 : 0;
    agg.latency += num(event.latency_ms);
    agg.tokens += num(event.prompt_tokens) + num(event.completion_tokens);
  }

  function node(id: string, label: string, kind: Node['kind'], x: number, y: number, agg: Agg): Node {
    return {
      id, label, kind, x, y,
      requests: agg.requests,
      errors: agg.errors,
      latency: agg.requests ? agg.latency / agg.requests : 0,
      tokens: agg.tokens,
    };
  }

  // Pure aggregation, port of build_graph (crates/web/src/app.rs:128).
  const graph = $derived.by(() => {
    const total = blank();
    const providers = new Map<string, Agg>();
    const models = new Map<string, Agg>();
    for (const event of events) {
      add(total, event);
      const provider = str(event.provider);
      const model = str(event.model);
      if (!provider) continue;
      let providerAgg = providers.get(provider);
      if (!providerAgg) {
        providerAgg = blank();
        providers.set(provider, providerAgg);
      }
      add(providerAgg, event);
      if (!model) continue;
      const key = `${provider}\u0000${model}`;
      let modelAgg = models.get(key);
      if (!modelAgg) {
        modelAgg = blank();
        models.set(key, modelAgg);
      }
      add(modelAgg, event);
    }

    const ranked = [...providers.entries()]
      .sort((a, b) => b[1].requests - a[1].requests || a[0].localeCompare(b[0]))
      .slice(0, 12);
    const nodes: Node[] = [node('gateway', 'Gateway', 'gateway', 500, 350, total)];
    const edges: Edge[] = [];
    const count = Math.max(ranked.length, 1);

    ranked.forEach(([name, agg], index) => {
      const angle = -Math.PI / 2 + (index * Math.PI * 2) / count;
      const px = 500 + 250 * Math.cos(angle);
      const py = 350 + 150 * Math.sin(angle);
      const pid = `p:${name}`;
      nodes.push(node(pid, name, 'provider', px, py, agg));
      edges.push({ from: 'gateway', to: pid, weight: agg.requests });

      const picked = [...models.entries()]
        .filter(([key]) => key.startsWith(`${name}\u0000`))
        .map(([key, stats]) => [key.slice(name.length + 1), stats] as [string, Agg])
        .sort((a, b) => b[1].requests - a[1].requests || a[0][0].localeCompare(b[0][0]))
        .slice(0, 6);
      const modelCount = Math.max(picked.length, 1);
      picked.forEach(([label, stats], position) => {
        const theta = angle + (position - (modelCount - 1) / 2) * 0.55;
        const mid = `m:${name}:${label}`;
        nodes.push(node(mid, label, 'model', px + 76 * Math.cos(theta), py + 70 * Math.sin(theta), stats));
        edges.push({ from: pid, to: mid, weight: stats.requests });
      });
    });
    return { nodes, edges };
  });

  const nodeMap = $derived(new Map(graph.nodes.map((n) => [n.id, n] as const)));
  const related = $derived.by(() => {
    const ids = new Set<string>();
    if (selected) {
      ids.add(selected);
      for (const edge of graph.edges) {
        if (edge.from === selected) ids.add(edge.to);
        else if (edge.to === selected) ids.add(edge.from);
      }
    }
    return ids;
  });
  const detail = $derived(selected ? nodeMap.get(selected) : undefined);

  function pos(n?: Node): [number, number] {
    if (!n) return [0, 0];
    const moved = offsets[n.id];
    return moved ? [moved[0], moved[1]] : [n.x, n.y];
  }

  function path(edge: Edge): string {
    const [ax, ay] = pos(nodeMap.get(edge.from));
    const [bx, by] = pos(nodeMap.get(edge.to));
    return `M ${ax.toFixed(1)} ${ay.toFixed(1)} L ${bx.toFixed(1)} ${by.toFixed(1)}`;
  }

  function boardDown(event: PointerEvent) {
    drag = { kind: 'pan', sx: event.clientX, sy: event.clientY, px: pan.x, py: pan.y };
    selected = null;
  }

  function nodeDown(event: PointerEvent, n: Node) {
    event.stopPropagation();
    const [x, y] = pos(n);
    drag = { kind: 'node', id: n.id, sx: event.clientX, sy: event.clientY, x, y };
    selected = n.id;
  }

  function move(event: PointerEvent) {
    if (!drag) return;
    const dx = event.clientX - drag.sx;
    const dy = event.clientY - drag.sy;
    if (drag.kind === 'pan') pan = { x: drag.px + dx, y: drag.py + dy };
    else offsets = { ...offsets, [drag.id]: [drag.x + dx, drag.y + dy] };
  }

  function up() {
    drag = null;
  }

  function wheel(event: WheelEvent) {
    event.preventDefault();
    const step = event.deltaY < 0 ? 1.1 : 1 / 1.1;
    zoom = Math.min(2.4, Math.max(0.45, zoom * step));
  }

  function reset() {
    zoom = 1;
    pan = { x: 0, y: 0 };
    offsets = {};
    selected = null;
  }
</script>

<div class="card graph-card">
  <div class="graph-head">
    <div>
      <h3 class="section-title">Traffic graph</h3>
      <p class="section-sub">Alur request: gateway → provider → model</p>
    </div>
    <div class="graph-tools">
      <button class="graph-btn" type="button" title="Perbesar" aria-label="Perbesar" onclick={() => (zoom = Math.min(2.4, zoom * 1.2))}>+</button>
      <button class="graph-btn" type="button" title="Perkecil" aria-label="Perkecil" onclick={() => (zoom = Math.max(0.45, zoom / 1.2))}>−</button>
      <button class="graph-btn graph-btn-wide" type="button" onclick={reset}>Reset</button>
    </div>
  </div>

  <div
    class="graph-board"
    role="presentation"
    onpointerdown={boardDown}
    onpointermove={move}
    onpointerup={up}
    onpointercancel={up}
    onpointerleave={up}
    onwheel={wheel}
  >
    <div
      class="graph-world"
      style={`transform:translate(${pan.x.toFixed(1)}px,${pan.y.toFixed(1)}px) scale(${zoom})`}
    >
      <svg class="graph-edges" width="1000" height="700" viewBox="0 0 1000 700" aria-hidden="true">
        {#each graph.edges as edge (`${edge.from}>${edge.to}`)}
          <path
            d={path(edge)}
            class={`graph-edge${selected === edge.from || selected === edge.to ? ' active' : ''}`}
            stroke-width={Math.min(6, 1 + Math.sqrt(edge.weight) * 0.6)}
          />
        {/each}
      </svg>
      {#each graph.nodes as n (n.id)}
        {@const p = pos(n)}
        {@const size = Math.round(24 + Math.min(38, Math.sqrt(n.requests)))}
        <button
          type="button"
          class={`graph-node kind-${n.kind}${selected === n.id ? ' selected' : ''}${related.size && !related.has(n.id) ? ' dim' : ''}`}
          style={`left:${p[0].toFixed(1)}px;top:${p[1].toFixed(1)}px;width:${size}px;height:${size}px`}
          onpointerdown={(event) => nodeDown(event, n)}
        >
          <span class="graph-node-label">{n.label}</span>
        </button>
      {/each}
    </div>
  </div>

  <div class="graph-legend">
    <span><i class="graph-dot gateway"></i>Gateway</span>
    <span><i class="graph-dot provider"></i>Provider</span>
    <span><i class="graph-dot model"></i>Model</span>
    <span>Tebal garis = jumlah request</span>
    <span>Drag node · drag kosong = pan · scroll = zoom</span>
  </div>

  <div class="graph-detail">
    {#if detail}
      <div class="graph-detail-head">
        <strong>{detail.label}</strong>
        <span class="badge badge-count">{detail.kind}</span>
      </div>
      <div class="graph-detail-grid">
        <div class="graph-detail-item"><span>Request</span><b>{detail.requests}</b></div>
        <div class="graph-detail-item"><span>Error</span><b>{detail.errors}</b></div>
        <div class="graph-detail-item"><span>Avg latency</span><b>{detail.latency.toFixed(0)} ms</b></div>
        <div class="graph-detail-item"><span>Token</span><b>{detail.tokens}</b></div>
      </div>
    {:else}
      <div class="graph-detail-empty">Klik node untuk melihat statistiknya.</div>
    {/if}
  </div>
</div>
