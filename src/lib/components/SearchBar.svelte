<script lang="ts">
  import { X } from "@lucide/svelte";
  import { activeChips, removeToken } from "$lib/facets";
  import { t } from "$lib/i18n/index.svelte";

  let {
    query = $bindable(),
    placeholder,
    inputEl = $bindable(),
  }: {
    query: string;
    placeholder?: string;
    inputEl?: HTMLInputElement;
  } = $props();

  const chips = $derived(activeChips(query));
</script>

<div class="searchbar">
  <input type="search" placeholder={placeholder ?? t("common.search")} bind:value={query} bind:this={inputEl} />
  {#if chips.length > 0}
    <div class="chips">
      {#each chips as c (c.index)}
        <span class="chip" class:neg={c.neg}>
          <span class="txt">{c.neg ? "−" : ""}{c.label}</span>
          <button type="button" class="x" aria-label={t("filter.removeChip")} title={t("filter.removeChip")}
            onclick={() => (query = removeToken(query, c.index))}><X size={12} /></button>
        </span>
      {/each}
    </div>
  {/if}
</div>

<style>
  .searchbar { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
  input { width: 100%; box-sizing: border-box; }
  .chips { display: flex; flex-wrap: wrap; gap: 4px; }
  .chip { display: inline-flex; align-items: center; gap: 2px; max-width: 100%; background: var(--panel); border: 1px solid #3a4f66;
    border-radius: 10px; padding: 0 2px 0 8px; font-size: 12px; }
  .chip.neg { border-color: var(--danger); }
  .txt { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .x { display: inline-flex; background: transparent; border: 0; padding: 2px; color: var(--text-dim); cursor: pointer; }
  .x:hover { color: var(--text); }
</style>
