<script lang="ts">
  import type { GameSummary } from "$lib/api";
  import type { SortKey } from "$lib/filter";
  import Cover from "./Cover.svelte";
  import SearchBar from "./SearchBar.svelte";
  import FilterPanel from "./FilterPanel.svelte";
  import SavedFilters from "./SavedFilters.svelte";
  import { ListFilter } from "@lucide/svelte";
  import type { SavedFilter } from "$lib/api";
  import { t } from "$lib/i18n/index.svelte";

  let {
    games,
    selectedId,
    query = $bindable(),
    sort = $bindable(),
    onselect,
    dropTarget = null,
    allGames,
    savedFilters = [],
    onsavefilter,
    ondeletefilter,
  }: {
    /** All games (unfiltered) for the counts in the filter panel; without this prop there is no panel. */
    allGames?: GameSummary[];
    savedFilters?: SavedFilter[];
    onsavefilter?: (name: string, icon: string) => void | boolean | Promise<boolean | void>;
    ondeletefilter?: (name: string) => void;
    /** Game over which an attachment is being dragged (green border). */
    dropTarget?: number | null;
    games: GameSummary[];
    selectedId: number | null;
    query: string;
    sort: SortKey;
    onselect: (id: number | null) => void;
  } = $props();

  let filtersOpen = $state(false);
</script>

<aside class="sidebar">
  <button class="home" class:active={selectedId === null} onclick={() => onselect(null)}>
    🏠 Home
  </button>
  <div class="controls">
    <div class="searchrow">
      <div class="grow"><SearchBar bind:query /></div>
      {#if allGames}
        <button type="button" class="ftoggle" class:on={filtersOpen} aria-pressed={filtersOpen} title={t("filter.title")}
          aria-label={t("filter.title")} onclick={() => (filtersOpen = !filtersOpen)}><ListFilter size={16} /></button>
      {/if}
    </div>
    <select bind:value={sort} aria-label={t("sidebar.sort")}>
      <option value="name">{t("sidebar.sort.name")}</option>
      <option value="lastPlayed">{t("sidebar.sort.lastPlayed")}</option>
      <option value="added">{t("sidebar.sort.added")}</option>
      <option value="released">{t("sidebar.sort.released")}</option>
      <option value="rating">{t("sidebar.sort.rating")}</option>
    </select>
  </div>
  {#if savedFilters.length > 0 && ondeletefilter}
    <SavedFilters filters={savedFilters} active={query} variant="list" onapply={(q) => (query = q)} ondelete={ondeletefilter} />
  {/if}
  <ul>
    {#each games as g (g.id)}
      <li data-game-id={g.id}>
        <button class="item" class:active={selectedId === g.id} class:drop={dropTarget === g.id} onclick={() => onselect(g.id)}>
          <span class="icon"><Cover path={g.cover} title={g.title} letterSize="12px" /></span>
          <span class="title">{g.title}</span>
          {#if g.update}
            <span class="upd">{t("update.badge")}</span>
          {/if}
          {#if g.needsAttention}
            <span class="badge" title={t("sidebar.attention")}>⚠</span>
          {/if}
        </button>
      </li>
    {/each}
    {#if games.length === 0}
      <li class="empty">{t("sidebar.empty")}</li>
    {/if}
  </ul>
</aside>
{#if allGames && filtersOpen}
  <FilterPanel games={allGames} bind:query {savedFilters} onsave={(n, i) => onsavefilter?.(n, i)} onclose={() => (filtersOpen = false)} />
{/if}

<style>
  .sidebar {
    width: 280px;
    flex: none;
    background: var(--bg);
    border-right: 1px solid #0e1218;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .home {
    margin: 8px;
    text-align: left;
    background: transparent;
    font-weight: 600;
  }
  .searchrow { display: flex; gap: 4px; align-items: flex-start; }
  .grow { flex: 1; min-width: 0; }
  .ftoggle { display: inline-flex; padding: 6px; }
  .ftoggle.on { background: var(--panel); }
  .controls { display: flex; flex-direction: column; gap: 6px; padding: 0 8px 8px; }
  ul { list-style: none; margin: 0; padding: 0; overflow-y: auto; flex: 1; }
  .item {
    display: flex; align-items: center; gap: 8px; width: 100%;
    background: transparent; border-radius: 0; padding: 5px 10px; text-align: left;
  }
  .item.active, .home.active { background: var(--panel); }
  .item.drop { outline: 2px solid #5fd35f; outline-offset: -2px; background: rgba(95, 211, 95, 0.15); }
  .icon { position: relative; width: 24px; height: 32px; border-radius: 3px; flex: none; overflow: hidden; }
  .title { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .upd { background: var(--warn); color: #1a1a1a; border-radius: 3px; padding: 0 5px; font-size: 10px; font-weight: 700; }
  .badge { color: #f0c040; }
  .empty { padding: 12px; color: var(--text-dim); }
</style>
