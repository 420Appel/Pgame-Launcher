<script lang="ts">
  import { metaMedia } from "$lib/api";
  import { assetUrl } from "$lib/media";
  import { lightboxStep } from "$lib/meta";
  import { t } from "$lib/i18n/index.svelte";

  let { gameId, reloadKey = 0, onerror }: { gameId: number; reloadKey?: number; onerror: (e: unknown) => void } = $props();

  let shots = $state<string[] | null>(null);
  let open = $state<number | null>(null);
  let box: HTMLDivElement | undefined = $state();
  let opener: HTMLElement | null = null;

  // Move focus to the lightbox on open and back to the thumbnail on close.
  $effect(() => {
    if (open !== null && box) {
      if (!opener) opener = document.activeElement as HTMLElement | null;
      box.focus();
    } else if (open === null && opener) {
      const o = opener;
      opener = null;
      if (o.isConnected) o.focus();
    }
  });

  $effect(() => {
    const id = gameId;
    void reloadKey;
    let stale = false;
    metaMedia(id)
      .then((m) => { if (!stale) shots = m.screenshots; })
      .catch((e) => { if (!stale) { shots = []; onerror(e); } });
    return () => { stale = true; };
  });
  // Another game: show no lightbox or old list.
  $effect(() => { void gameId; shots = null; open = null; });

  function onkey(e: KeyboardEvent) {
    if (open === null || !shots) return;
    if (e.key === "Escape") { open = null; e.preventDefault(); return; }
    const next = lightboxStep(open, shots.length, e.key);
    if (next !== open || ["ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) { open = next; e.preventDefault(); }
  }
</script>

<svelte:window onkeydown={onkey} />

<div class="tab">
  {#if shots === null}
    <p class="dim">{t("common.loading")}</p>
  {:else if shots.length === 0}
    <p class="dim">{t("shots.empty")}</p>
  {:else}
    <div class="grid">
      {#each shots as s, i (s)}
        <button class="thumb" aria-label={t("shots.open", { n: i + 1 })} onclick={() => (open = i)}>
          <img src={assetUrl(s)} alt="" loading="lazy" decoding="async" />
        </button>
      {/each}
    </div>
  {/if}
</div>

{#if open !== null && shots && shots[open]}
  <!-- svelte-ignore a11y_click_events_have_key_events (keys via svelte:window; also closes with the button) -->
  <div class="lightbox" bind:this={box} role="dialog" aria-modal="true" aria-label={t("shots.counter", { n: open + 1, total: shots.length })}
    tabindex="-1" onclick={() => (open = null)}>
    <img src={assetUrl(shots[open])} alt="" />
    {#if shots.length > 1}
      <button class="nav prev" aria-label={t("shots.prev")} onclick={(e) => { e.stopPropagation(); open = lightboxStep(open!, shots!.length, "ArrowLeft"); }}>‹</button>
      <button class="nav next" aria-label={t("shots.next")} onclick={(e) => { e.stopPropagation(); open = lightboxStep(open!, shots!.length, "ArrowRight"); }}>›</button>
    {/if}
    <span class="count">{t("shots.counter", { n: open + 1, total: shots.length })}</span>
    <button class="close" aria-label={t("common.close")} onclick={(e) => { e.stopPropagation(); open = null; }}>✕</button>
  </div>
{/if}

<style>
  .tab { padding: 16px 32px 32px; }
  .dim { color: var(--text-dim); }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 10px; }
  .thumb { padding: 0; aspect-ratio: 16 / 9; overflow: hidden; background: #101822; border-radius: 3px; }
  .thumb img { width: 100%; height: 100%; object-fit: cover; display: block; transition: transform 0.15s; }
  .thumb:hover img { transform: scale(1.04); }
  .lightbox { position: fixed; inset: 0; z-index: 80; background: rgba(0, 0, 0, 0.9); display: grid; place-items: center; }
  .lightbox img { max-width: 92vw; max-height: 88vh; object-fit: contain; }
  .nav { position: absolute; top: 50%; transform: translateY(-50%); font-size: 36px; line-height: 1; padding: 10px 16px; background: rgba(0, 0, 0, 0.5); }
  .prev { left: 16px; }
  .next { right: 16px; }
  .close { position: absolute; top: 16px; right: 16px; background: rgba(0, 0, 0, 0.5); }
  .count { position: absolute; bottom: 14px; left: 50%; transform: translateX(-50%); color: var(--text-dim); }
</style>
