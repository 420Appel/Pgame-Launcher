<script lang="ts">
  import { X } from "@lucide/svelte";
  import type { GameSummary } from "$lib/api";
  import type { Op } from "$lib/search";
  import { norm } from "$lib/search";
  import { chipState, cycleChip, engineCounts, sourceCounts, statusCounts, tagCounts, type Count } from "$lib/facets";
  import { FILTER_ICON_IDS, filterIcon } from "$lib/icons";
  import { t } from "$lib/i18n/index.svelte";
  import { knownTagSet } from "$lib/search";
  import type { SavedFilter } from "$lib/api";

  let {
    games,
    query = $bindable(),
    onsave,
    onclose,
    savedFilters = [],
  }: {
    games: GameSummary[];
    query: string;
    /** May return true/false (also async); only on `false` does the form stay open. */
    onsave: (name: string, icon: string) => void | boolean | Promise<boolean | void>;
    /** Existing filters, for the client-side check for duplicate name and maximum. */
    savedFilters?: Pick<SavedFilter, "name">[];
    onclose: () => void;
  } = $props();

  const TAG_LIMIT = 200;
  const MAX_FILTERS = 14;
  let saveError = $state("");
  let tagSearch = $state("");
  let saving = $state(false);
  let name = $state("");
  let icon = $state("tag");

  const tags = $derived(tagCounts(games));
  const knownTags = $derived(knownTagSet(games));
  const engines = $derived(engineCounts(games));
  const sources = $derived(sourceCounts(games));
  const statuses = $derived(statusCounts(games, Math.floor(Date.now() / 1000)));
  const shownTags = $derived.by(() => {
    const n = norm(tagSearch);
    const list = n === "" ? tags : tags.filter((c) => norm(c.label).includes(n) || c.key.includes(n));
    return list.slice(0, TAG_LIMIT);
  });

  function stateTitle(s: string) {
    return s === "include" ? t("filter.include") : s === "exclude" ? t("filter.exclude") : "";
  }

  async function submit(e: Event) {
    e.preventDefault();
    const n = name.trim();
    if (n === "") return;
    if (savedFilters.length >= MAX_FILTERS) { saveError = t("filter.error.max", { max: MAX_FILTERS }); return; }
    const lower = n.toLowerCase();
    if (savedFilters.some((f) => f.name.trim().toLowerCase() === lower)) { saveError = t("filter.error.duplicate"); return; }
    saveError = "";
    let ok: boolean | void = true;
    try { ok = await onsave(n, icon); } catch { ok = false; }
    if (ok === false) { saveError = t("filter.error.failed"); return; }
    saving = false;
    name = "";
    icon = "tag";
  }
</script>

{#snippet chip(op: Op, c: Count)}
  {@const s = chipState(query, op, c.key, knownTags)}
  <button type="button" class="fchip {s}" aria-pressed={s === "off" ? "false" : "true"} title={stateTitle(s)}
    onclick={() => (query = cycleChip(query, op, c.key, knownTags))}>
    {#if s === "exclude"}<span aria-hidden="true">−</span>{/if}<span class="lbl">{c.label}</span><span class="n">{c.count}</span>
  </button>
{/snippet}

<section class="panel" aria-label={t("filter.title")}>
  <header>
    <h3>{t("filter.title")}</h3>
    <button type="button" class="ic" aria-label={t("common.close")} onclick={onclose}><X size={16} /></button>
  </header>
  <div class="scroll">
    <h4>{t("filter.status")}</h4>
    <div class="chips">{#each statuses as c (c.key)}{@render chip("status", c)}{/each}</div>
    {#if engines.length > 0}
      <h4>{t("filter.engine")}</h4>
      <div class="chips">{#each engines as c (c.key)}{@render chip("engine", c)}{/each}</div>
    {/if}
    {#if sources.length > 0}
      <h4>{t("filter.source")}</h4>
      <div class="chips">{#each sources as c (c.key)}{@render chip("source", c)}{/each}</div>
    {/if}
    <h4>{t("filter.tags")}</h4>
    <input type="search" placeholder={t("filter.searchTags")} bind:value={tagSearch} />
    <div class="chips">{#each shownTags as c (c.key)}{@render chip("tag", c)}{/each}</div>
  </div>
  <footer>
    {#if saving}
      <form onsubmit={submit}>
        <input type="text" placeholder={t("filter.name")} aria-label={t("filter.name")} maxlength="40" bind:value={name} oninput={() => (saveError = "")} />
        {#if saveError}<p class="err" role="alert">{saveError}</p>{/if}
        <div class="icons" role="radiogroup" aria-label={t("filter.icon")}>
          {#each FILTER_ICON_IDS as id (id)}
            {@const Icon = filterIcon[id]}
            <button type="button" class="ic" class:sel={icon === id} role="radio" aria-checked={icon === id} aria-label={t(`filter.icon.${id}` as never)} title={t(`filter.icon.${id}` as never)}
              onclick={() => (icon = id)}><Icon size={16} /></button>
          {/each}
        </div>
        <div class="row">
          <button type="submit" disabled={name.trim() === ""}>{t("filter.save")}</button>
          <button type="button" onclick={() => { saving = false; saveError = ""; }}>{t("common.cancel")}</button>
        </div>
      </form>
    {:else}
      <div class="row">
        <button type="button" onclick={() => (saving = true)} disabled={query.trim() === ""}>{t("filter.save")}</button>
        <button type="button" onclick={() => (query = "")} disabled={query === ""}>{t("filter.clear")}</button>
      </div>
    {/if}
  </footer>
</section>

<style>
  .panel { width: 300px; flex: none; display: flex; flex-direction: column; min-height: 0; background: var(--bg-2); border-right: 1px solid #0e1218; }
  header { display: flex; align-items: center; justify-content: space-between; padding: 8px 10px; }
  h3 { margin: 0; font-size: 14px; }
  h4 { margin: 12px 0 6px; font-size: 12px; color: var(--text-dim); text-transform: uppercase; letter-spacing: 0.05em; }
  .scroll { flex: 1; overflow-y: auto; padding: 0 10px 10px; }
  .scroll input { width: 100%; box-sizing: border-box; margin-bottom: 6px; }
  .chips { display: flex; flex-wrap: wrap; gap: 4px; }
  .fchip { display: inline-flex; align-items: center; gap: 4px; padding: 1px 8px; border-radius: 10px; font-size: 12px; cursor: pointer;
    background: var(--bg); border: 1px solid #3a4f66; color: inherit; }
  .fchip:hover { background: var(--panel-hover); }
  .fchip.include { background: var(--panel); border-color: var(--accent); }
  .fchip.exclude { background: #4a2420; border-color: var(--danger); }
  .n { color: var(--text-dim); font-size: 11px; }
  .lbl { max-width: 190px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  footer { padding: 10px; border-top: 1px solid #0e1218; }
  footer form { display: flex; flex-direction: column; gap: 8px; }
  .row { display: flex; gap: 8px; }
  .err { margin: 0; font-size: 12px; color: var(--danger); }
  .icons { display: flex; flex-wrap: wrap; gap: 2px; }
  .ic { display: inline-flex; background: transparent; border: 1px solid transparent; padding: 4px; border-radius: 4px; color: inherit; cursor: pointer; }
  .ic.sel { border-color: var(--accent); background: var(--panel); }
</style>
