<script lang="ts" module>
  import type { RailView } from "./IconRail.svelte";
  export type UbView = RailView;
</script>

<script lang="ts">
  import { tick, type Snippet } from "svelte";
  import type { GameSummary, PlaySessionView, SavedFilter, TileShape, VersionInfo } from "$lib/api";
  import { quoteValue } from "$lib/search";
  import type { SortKey } from "$lib/filter";
  import { t } from "$lib/i18n/index.svelte";
  import { featuredGame } from "$lib/grid";
  import { engineName } from "$lib/format";
  import { assetUrl } from "$lib/media";
  import { heroMeta } from "$lib/ubiquity";
  import ArtStage from "./ArtStage.svelte";
  import IconRail from "./IconRail.svelte";
  import UbHome from "./UbHome.svelte";
  import UbLibrary from "./UbLibrary.svelte";

  let {
    games,
    visible,
    selectedId,
    query = $bindable(),
    sort = $bindable(),
    view = $bindable(),
    tileShape,
    savedFilters,
    busy = false,
    readOnly = false,
    libraryPath = null,
    attentionCount = 0,
    looseCount = 0,
    banners,
    detail,
    pages,
    sessions = [],
    onplay,
    onpickexe,
    onsetdefault,
    onopen,
    onsavefilter,
    ondeletefilter,
    onrescan,
    onsettings,
  }: {
    /** All games. */
    games: GameSummary[];
    /** Filtered and sorted games. */
    visible: GameSummary[];
    selectedId: number | null;
    query: string;
    sort: SortKey;
    view: UbView;
    tileShape: TileShape;
    savedFilters: SavedFilter[];
    busy?: boolean;
    readOnly?: boolean;
    libraryPath?: string | null;
    attentionCount?: number;
    looseCount?: number;
    /** Error, read-only and unfinished banners. */
    banners: Snippet;
    /** The existing GameDetail (only in view "detail"). */
    detail: Snippet;
    /** Import, attachments, organizer and wiki (the existing pages). */
    pages: Snippet;
    /** Running sessions, for the Play button in the hero. */
    sessions?: PlaySessionView[];
    onplay: (v: VersionInfo) => void;
    onpickexe: (v: VersionInfo) => void;
    onsetdefault: (gameId: number, versionId: number | null) => void;
    onopen: (id: number) => void;
    onsavefilter: (name: string, icon: string) => void | boolean | Promise<boolean | void>;
    ondeletefilter: (name: string) => void;
    onrescan: () => void;
    onsettings: () => void;
  } = $props();

  let searchEl = $state<HTMLInputElement>();
  /** View that Escape returns to from the detail. */
  let previous = $state<"home" | "library">("library");
  $effect(() => {
    if (view === "home" || view === "library") previous = view;
  });

  const listShown = $derived(view === "library");
  // Home stays mounted (hidden) after the first visit, so row, position and hero are kept.
  let homeSeen = $state(false);
  $effect(() => { if (view === "home") homeSeen = true; });

  /** Game opened in the detail panel. */
  const opened = $derived(view === "detail" && selectedId !== null ? games.find((g) => g.id === selectedId) ?? null : null);
  const openedVersion = $derived(opened ? opened.versions.find((v) => v.id === opened.defaultVersionId) ?? opened.versions[0] : undefined);
  const openedMeta = $derived(opened ? heroMeta({
    developer: opened.developer, released: opened.released, rating: opened.rating,
    engine: openedVersion ? engineName(openedVersion.engine) : null,
  }) : []);

  /** Logo path that failed to load; falls back to the text title (a different logo or game is tried again). */
  let badLogo = $state<string | null>(null);

  /** Game whose art fills the content area (set by Home/Library via onstage; already rested). */
  let stageId = $state<number | null>(null);
  // In the detail the opened game always wins; until Home/Library report a game, show the one Home's hero shows.
  const stageGame = $derived(
    opened ?? (stageId !== null ? games.find((g) => g.id === stageId) : undefined) ?? featuredGame(games, selectedId),
  );
  // Scroll position of the detail panel: the art darkens as the panel covers it.
  let detailEl = $state<HTMLDivElement>();
  let detailTop = $state(0);
  let detailH = $state(0);
  /** Darkness of the stage per view; other pages hide the stage. */
  const stageDim = $derived(
    view === "library" ? 0.75 : view === "detail" ? Math.min(0.6, (detailTop / Math.max(1, detailH * 0.45)) * 0.6) : 0,
  );
  const stageShown = $derived(view === "home" || view === "library" || view === "detail");
  // Ignored in the detail: a late rest from the Home/Library underneath must not replace the opened game.
  // Both re-stage their focused game when they become active again.
  function onstage(id: number | null) { if (view !== "detail") stageId = id; }

  // Opening the detail: panel starts at the top and takes keyboard focus (PageDown/arrows scroll it).
  $effect(() => {
    if (view !== "detail") return;
    detailTop = 0;
    tick().then(() => detailEl?.focus({ preventScroll: true }));
  });

  const typing = (el: EventTarget | null) =>
    el instanceof Element && el.closest("input, textarea, select, [contenteditable], [role=dialog]") !== null;

  async function onwindowkey(e: KeyboardEvent) {
    if (e.ctrlKey || e.altKey || e.metaKey || typing(e.target)) return;
    if (e.key === "/" && (view === "home" || view === "library" || view === "detail")) {
      e.preventDefault();
      if (view !== "library") view = "library";
      await tick();
      searchEl?.focus();
    } else if (e.key === "Escape" && view === "detail") {
      // A modal dialog or an open menu takes Escape (or ignores it); the detail stays open.
      if (e.defaultPrevented || document.querySelector('[aria-modal="true"]') || detailEl?.querySelector(".menu")) return;
      view = previous;
    }
  }
</script>

<svelte:window onkeydown={onwindowkey} />

<div class="ub">
  <IconRail {view} {query} {savedFilters} {busy} canRescan={!readOnly && !!libraryPath} {attentionCount} {looseCount}
    onnav={(v) => (view = v)} onapplyfilter={(q) => { query = q; if (view !== "library") view = "library"; }}
    {ondeletefilter} {onrescan} {onsettings} />
  <div class="col">
    {#if stageShown}<ArtStage game={stageGame} dim={stageDim} />{/if}
    <div class="above">{@render banners()}</div>
    <main>
      <!-- Stays mounted (hidden) outside the list view, so focus, scroll and filter panel are kept.
           Under the detail it stays visible (faded out by the library itself) and inert. -->
      <div class="libwrap" hidden={!listShown && !(view === "detail" && previous === "library")} inert={!listShown}>
        <UbLibrary games={visible} allGames={games} bind:query bind:sort {tileShape} bind:inputEl={searchEl}
          active={listShown} {onopen} {onstage} {onsavefilter} {savedFilters} />
      </div>
      {#if homeSeen}
        <div class="homewrap" hidden={view !== "home" && !(view === "detail" && previous === "home")} inert={view !== "home"}>
          <UbHome {games} {selectedId} {tileShape} {busy} {readOnly} {sessions} {onplay} {onpickexe} {onsetdefault} {onopen}
            active={view === "home"} {onstage}
            ontag={(tag) => { query = `tag:${quoteValue(tag)}`; view = "library"; }} />
        </div>
      {/if}
      {#if view === "detail"}
        <!-- Overlay over Home/Library: the art stays full-window, the panel scrolls up over it. -->
        <div class="detail">
          <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
          <div class="scroll" tabindex="-1" bind:this={detailEl} bind:clientHeight={detailH}
            onscroll={(e) => (detailTop = e.currentTarget.scrollTop)}>
            <div class="head">
              {#if opened}
                {#if opened.logo && badLogo !== opened.logo}
                  <img class="logo" src={assetUrl(opened.logo)} alt={opened.title} onerror={() => (badLogo = opened?.logo ?? null)} />
                {:else}
                  <h1>{opened.title}</h1>
                {/if}
                {#if openedMeta.length}<div class="meta">{openedMeta.join(" • ")}</div>{/if}
              {/if}
            </div>
            <div class="panel">{@render detail()}</div>
          </div>
          <button type="button" class="back" onclick={() => (view = previous)}>{t("ub.back")}</button>
        </div>
      {:else if view !== "home" && !listShown}
        <div class="page">{@render pages()}</div>
      {/if}
    </main>
  </div>
</div>

<style>
  .ub {
    --ub-accent: #e0457b;
    display: flex; height: 100vh; background: #0f1115; color: var(--text);
  }
  .col { position: relative; flex: 1; min-width: 0; display: flex; flex-direction: column; }
  .above { position: relative; z-index: 1; }
  main { position: relative; z-index: 1; flex: 1; min-height: 0; overflow: hidden; }
  .libwrap, .homewrap { height: 100%; }
  .libwrap[hidden], .homewrap[hidden] { display: none; }
  .page { height: 100%; overflow-y: auto; }
  .detail { position: absolute; inset: 0; z-index: 2; }
  /* One scrolling column: the head (art + logo) above, the panel below; the wheel never leaves it. */
  .scroll { height: 100%; overflow-y: auto; overscroll-behavior: contain; outline: none; }
  .head {
    height: 45%; box-sizing: border-box; display: flex; flex-direction: column; justify-content: flex-end; gap: 8px;
    padding: 64px 28px 22px; background: linear-gradient(to top, rgba(15, 17, 21, 0.55), rgba(15, 17, 21, 0) 60%);
  }
  .head h1 { margin: 0; font-size: 44px; font-weight: 700; color: #fff; text-shadow: 0 2px 10px #000; overflow-wrap: anywhere; }
  .head .logo { max-width: min(520px, 80%); max-height: 70%; min-height: 0; width: auto; height: auto; object-fit: contain;
    object-position: left bottom; align-self: flex-start; filter: drop-shadow(0 2px 10px rgba(0, 0, 0, 0.6)); }
  .head .meta { color: #d0d4dc; font-size: 14px; text-shadow: 0 1px 4px #000; }
  .panel { position: relative; min-height: 55%; animation: panel-in 320ms ease; }
  /* Background and blur on a pseudo-element: backdrop-filter on .panel itself would trap the
     detail's fixed dialogs inside the panel (containing block / stacking context). */
  .panel::before {
    content: ""; position: absolute; inset: 0; z-index: -1; pointer-events: none;
    background: rgba(15, 17, 21, 0.82); backdrop-filter: blur(18px);
    border-top: 1px solid rgba(255, 255, 255, 0.08); border-radius: 12px 12px 0 0;
  }
  @keyframes panel-in { from { opacity: 0; transform: translateY(60px); } to { opacity: 1; transform: none; } }
  .back {
    position: absolute; top: 12px; left: 16px; z-index: 1;
    background: rgba(15, 17, 21, 0.6); border-color: transparent; border-radius: 6px; backdrop-filter: blur(6px);
  }
  .back:hover { background: rgba(15, 17, 21, 0.85); }
  @media (prefers-reduced-motion: reduce) { .panel { animation-duration: 100ms; } }
</style>
