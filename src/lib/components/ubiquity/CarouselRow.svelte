<script lang="ts">
  import { tick } from "svelte";
  import type { GameSummary, TileShape } from "$lib/api";
  import { t } from "$lib/i18n/index.svelte";
  import UbTile from "./UbTile.svelte";

  let { title, games, shape, nowSecs, rowId, tileWidth, position = "", canPrev = false, canNext = false, onfocus, onopen, onvertical, onrow }: {
    title: string;
    games: GameSummary[];
    shape: TileShape;
    nowSecs: number;
    /** Unique per row (element ids; the same game can appear in several rows). */
    rowId: string;
    onfocus: (id: number) => void;
    onopen: (id: number) => void;
    /** Tile width in px (the height follows from the shape). */
    tileWidth: number;
    /** Row indicator such as "1 / 4". */
    position?: string;
    canPrev?: boolean;
    canNext?: boolean;
    /** Arrow up/down: the home picks the previous/next row. */
    onvertical?: (dir: -1 | 1, index: number) => void;
    /** Row indicator buttons: previous/next row. */
    onrow?: (dir: -1 | 1) => void;
  } = $props();

  let index = $state(0);
  let hasFocus = $state(false);
  let scroller = $state<HTMLDivElement>();
  const tileId = (g: GameSummary) => `ub-r-${rowId}-${g.id}`;
  const cur = $derived(games[Math.min(index, games.length - 1)]);

  /** Puts focus on tile `i` (clamped). */
  export async function focusAt(i: number) {
    if (games.length === 0) return;
    index = Math.min(games.length - 1, Math.max(0, i));
    scroller?.focus({ preventScroll: true });
    await reveal();
  }

  /** Scrolls the row by about one page of tiles. */
  function page(dir: -1 | 1) {
    if (!scroller) return;
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    scroller.scrollBy({ left: dir * Math.max(tileWidth, scroller.clientWidth - 2 * 28), behavior: reduce ? "auto" : "smooth" });
  }

  async function reveal() {
    await tick();
    const g = games[index];
    if (g) document.getElementById(tileId(g))?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }

  function select(i: number) {
    index = i;
    onfocus(games[i].id);
    reveal();
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.ctrlKey || e.altKey || e.metaKey || games.length === 0) return;
    if (e.key === "ArrowLeft") { e.preventDefault(); select(Math.max(0, index - 1)); }
    else if (e.key === "ArrowRight") { e.preventDefault(); select(Math.min(games.length - 1, index + 1)); }
    else if (e.key === "Home") { e.preventDefault(); select(0); }
    else if (e.key === "End") { e.preventDefault(); select(games.length - 1); }
    else if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      if (!onvertical) return;
      e.preventDefault();
      onvertical(e.key === "ArrowUp" ? -1 : 1, index);
    } else if (e.key === "Enter" && cur) { e.preventDefault(); onopen(cur.id); }
  }
</script>

{#if games.length > 0}
  <section class="row">
    <div class="head">
      <h2>{title}</h2>
      {#if position}
        <span class="pos">
          <button type="button" class="nav" aria-label={t("ub.prevRow")} title={t("ub.prevRow")} disabled={!canPrev} onclick={() => onrow?.(-1)}>▲</button>
          <span>{position}</span>
          <button type="button" class="nav" aria-label={t("ub.nextRow")} title={t("ub.nextRow")} disabled={!canNext} onclick={() => onrow?.(1)}>▼</button>
        </span>
      {/if}
      <span class="pager">
        <button type="button" class="nav" aria-label={t("ub.scrollLeft")} title={t("ub.scrollLeft")} onclick={() => page(-1)}>‹</button>
        <button type="button" class="nav" aria-label={t("ub.scrollRight")} title={t("ub.scrollRight")} onclick={() => page(1)}>›</button>
      </span>
    </div>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div class="scroller" class:square={shape === "square"} style:--tw="{tileWidth}px" bind:this={scroller} role="listbox" tabindex="0" aria-label={title}
      aria-activedescendant={cur ? tileId(cur) : undefined} {onkeydown}
      onfocus={() => { hasFocus = true; if (cur) onfocus(cur.id); }} onblur={() => (hasFocus = false)}>
      {#each games as g, i (g.id)}
        <!-- svelte-ignore a11y_interactive_supports_focus -->
        <div class="cell" role="option" aria-selected={hasFocus && i === index} onmouseenter={() => onfocus(g.id)}>
          <UbTile game={g} {shape} {nowSecs} id={tileId(g)} focused={hasFocus && i === index}
            onopen={() => { index = i; onopen(g.id); }} />
        </div>
      {/each}
    </div>
  </section>
{/if}

<style>
  .row { margin: 0; }
  .head { display: flex; align-items: center; gap: 14px; padding: 0 28px; }
  h2 { margin: 0; font-size: 13px; font-weight: 700; letter-spacing: 0.18em; text-transform: uppercase; color: #e6e8ec; text-shadow: 0 1px 6px #000; }
  .pos { display: inline-flex; align-items: center; gap: 4px; font-size: 12px; color: #9aa0ab; }
  .pager { margin-left: auto; display: inline-flex; gap: 4px; }
  .nav {
    padding: 0 8px; min-width: 26px; height: 24px; font-size: 14px; line-height: 1; color: #e6e8ec;
    background: rgba(255, 255, 255, 0.1); border-color: transparent;
  }
  .nav:disabled { opacity: 0.3; cursor: default; }
  .scroller {
    display: flex; gap: 12px; overflow-x: auto; padding: 22px 28px 26px; outline: none; scroll-padding: 0 28px;
    scroll-behavior: smooth;
  }
  .cell { flex: 0 0 var(--tw); width: var(--tw); height: calc(var(--tw) * 1.5); }
  .square .cell { height: var(--tw); }
  .scroller::-webkit-scrollbar { height: 8px; }
  .scroller::-webkit-scrollbar-thumb { background: #2a2e37; border-radius: 4px; }
  @media (prefers-reduced-motion: reduce) { .scroller { scroll-behavior: auto; } }
</style>
