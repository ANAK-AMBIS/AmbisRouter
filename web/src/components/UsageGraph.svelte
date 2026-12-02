<script lang="ts">
  // Solar-system view of usage:
  //   sun = AmbisRouter, planets = providers, moons = models.
  //   size = tokens (sqrt scale), orbit rank = requests (busier = closer),
  //   orbit speed = latency (slower = higher latency), red aura = error rate.
  type Agg = { requests: number; errors: number; latency: number; tokens: number };
  type Stats = { requests: number; errors: number; latency: number; tokens: number };
  type Moon = Stats & { id: string; label: string; r: number; orbit: number; phase: number; speed: number };
  type Planet = Stats & {
    id: string; label: string; r: number; orbit: number; phase: number; speed: number; moons: Moon[];
  };

  let { events }: { events: any[] } = $props();

  const MAX_PROVIDERS = 12;
  const MAX_MODELS = 6;
  const SUN_R = 34;
  const PLANET_R: [number, number] = [9, 30];
  const MOON_R: [number, number] = [2.5, 7];
  const GAP = 18;

  let selected = $state<string | null>(null);
  let hovered = $state<string | null>(null);
  let playing = $state(true);
  let reduced = $state(false);
  let t = $state(0);
  let pan = $state({ x: 0, y: 0 });
  let zoom = $state(1);
  let drag = $state<{ sx: number; sy: number; px: number; py: number } | null>(null);

  const num = (v: unknown): number => {
    const n = Number(v);
    return Number.isFinite(n) ? n : 0;
  };
  const str = (v: unknown): string => (v == null ? '' : String(v));
  const blank = (): Agg => ({ requests: 0, errors: 0, latency: 0, tokens: 0 });
  const fmt = (n: number): string => n.toLocaleString('id-ID');

  function add(agg: Agg, event: any): void {
    agg.requests += 1;
    agg.errors += num(event.status) >= 400 ? 1 : 0;
    agg.latency += num(event.latency_ms);
    agg.tokens += num(event.prompt_tokens) + num(event.completion_tokens);
  }
  function merge(into: Agg, from: Agg): void {
    into.requests += from.requests;
    into.errors += from.errors;
    into.latency += from.latency;
    into.tokens += from.tokens;
  }
  function stats(agg: Agg): Stats {
    return {
      requests: agg.requests,
      errors: agg.errors,
      latency: agg.requests ? agg.latency / agg.requests : 0,
      tokens: agg.tokens,
    };
  }
  const byRequests = (a: [string, Agg], b: [string, Agg]) =>
    b[1].requests - a[1].requests || a[0].localeCompare(b[0]);

  /** Keep the top `limit` entries and fold the rest into "Lainnya" so totals stay honest. */
  function topWithRest(entries: [string, Agg][], limit: number): [string, Agg][] {
    const sorted = [...entries].sort(byRequests);
    if (sorted.length <= limit) return sorted;
    const kept = sorted.slice(0, limit - 1);
    const rest = blank();
    for (const [, agg] of sorted.slice(limit - 1)) merge(rest, agg);
    kept.push(['Lainnya', rest]);
    return kept;
  }

  const scale = (value: number, max: number, [lo, hi]: [number, number]): number =>
    max > 0 ? lo + (hi - lo) * Math.sqrt(value / max) : lo;
  // Stable pseudo-random start angle per name so the layout doesn't jump between renders.
  function phaseOf(key: string): number {
    let h = 2166136261;
    for (let i = 0; i < key.length; i++) h = Math.imul(h ^ key.charCodeAt(i), 16777619);
    return ((h >>> 0) / 4294967296) * Math.PI * 2;
  }

  const system = $derived.by(() => {
    const total = blank();
    const providers = new Map<string, Agg>();
    const models = new Map<string, Map<string, Agg>>();
    for (const event of events) {
      add(total, event);
      const provider = str(event.provider);
      if (!provider) continue;
      let pAgg = providers.get(provider);
      if (!pAgg) providers.set(provider, (pAgg = blank()));
      add(pAgg, event);
      const model = str(event.model);
      if (!model) continue;
      let modelMap = models.get(provider);
      if (!modelMap) models.set(provider, (modelMap = new Map()));
      let mAgg = modelMap.get(model);
      if (!mAgg) modelMap.set(model, (mAgg = blank()));
      add(mAgg, event);
    }

    const ranked = topWithRest([...providers.entries()], MAX_PROVIDERS);
    const maxTokens = Math.max(0, ...ranked.map(([, a]) => a.tokens));
    const maxLatency = Math.max(0, ...ranked.map(([, a]) => (a.requests ? a.latency / a.requests : 0)));

    // Pass 1: radii and moons; Pass 2: orbit distances (rank-based, collision-free).
    let cursor = SUN_R + 26;
    const planets: Planet[] = ranked.map(([name, agg]) => {
      const id = `p:${name}`;
      const s = stats(agg);
      const r = scale(agg.tokens, maxTokens, PLANET_R);

      const modelEntries =
        name === 'Lainnya'
          ? []
          : topWithRest([...(models.get(name)?.entries() ?? [])], MAX_MODELS);
      const maxModelTokens = Math.max(0, ...modelEntries.map(([, a]) => a.tokens));
      const maxModelLatency = Math.max(0, ...modelEntries.map(([, a]) => (a.requests ? a.latency / a.requests : 0)));
      let moonCursor = r + 6;
      const moons: Moon[] = modelEntries.map(([label, mAgg]) => {
        const ms = stats(mAgg);
        const mr = scale(mAgg.tokens, maxModelTokens, MOON_R);
        const orbit = moonCursor + mr;
        moonCursor = orbit + mr + 4;
        const rel = maxModelLatency > 0 ? ms.latency / maxModelLatency : 0;
        return {
          ...ms, id: `m:${name}:${label}`, label, r: mr, orbit,
          phase: phaseOf(`${name}/${label}`), speed: 0.5 + 0.9 * (1 - rel),
        };
      });
      const reach = moons.length ? moonCursor : r;

      const orbit = cursor + reach;
      cursor = orbit + reach + GAP;
      const rel = maxLatency > 0 ? s.latency / maxLatency : 0;
      return { ...s, id, label: name, r, orbit, phase: phaseOf(name), speed: 0.06 + 0.22 * (1 - rel), moons };
    });

    return { sun: stats(total), planets, extent: cursor + 20 };
  });

  // ---------- Animation ----------
  $effect(() => {
    const mq = window.matchMedia('(prefers-reduced-motion: reduce)');
    reduced = mq.matches;
    const onChange = () => (reduced = mq.matches);
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  });

  const running = $derived(playing && !reduced && !selected && !hovered);

  $effect(() => {
    if (!running) return;
    let frame = 0;
    let last = performance.now();
    const tick = (now: number) => {
      t += Math.min(0.1, (now - last) / 1000);
      last = now;
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  });

  function at(orbit: number, phase: number, speed: number, cx = 0, cy = 0): [number, number] {
    const a = phase + t * speed;
    return [cx + orbit * Math.cos(a), cy + orbit * Math.sin(a)];
  }

  // ---------- Selection ----------
  const detail = $derived.by(() => {
    if (!selected) return undefined;
    if (selected === 'sun') return { label: 'AmbisRouter', kind: 'platform', ...system.sun };
    for (const p of system.planets) {
      if (p.id === selected) return { ...p, kind: 'provider' };
      const m = p.moons.find((x) => x.id === selected);
      if (m) return { ...m, kind: `model · ${p.label}` };
    }
    return undefined;
  });
  const focusPlanet = $derived(
    selected?.startsWith('m:')
      ? system.planets.find((p) => p.moons.some((m) => m.id === selected))?.id
      : selected?.startsWith('p:')
        ? selected
        : null,
  );
  const dim = (planetId: string) => !!focusPlanet && focusPlanet !== planetId;

  function pick(event: Event, id: string) {
    event.stopPropagation();
    selected = selected === id ? null : id;
  }

  // ---------- Pan / zoom ----------
  function boardDown(event: PointerEvent) {
    drag = { sx: event.clientX, sy: event.clientY, px: pan.x, py: pan.y };
  }
  function move(event: PointerEvent) {
    if (!drag) return;
    pan = { x: drag.px + event.clientX - drag.sx, y: drag.py + event.clientY - drag.sy };
  }
  function up(event: PointerEvent) {
    if (drag && Math.hypot(event.clientX - drag.sx, event.clientY - drag.sy) < 4) {
      selected = null;
    }
    drag = null;
  }
  function wheel(event: WheelEvent) {
    event.preventDefault();
    const step = event.deltaY < 0 ? 1.1 : 1 / 1.1;
    zoom = Math.min(3, Math.max(0.4, zoom * step));
  }
  function reset() {
    zoom = 1;
    pan = { x: 0, y: 0 };
    selected = null;
  }

  const errorRate = (s: Stats) => (s.requests ? s.errors / s.requests : 0);
</script>

<div class="card graph-card">
  <div class="graph-head">
    <div>
      <h3 class="section-title">Tata surya traffic</h3>
      <p class="section-sub">Matahari = AmbisRouter · planet = provider · satelit = model</p>
    </div>
    <div class="graph-tools">
      <button class="graph-btn graph-btn-wide" type="button" disabled={reduced} onclick={() => (playing = !playing)}>
        {playing && !reduced ? 'Pause' : 'Play'}
      </button>
      <button class="graph-btn" type="button" title="Perbesar" aria-label="Perbesar" onclick={() => (zoom = Math.min(3, zoom * 1.2))}>+</button>
      <button class="graph-btn" type="button" title="Perkecil" aria-label="Perkecil" onclick={() => (zoom = Math.max(0.4, zoom / 1.2))}>−</button>
      <button class="graph-btn graph-btn-wide" type="button" onclick={reset}>Reset</button>
    </div>
  </div>

  <div
    class="graph-board orbit-board"
    role="presentation"
    onpointerdown={boardDown}
    onpointermove={move}
    onpointerup={up}
    onpointercancel={() => (drag = null)}
    onpointerleave={() => (drag = null)}
    onwheel={wheel}
  >
    <svg
      class="orbit-svg"
      viewBox={`${-system.extent} ${-system.extent} ${system.extent * 2} ${system.extent * 2}`}
      preserveAspectRatio="xMidYMid meet"
      style={`transform:translate(${pan.x.toFixed(1)}px,${pan.y.toFixed(1)}px) scale(${zoom})`}
    >
      <defs>
        <radialGradient id="orbit-sun" cx="50%" cy="50%" r="50%">
          <stop offset="0%" stop-color="#fff7d6" />
          <stop offset="55%" stop-color="#f5c542" />
          <stop offset="100%" stop-color="#e08a1e" />
        </radialGradient>
        <radialGradient id="orbit-glow" cx="50%" cy="50%" r="50%">
          <stop offset="0%" stop-color="rgba(245,197,66,0.35)" />
          <stop offset="100%" stop-color="rgba(245,197,66,0)" />
        </radialGradient>
      </defs>

      <g>
        {#each system.planets as p (p.id)}
          <circle class="orbit-ring" class:active={focusPlanet === p.id} r={p.orbit} />
        {/each}

        <circle r={SUN_R * 2.2} fill="url(#orbit-glow)" pointer-events="none" />
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <circle
          class="orbit-body"
          class:selected={selected === 'sun'}
          r={SUN_R}
          fill="url(#orbit-sun)"
          role="button"
          tabindex="0"
          aria-label="AmbisRouter"
          onpointerdown={(e) => e.stopPropagation()}
          onclick={(e) => pick(e, 'sun')}
        />
        <text class="orbit-sun-label" y="4">AmbisRouter</text>

        {#each system.planets as p (p.id)}
          {@const [px, py] = at(p.orbit, p.phase, p.speed)}
          {@const err = errorRate(p)}
          <g class="orbit-system" class:dim={dim(p.id)}>
            {#each p.moons as m (m.id)}
              <circle class="orbit-moon-ring" cx={px} cy={py} r={m.orbit} />
            {/each}
            {#if err > 0}
              <circle
                class="orbit-aura"
                cx={px}
                cy={py}
                r={p.r + 3 + 5 * err}
                style={`opacity:${(0.25 + 0.6 * err).toFixed(2)}`}
              />
            {/if}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <circle
              class="orbit-body orbit-planet"
              class:selected={selected === p.id}
              cx={px}
              cy={py}
              r={p.r}
              role="button"
              tabindex="0"
              aria-label={p.label}
              onpointerdown={(e) => e.stopPropagation()}
              onpointerenter={() => (hovered = p.id)}
              onpointerleave={() => (hovered = null)}
              onclick={(e) => pick(e, p.id)}
            />
            <text class="orbit-label" x={px} y={py + p.r + 13}>{p.label}</text>

            {#each p.moons as m (m.id)}
              {@const [mx, my] = at(m.orbit, m.phase, m.speed, px, py)}
              <!-- svelte-ignore a11y_click_events_have_key_events -->
              <circle
                class="orbit-body orbit-moon"
                class:selected={selected === m.id}
                class:error={errorRate(m) > 0}
                cx={mx}
                cy={my}
                r={m.r}
                role="button"
                tabindex="0"
                aria-label={m.label}
                onpointerdown={(e) => e.stopPropagation()}
                onpointerenter={() => (hovered = m.id)}
                onpointerleave={() => (hovered = null)}
                onclick={(e) => pick(e, m.id)}
              >
                <title>{m.label}</title>
              </circle>
              {#if focusPlanet === p.id}
                <text class="orbit-label orbit-moon-label" x={mx} y={my - m.r - 4}>{m.label}</text>
              {/if}
            {/each}
          </g>
        {/each}
      </g>
    </svg>
    {#if system.planets.length === 0}
      <div class="orbit-empty">Belum ada request — planet akan muncul setelah ada traffic.</div>
    {/if}
  </div>

  <div class="graph-legend">
    <span><i class="graph-dot orbit-dot-sun"></i>Matahari = AmbisRouter</span>
    <span>Ukuran = jumlah token</span>
    <span>Makin dekat = makin sering di-request</span>
    <span>Makin lambat berputar = latency tinggi</span>
    <span><i class="graph-dot orbit-dot-error"></i>Aura merah = ada error</span>
    <span>Klik untuk detail · drag = pan · scroll = zoom</span>
  </div>

  <div class="graph-detail">
    {#if detail}
      <div class="graph-detail-head">
        <strong>{detail.label}</strong>
        <span class="badge badge-count">{detail.kind}</span>
      </div>
      <div class="graph-detail-grid">
        <div class="graph-detail-item"><span>Request</span><b>{fmt(detail.requests)}</b></div>
        <div class="graph-detail-item"><span>Error</span><b>{fmt(detail.errors)}</b></div>
        <div class="graph-detail-item"><span>Avg latency</span><b>{detail.latency.toFixed(0)} ms</b></div>
        <div class="graph-detail-item"><span>Token</span><b>{fmt(detail.tokens)}</b></div>
      </div>
    {:else}
      <div class="graph-detail-empty">Klik matahari, planet, atau satelit untuk melihat statistiknya.</div>
    {/if}
  </div>
</div>
