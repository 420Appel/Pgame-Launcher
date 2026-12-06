<script lang="ts">
  import { onDestroy, tick, untrack } from "svelte";
  import * as api from "$lib/api";
  import type { GameSummary, PlaySessionView, TileShape, VersionInfo } from "$lib/api";
  import { featuredGame, homeRows, rowTileWidth } from "$lib/grid";
  import { clampRow, cleanDescription, createRest, createWheelGate, stepRow, wheelDir } from "$lib/ubiquity";
  import { t } from "$lib/i18n/index.svelte";
  import CarouselRow from "./CarouselRow.svelte";
  import UbHero from "./UbHero.svelte";

  let { games, selectedId, tileShape, busy, readOnly, active = true, sessions = [], onplay, onpickexe, onsetdefault, onopen, ontag, onstage }: {
    games: GameSummary[];
    selectedId: number | null;
    tileShape: TileShape;
    busy: boolean;
    readOnly: boolean;
    /** false: view hidden (e.g. detail open); row, position and hero are kept. */
    active?: boolean;
    sessions?: PlaySessionView[];
    onplay: (v: VersionInfo) => void;
    onpickexe: (v: VersionInfo) => void;
    onsetdefault: (gameId: number, versionId: number | null) => void;
    onopen: (id: number) => void;
    ontag: (tag: string) => void;
    /** Game whose art fills the content area (already rested); null = back to the default. */
    onstage?: (id: number | null) => void;
  } = $props();

  const nowSecs = Math.floor(Date.now() / 1000);
  const rows = $derived(homeRows(games));
  const lists = $derived([
    { key: "played", title: t("ub.recentPlayed"), games: rows.recentPlayed },
    { key: "added", title: t("ub.recentAdded"), games: rows.recentAdded },
    { key: "updates", title: t("ub.updates"), games: rows.updates },
    { key: "never", title: t("ub.neverPlayed"), games: rows.neverPlayed },
  ].filter((r) => r.games.length > 0));

  /** Tile that the mouse or focus currently has; wins over the default game. */
  let hoverId = $state<number | null>(null);
  /** Last tile that had mouse or focus, without the rest delay (for focus restore). */
  let lastId: number | null = null;
  const rest = createRest(150, (id) => { hoverId = id; onstage?.(id); });
  onDestroy(() => rest.cancel());
  function touch(id: number) { lastId = id; rest.set(id); }
  const hero = $derived(
    (hoverId !== null ? games.find((g) => g.id === hoverId) : undefined) ?? featuredGame(games, selectedId),
  );

  // Description per game id, only for the hero that is shown; the stage fetches the art itself.
  let descriptions = $state<Record<number, string | null>>({});
  $effect(() => {
    const g = hero;
    if (!g) return;
    const id = g.id;
    if (!(id in descriptions)) {
      descriptions[id] = null;
      api.gameDetails(id).then((d) => { descriptions[id] = cleanDescription(d.description); }).catch(() => {});
    }
  });

  let rowIdx = $state(0);
  $effect(() => { const c = clampRow(untrack(() => rowIdx), lists.length); if (c !== untrack(() => rowIdx)) rowIdx = c; });
  const current = $derived(lists[clampRow(rowIdx, lists.length)]);
  let viewWidth = $state(1280);
  const tileWidth = $derived(rowTileWidth(viewWidth - 64));

  let rowRefs = $state<(CarouselRow | undefined)[]>([]);

  // Back from the detail: the last chosen tile gets keyboard focus again (unless focus is already elsewhere).
  let wasActive = untrack(() => active);
  $effect(() => {
    const a = active;
    if (!a) rest.cancel();
    if (a && !wasActive) {
      tick().then(() => {
        const ae = document.activeElement;
        if (ae && ae !== document.body) return;
        const row = current;
        if (!row) return;
        const i = row.games.findIndex((g) => g.id === lastId);
        rowRefs[0]?.focusAt(i >= 0 ? i : 0);
      });
      // The stage follows the hero again (the library may have changed it meanwhile).
      onstage?.(untrack(() => hero)?.id ?? null);
    }
    wasActive = a;
  });
  /** Switches to the previous/next row (no wrap) and keeps the tile position. */
  async function switchRow(dir: -1 | 1, index: number) {
    const to = stepRow(rowIdx, dir, lists.length);
    if (to === null) return;
    rowIdx = to;
    await tick();
    rowRefs[0]?.focusAt(index);
  }

  const wheelGate = createWheelGate(150);
  const typing = (el: EventTarget | null) =>
    el instanceof Element && el.closest("input, textarea, select, [contenteditable], [role=dialog]") !== null;
  /** Wheel over the row area switches rows; inert while a text field, menu or dialog has focus. */
  function onwheel(e: WheelEvent) {
    const dir = wheelDir(e.deltaX, e.deltaY);
    if (dir === null || !active || typing(e.target) || typing(document.activeElement)) return;
    if (!wheelGate.pass()) return;
    const idx = Math.max(0, current ? current.games.findIndex((g) => g.id === lastId) : 0);
    switchRow(dir, idx);
  }
</script>

<svelte:window bind:innerWidth={viewWidth} />

<div class="home" class:away={!active}>
  {#if hero && current}
    <div class="shade"></div>
    <div class="info">
      <UbHero game={hero} description={descriptions[hero.id] ?? null} {busy} {readOnly}
        {sessions} {onplay} {onpickexe} {onsetdefault} {ontag} ondetails={() => onopen(hero.id)} />
    </div>
    <div class="dock" role="presentation" {onwheel}>
      {#key current.key}
        <div class="slide">
          <CarouselRow bind:this={rowRefs[0]} rowId={current.key} title={current.title} games={current.games} shape={tileShape} {nowSecs}
            {tileWidth} position={`${clampRow(rowIdx, lists.length) + 1} / ${lists.length}`}
            canPrev={rowIdx > 0} canNext={rowIdx < lists.length - 1} onrow={(d) => switchRow(d, 0)}
            onfocus={touch} {onopen} onvertical={(d, idx) => switchRow(d, idx)} />
        </div>
      {/key}
    </div>
  {:else}
    <p class="empty">{t("ub.empty")}</p>
  {/if}
</div>

<style>
  /* No art of its own: the shell's stage shows through; the shade keeps text and tiles readable. */
  .home { position: relative; height: 100%; display: flex; flex-direction: column; overflow: hidden; }
  .shade {
    position: absolute; inset: 0; pointer-events: none;
    background: linear-gradient(to right, rgba(15, 17, 21, 0.85) 0%, rgba(15, 17, 21, 0.5) 40%, rgba(15, 17, 21, 0) 75%),
      linear-gradient(to top, rgba(15, 17, 21, 0.95) 0%, rgba(15, 17, 21, 0.6) 35%, rgba(15, 17, 21, 0) 65%);
  }
  .info { position: relative; flex: 1; min-height: 0; overflow: hidden; }
  .dock { position: relative; flex: none; }
  /* Detail open over Home: the row slides down out of view and the info fades, the art stays. */
  .shade, .info { transition: opacity 250ms ease; }
  .dock { transition: transform 300ms ease, opacity 300ms ease; }
  .away .shade, .away .info { opacity: 0; }
  .away .dock { transform: translateY(100%); opacity: 0; }
  .slide { animation: row-in 220ms ease; }
  @keyframes row-in { from { opacity: 0; transform: translateY(14px); } to { opacity: 1; transform: none; } }
  @media (prefers-reduced-motion: reduce) { .slide { animation: none; } .shade, .info, .dock { transition-duration: 100ms; } }
  .empty { margin: 0; padding: 48px 28px; color: #9aa0ab; font-size: 15px; }
</style>
