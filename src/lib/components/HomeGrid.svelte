<script lang="ts">
  import type { GameSummary } from "$lib/api";
  import Cover from "./Cover.svelte";
  import { t } from "$lib/i18n/index.svelte";

  let { games, onselect }: { games: GameSummary[]; onselect: (id: number) => void } = $props();

  const recent = $derived(
    [...games]
      .filter((g) => g.lastPlayed !== null)
      .sort((a, b) => (b.lastPlayed ?? 0) - (a.lastPlayed ?? 0))
      .slice(0, 8),
  );
</script>

{#snippet tile(g: GameSummary)}
  <button class="tile" onclick={() => onselect(g.id)}>
    <Cover path={g.cover} title={g.title} letterSize="3em" />
    {#if g.needsAttention}<span class="badge">⚠</span>{/if}
    {#if g.update}<span class="upd">{t("update.badge")}</span>{/if}
    <span class="name">{g.title}</span>
  </button>
{/snippet}

<div class="home">
  {#if recent.length > 0}
    <h2>{t("home.recent")}</h2>
    <div class="grid">
      {#each recent as g (g.id)}{@render tile(g)}{/each}
    </div>
  {/if}
  <h2>{t("home.all")}</h2>
  <div class="grid">
    {#each games as g (g.id)}{@render tile(g)}{/each}
  </div>
  {#if games.length === 0}
    <p class="empty">{t("home.empty")}</p>
  {/if}
</div>

<style>
  .home { padding: 16px 24px; }
  h2 { font-size: 13px; text-transform: uppercase; letter-spacing: 0.05em; color: var(--text-dim); margin: 12px 0; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(150px, 1fr)); gap: 14px; }
  .tile {
    position: relative; aspect-ratio: 2 / 3; border-radius: 4px; padding: 10px;
    display: flex; align-items: flex-end; text-align: left; color: #fff;
    box-shadow: 0 2px 8px rgba(0, 0, 0, 0.4); transition: transform 0.1s;
  }
  .tile:hover:not(:disabled) { transform: scale(1.03); }
  .name { position: relative; font-weight: 700; font-size: 15px; text-shadow: 0 1px 3px #000; overflow-wrap: anywhere; }
  .tile::after { content: ""; position: absolute; inset: 0; border-radius: inherit; pointer-events: none;
    background: linear-gradient(to top, rgba(0, 0, 0, 0.75), rgba(0, 0, 0, 0) 55%); }
  .name, .badge { z-index: 1; }
  .upd { position: absolute; top: 6px; left: 8px; z-index: 1; background: var(--warn); color: #1a1a1a; border-radius: 3px; padding: 1px 6px; font-size: 11px; font-weight: 700; }
  .badge { position: absolute; top: 6px; right: 8px; color: #f0c040; }
  .empty { color: var(--text-dim); }
</style>
