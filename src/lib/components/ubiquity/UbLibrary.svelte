<script lang="ts">
  import { onDestroy, tick, untrack } from "svelte";
  import { ListFilter } from "@lucide/svelte";
  import type { GameSummary, SavedFilter, TileShape } from "$lib/api";
  import type { SortKey } from "$lib/filter";
  import { gridColumns, moveFocus, visibleRange, type NavKey } from "$lib/grid";
  import { t } from "$lib/i18n/index.svelte";
  import { createRest } from "$lib/ubiquity";
  import SearchBar from "../SearchBar.svelte";
  import FilterPanel from "../FilterPanel.svelte";
  import UbTile from "./UbTile.svelte";

  let {
    games,
    allGames,
    query = $bindable(),
    sort = $bindable(),
    tileShape,
    inputEl = $bindable(),
    active = true,
    onopen,
    onstage,
    onsavefilter,
    savedFilters = [],
  }: {
    /** Filtered, sorted games. */
    games: GameSummary[];
    /** All games (for the counts in the filter panel). */
    allGames: GameSummary[];
    query: string;
    sort: SortKey;
    tileShape: TileShape;
    inputEl?: HTMLInputElement;
    /** false: view hidden (e.g. detail open); state is kept. */
    active?: boolean;
    onopen: (id: number) => void;
    /** Game whose art fills the content area (already rested); null = back to the default. */
    onstage?: (id: number | null) => void;
    onsavefilter: (name: string, icon: string) => void | boolean | Promise<boolean | void>;
    savedFilters?: SavedFilter[];
  } = $props();

  const GAP = 18;
  const PAD = 18;
  const NAV_KEYS = new Set<string>(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"]);

  let filtersOpen = $state(false);
  // Hidden (display:none), the container measures 0: then the last real sizes are kept.
  let rawW = $state(0);
  let rawH = $state(0);
  let width = $state(0);
  let height = $state(0);
  $effect(() => {
    if (rawW > 0 && rawH > 0) { width = rawW; height = rawH; }
  });
  let scrollTop = $state(0);
  let scroller = $state<HTMLDivElement>();
  let focused = $state(0);
  let focusedId = $state<number | null>(null);

  const minTile = $derived(tileShape === "square" ? 180 : 200);
  const cols = $derived(gridColumns(Math.max(0, width - 2 * PAD), minTile, GAP));
  const tileW = $derived(Math.max(1, (Math.max(0, width - 2 * PAD) - GAP * (cols - 1)) / cols));
  const tileH = $derived(tileShape === "square" ? tileW : tileW * 1.5);
  const rowH = $derived(tileH + GAP);
  const totalRows = $derived(Math.ceil(games.length / cols));
  const range = $derived(visibleRange(scrollTop, height, rowH, cols, games.length));
  const shown = $derived(games.slice(range.start, range.end));
  const nowSecs = $derived.by(() => { games; return Math.floor(Date.now() / 1000); });

  // Focus changes (mouse or keyboard) reach the art stage after a short rest.
  const rest = createRest(150, (id) => onstage?.(id));
  onDestroy(() => rest.cancel());
  // Becoming active stages the focused game directly (so the background matches it); leaving drops
  // any pending rest. While active, focus changes go through the rest.
  let staged = false;
  $effect(() => {
    const id = focusedId;
    if (!active) { rest.cancel(); staged = false; return; }
    if (!staged) { staged = true; rest.cancel(); onstage?.(id); }
    else rest.set(id);
  });

  // Focus follows the same game after a different filtering/sorting; otherwise clamp the index.
  $effect(() => {
    games;
    untrack(() => {
      const i = focusedId === null ? -1 : games.findIndex((g) => g.id === focusedId);
      focused = i >= 0 ? i : Math.min(focused, Math.max(0, games.length - 1));
      focusedId = games[focused]?.id ?? null;
    });
  });

  // Back from the detail: restore the scroll position and give the grid focus.
  // Not on the first mount, and not if focus is already in the library (e.g. the search field after `/`).
  let wasActive = untrack(() => active);
  let libEl = $state<HTMLDivElement>();
  $effect(() => {
    const a = active;
    if (a && !wasActive) {
      tick().then(() => {
        if (!scroller) return;
        scroller.scrollTop = scrollTop;
        reveal(focused);
        if (!libEl?.contains(document.activeElement)) scroller.focus({ preventScroll: true });
      });
    }
    wasActive = a;
  });

  function reveal(index: number) {
    if (!scroller) return;
    const row = Math.floor(index / cols);
    const top = PAD + row * rowH;
    const bottom = top + tileH + PAD;
    if (top < scroller.scrollTop) scroller.scrollTop = Math.max(0, top - PAD);
    else if (bottom > scroller.scrollTop + height) scroller.scrollTop = bottom - height;
    scrollTop = scroller.scrollTop;
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.ctrlKey || e.altKey || e.metaKey) return;
    if (NAV_KEYS.has(e.key)) {
      e.preventDefault();
      const rows = Math.max(1, Math.floor(height / rowH) - 1);
      focused = moveFocus(focused, e.key as NavKey, cols, games.length, rows);
      focusedId = games[focused]?.id ?? null;
      if (focused >= 0) reveal(focused);
    } else if (e.key === "Enter" && games[focused]) {
      e.preventDefault();
      onopen(games[focused].id);
    }
  }
</script>

<div class="lib" class:away={!active} bind:this={libEl}>
  <div class="top">
    <div class="search"><SearchBar bind:query bind:inputEl /></div>
    <select bind:value={sort} aria-label={t("sidebar.sort")}>
      <option value="name">{t("sidebar.sort.name")}</option>
      <option value="lastPlayed">{t("sidebar.sort.lastPlayed")}</option>
      <option value="added">{t("sidebar.sort.added")}</option>
      <option value="released">{t("sidebar.sort.released")}</option>
      <option value="rating">{t("sidebar.sort.rating")}</option>
    </select>
    <button type="button" class="ftoggle" class:on={filtersOpen} aria-pressed={filtersOpen} onclick={() => (filtersOpen = !filtersOpen)}>
      <ListFilter size={16} /> {t("ub.filters")}
    </button>
  </div>
  <div class="body">
  {#if filtersOpen}
    <FilterPanel games={allGames} bind:query {savedFilters} onsave={onsavefilter} onclose={() => (filtersOpen = false)} />
  {/if}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div class="scroller" role="listbox" tabindex="0" aria-label={t("ub.games")}
    aria-activedescendant={games[focused] ? `ub-tile-${games[focused].id}` : undefined}
    bind:this={scroller} bind:clientWidth={rawW} bind:clientHeight={rawH}
    onscroll={(e) => { if (active) scrollTop = e.currentTarget.scrollTop; }} {onkeydown}>
    {#if games.length === 0}
      <p class="empty">{t("sidebar.empty")}</p>
    {:else}
      <div class="space" style:height="{totalRows * rowH - GAP + 2 * PAD}px">
        <div class="window" style:top="{PAD + range.firstRow * rowH}px" style:left="{PAD}px" style:right="{PAD}px"
          style:grid-template-columns="repeat({cols}, 1fr)" style:grid-auto-rows="{tileH}px" style:gap="{GAP}px">
          {#each shown as g, i (g.id)}
            <UbTile game={g} shape={tileShape} {nowSecs} focused={range.start + i === focused}
              onhover={() => { focused = range.start + i; focusedId = g.id; }}
              onopen={() => { focused = range.start + i; focusedId = g.id; onopen(g.id); }} />
          {/each}
        </div>
      </div>
    {/if}
  </div>
  </div>
</div>

<style>
  .lib { display: flex; flex-direction: column; height: 100%; min-height: 0; transition: opacity 250ms ease; }
  /* Detail open over the library: the grid fades out, the art stays. */
  .lib.away { opacity: 0; }
  @media (prefers-reduced-motion: reduce) { .lib { transition-duration: 100ms; } }
  .top {
    position: sticky; top: 0; z-index: 3; display: flex; gap: 10px; align-items: flex-start; flex: none;
    padding: 12px 18px; background: rgba(15, 17, 21, 0.6); backdrop-filter: blur(6px); border-bottom: 1px solid rgba(255, 255, 255, 0.06);
  }
  .search { flex: 1; min-width: 0; max-width: 560px; }
  .ftoggle { display: inline-flex; align-items: center; gap: 6px; }
  .ftoggle.on { background: var(--panel); border-color: var(--ub-accent, #e0457b); }
  .body { display: flex; flex: 1; min-height: 0; }
  .scroller { flex: 1; min-width: 0; min-height: 0; overflow-y: auto; position: relative; outline: none; }
  .space { position: relative; }
  .window { position: absolute; display: grid; }
  .empty { margin: 24px; padding: 16px 20px; width: fit-content; color: var(--text-dim); background: rgba(15, 17, 21, 0.6); border-radius: 6px; }
  /* Filter panel is shared with the Steam layout: only restyle it here. */
  .body :global(.panel) { background: rgba(15, 17, 21, 0.78); backdrop-filter: blur(6px); }
</style>
