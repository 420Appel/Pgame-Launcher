<script lang="ts">
  import { X, Tag } from "@lucide/svelte";
  import type { SavedFilter } from "$lib/api";
  import { filterIcon } from "$lib/icons";
  import { t } from "$lib/i18n/index.svelte";

  let {
    filters,
    active,
    onapply,
    ondelete,
    variant,
  }: {
    filters: SavedFilter[];
    /** Current search query: the filter with the same query is active. */
    active: string;
    onapply: (q: string) => void;
    ondelete: (name: string) => void;
    variant: "list" | "rail";
  } = $props();
</script>

{#if filters.length > 0}
  <ul class="saved {variant}" aria-label={t("filter.saved")}>
    {#each filters as f (f.name)}
      {@const Icon = filterIcon[f.icon] ?? Tag}
      <li>
        <button type="button" class="apply" class:on={f.query.trim() !== "" && f.query === active} title={variant === "rail" ? `${f.name}\n${f.query}` : f.query}
          aria-label={f.name} onclick={() => onapply(f.query)}
          oncontextmenu={(e) => { if (variant === "rail") { e.preventDefault(); ondelete(f.name); } }}>
          <Icon size={variant === "rail" ? 20 : 14} />
          {#if variant === "list"}<span class="name">{f.name}</span>{/if}
        </button>
        {#if variant === "list"}
          <button type="button" class="del" aria-label={`${t("filter.delete")}: ${f.name}`} title={t("filter.delete")}
            onclick={() => ondelete(f.name)}><X size={12} /></button>
        {/if}
      </li>
    {/each}
  </ul>
{/if}

<style>
  .saved { list-style: none; margin: 0; padding: 0; }
  .list { display: flex; flex-direction: column; padding: 0 0 6px; }
  .list li { display: flex; align-items: center; }
  .rail { display: flex; flex-direction: column; align-items: center; gap: 4px; }
  .apply { display: flex; align-items: center; gap: 8px; background: transparent; border: 0; color: inherit; cursor: pointer; padding: 4px 10px; text-align: left; }
  .list .apply { flex: 1; min-width: 0; border-radius: 0; }
  .rail .apply { padding: 8px; border-radius: 6px; }
  .apply:hover { background: var(--panel-hover); }
  .apply.on { background: var(--panel); color: var(--accent); }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .del { display: inline-flex; background: transparent; border: 0; padding: 4px 8px; color: var(--text-dim); cursor: pointer; }
  .del:hover { color: var(--text); }
</style>
