<script lang="ts">
  import type { GameSummary, TileShape } from "$lib/api";
  import { isNewGame } from "$lib/search";
  import { t } from "$lib/i18n/index.svelte";
  import Cover from "../Cover.svelte";

  let { game, shape, nowSecs, focused, onopen, onhover, id }: {
    game: GameSummary;
    shape: TileShape;
    nowSecs: number;
    focused: boolean;
    onopen: () => void;
    /** Mouse entered the tile. */
    onhover?: () => void;
    /** Own element id (carousel rows); default `ub-tile-<id>`. */
    id?: string;
  } = $props();

  const isNew = $derived(isNewGame(game, nowSecs));
</script>

<button type="button" id={id ?? `ub-tile-${game.id}`} class="tile" class:square={shape === "square"} class:focused
  tabindex="-1" aria-label={game.title} data-game-id={game.id} onclick={onopen} onmouseenter={onhover}>
  <Cover path={game.cover} title={game.title} letterSize="3em" />
  <span class="badges">
    {#if isNew}<span class="b new">{t("ub.badge.new")}</span>{/if}
    {#if game.update}<span class="b upd">{t("ub.badge.update")}</span>{/if}
    {#if game.needsAttention}<span class="b warn" title={t("sidebar.attention")}>⚠</span>{/if}
  </span>
  <span class="title">{game.title}</span>
</button>

<style>
  .tile {
    position: relative; display: block; width: 100%; height: 100%; padding: 0; overflow: hidden;
    border: 0; border-radius: 6px; background: #181b22; cursor: pointer; text-align: left;
    transition: transform 150ms ease, box-shadow 150ms ease;
  }
  .tile:hover { transform: scale(1.04); box-shadow: 0 6px 18px rgba(0, 0, 0, 0.55); z-index: 1; }
  .tile.focused { transform: scale(1.08); box-shadow: 0 10px 28px rgba(0, 0, 0, 0.7); z-index: 1; outline: 2px solid var(--ub-accent, #e0457b); outline-offset: -2px; }
  @media (prefers-reduced-motion: reduce) { .tile { transition: none; } }
  .badges { position: absolute; top: 6px; left: 6px; display: flex; gap: 4px; z-index: 2; }
  .b { border-radius: 3px; padding: 1px 6px; font-size: 11px; font-weight: 700; color: #fff; background: rgba(0, 0, 0, 0.65); }
  .b.new { background: var(--ub-accent, #e0457b); }
  .b.upd { background: var(--warn); color: #1a1a1a; }
  .b.warn { color: #f0c040; }
  .title {
    position: absolute; left: 0; right: 0; bottom: 0; z-index: 2; padding: 22px 8px 7px;
    background: linear-gradient(to top, rgba(0, 0, 0, 0.85), transparent);
    color: #fff; font-size: 13px; font-weight: 600; line-height: 1.25;
    display: -webkit-box; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden;
  }
</style>
