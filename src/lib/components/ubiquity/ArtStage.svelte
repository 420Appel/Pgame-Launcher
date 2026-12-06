<script lang="ts">
  import { untrack } from "svelte";
  import { fade } from "svelte/transition";
  import { awaitShot } from "$lib/ubiquity";
  import * as api from "$lib/api";
  import type { GameSummary } from "$lib/api";
  import { nextArt } from "$lib/grid";
  import { assetUrl } from "$lib/media";
  import { gradientFor } from "$lib/format";

  /** Full-window art layer. Callers pass an already-rested game (no debounce here). */
  let { game, dim = 0 }: {
    game: GameSummary | null;
    /** Opacity (0..1) of a black overlay over the art. */
    dim?: number;
  } = $props();

  interface Layer {
    key: number;
    game: GameSummary;
    shot: string | null;
    /** Image paths that failed to load; each failure falls back one step. */
    failed: string[];
  }

  /** How long to wait for the lazy first-screenshot fetch before showing the poster. */
  const SHOT_WAIT_MS = 300;

  let layer = $state<Layer | null>(null);
  let seq = 0;
  /** First screenshot per game id (null = fetched, none found); promises dedupe in-flight fetches. */
  const shotCache = new Map<number, string | null>();
  const shotFetch = new Map<number, Promise<string | null>>();
  function fetchShot(id: number): Promise<string | null> {
    let p = shotFetch.get(id);
    if (!p) {
      p = api.metaMedia(id)
        .then((m) => m.screenshots[0] ?? null)
        .catch(() => null)
        .then((shot) => { shotCache.set(id, shot); return shot; });
      shotFetch.set(id, p);
    }
    return p;
  }

  let reduced = $state(false);
  $effect(() => {
    if (typeof matchMedia !== "function") return;
    const mq = matchMedia("(prefers-reduced-motion: reduce)");
    reduced = mq.matches;
    const on = (e: MediaQueryListEvent) => { reduced = e.matches; };
    mq.addEventListener("change", on);
    return () => mq.removeEventListener("change", on);
  });

  function show(g: GameSummary, shot: string | null) {
    layer = { key: ++seq, game: g, shot, failed: [] };
  }

  /** A screenshot arrived after its layer was shown: cross-fade to it once if it changes the art. */
  function lateShot(id: number, shot: string | null) {
    const l = layer;
    if (!l || l.game.id !== id || l.shot !== null || !shot) return;
    const before = artOf(l)?.path;
    const next = { ...l, shot };
    layer = artOf(next)?.path !== before ? { ...next, key: ++seq } : next;
  }

  $effect(() => {
    const g = game;
    if (!g) { layer = null; return; }
    // Same game and same art inputs (e.g. a refreshed summary): keep the running layer so nothing re-fades.
    // New hero/cover paths (e.g. after enriching) fall through and re-show; the screenshot cache avoids refetching.
    // untrack: showing a layer must not re-run this effect (its cleanup would cancel the late screenshot).
    const cur = untrack(() => layer?.game);
    if (cur && cur.id === g.id && cur.hero === g.hero && cur.cover === g.cover) return;
    // With a hero the screenshot is only needed after a load failure (see failed()).
    if (g.hero) { show(g, shotCache.get(g.id) ?? null); return; }
    if (shotCache.has(g.id)) { show(g, shotCache.get(g.id) ?? null); return; }
    // After the wait the poster is shown; a screenshot arriving later cross-fades in once.
    return awaitShot(fetchShot(g.id), SHOT_WAIT_MS, (shot) => show(g, shot), (shot) => lateShot(g.id, shot));
  });

  /** Current art after removing images that failed to load. */
  function artOf(l: Layer) {
    return nextArt(l.game, l.shot, l.failed);
  }

  function failed(l: Layer, path: string) {
    if (l.failed.includes(path)) return;
    l.failed = [...l.failed, path];
    // A failed hero still has the screenshot step to try: look it up (cache or fetch).
    if (l.shot === null) {
      const id = l.game.id;
      fetchShot(id).then((shot) => lateShot(id, shot));
    }
  }

  const fadeMs = $derived(reduced ? 100 : 400);
</script>

<div class="stage" aria-hidden="true">
  {#each layer ? [layer] : [] as l (l.key)}
    {@const art = artOf(l)}
    <div class="layer" class:zoom={!reduced && art !== null && art.kind !== "poster"} style:background={gradientFor(l.game.title)}
      in:fade={{ duration: fadeMs }} out:fade={{ duration: fadeMs }}>
      {#if art && art.kind === "poster"}
        <img class="poster" src={assetUrl(art.path)} alt="" onerror={() => failed(l, art.path)} />
      {:else if art}
        <img class="full" src={assetUrl(art.path)} alt="" onerror={() => failed(l, art.path)} />
      {/if}
    </div>
  {/each}
  <div class="dim" style:opacity={dim}></div>
</div>

<style>
  .stage { position: absolute; inset: 0; overflow: hidden; background: #0f1115; pointer-events: none; z-index: 0; }
  .layer { position: absolute; inset: 0; }
  .layer.zoom { animation: ub-zoom 20s linear forwards; }
  @keyframes ub-zoom { from { transform: scale(1); } to { transform: scale(1.05); } }
  .full { width: 100%; height: 100%; object-fit: cover; display: block; }
  /* Poster: cover on the right ~40% over a dark backdrop tinted by the title gradient. */
  .layer:has(.poster)::before { content: ""; position: absolute; inset: 0; background: rgba(10, 12, 16, 0.72); }
  .poster { position: absolute; top: 0; right: 0; width: 40%; height: 100%; object-fit: contain; }
  .dim { position: absolute; inset: 0; background: #000; transition: opacity 300ms ease; }
</style>
