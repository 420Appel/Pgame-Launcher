<script lang="ts" module>
  export type RailView = "home" | "library" | "detail" | "import" | "attachments" | "organizer" | "wiki";
</script>

<script lang="ts">
  import { House, LayoutGrid, Plus, Paperclip, FolderTree, RefreshCw, Settings, BookOpen } from "@lucide/svelte";
  import type { SavedFilter } from "$lib/api";
  import SavedFilters from "../SavedFilters.svelte";
  import { t } from "$lib/i18n/index.svelte";

  let {
    view,
    query,
    savedFilters,
    busy = false,
    canRescan = true,
    attentionCount = 0,
    looseCount = 0,
    onnav,
    onapplyfilter,
    ondeletefilter,
    onrescan,
    onsettings,
  }: {
    view: RailView;
    query: string;
    savedFilters: SavedFilter[];
    busy?: boolean;
    canRescan?: boolean;
    attentionCount?: number;
    looseCount?: number;
    onnav: (v: RailView) => void;
    onapplyfilter: (q: string) => void;
    ondeletefilter: (name: string) => void;
    onrescan: () => void;
    onsettings: () => void;
  } = $props();
</script>

<nav class="rail" aria-label={t("ub.nav")}>
  {#snippet item(label: string, active: boolean, click: () => void, Icon: typeof House, count = 0, disabled = false)}
    <button type="button" class="it" class:active title={label} aria-label={label} aria-current={active ? "page" : undefined}
      {disabled} onclick={click}>
      <Icon size={22} />
      {#if count > 0}<span class="cnt">{count}</span>{/if}
    </button>
  {/snippet}
  {@render item(t("ub.home"), view === "home", () => onnav("home"), House)}
  {@render item(t("ub.library"), view === "library" || view === "detail", () => onnav("library"), LayoutGrid)}
  {@render item(t("ub.add"), view === "import", () => onnav("import"), Plus, attentionCount, busy)}
  {#if savedFilters.length > 0}
    <div class="sep"></div>
    <SavedFilters filters={savedFilters} active={query} variant="rail" onapply={onapplyfilter} ondelete={ondeletefilter} />
  {/if}
  <div class="grow"></div>
  {@render item(t("ub.attachments"), view === "attachments", () => onnav("attachments"), Paperclip, looseCount, busy)}
  {@render item(t("ub.organizer"), view === "organizer", () => onnav("organizer"), FolderTree, 0, busy)}
  {@render item(t("ub.wiki"), view === "wiki", () => onnav("wiki"), BookOpen)}
  {@render item(t("ub.rescan"), false, onrescan, RefreshCw, 0, busy || !canRescan)}
  {@render item(t("ub.settings"), false, onsettings, Settings)}
</nav>

<style>
  .rail {
    width: 64px; flex: none; display: flex; flex-direction: column; align-items: center; gap: 4px;
    padding: 10px 0; background: #0a0c10; border-right: 1px solid #1a1d24; overflow-y: auto;
  }
  .grow { flex: 1; }
  .sep { width: 28px; height: 1px; background: #23272f; margin: 6px 0; }
  .it {
    position: relative; display: grid; place-items: center; width: 48px; height: 44px;
    background: transparent; border: 0; border-radius: 6px; color: var(--text-dim); cursor: pointer; padding: 0;
  }
  .it:hover:not(:disabled) { background: #1a1d24; color: var(--text); }
  .it:disabled { opacity: 0.4; cursor: default; }
  .it.active { color: #fff; }
  .it.active::before {
    content: ""; position: absolute; left: -8px; top: 8px; bottom: 8px; width: 3px; border-radius: 0 3px 3px 0;
    background: var(--ub-accent, #e0457b);
  }
  .cnt {
    position: absolute; top: 3px; right: 3px; min-width: 16px; padding: 0 4px; border-radius: 8px; text-align: center;
    background: var(--warn); color: #1a1a1a; font-size: 10px; font-weight: 700; line-height: 16px;
  }
</style>
