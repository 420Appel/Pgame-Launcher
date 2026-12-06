<script lang="ts">
  import type { GameSummary, PlaySessionView, VersionInfo } from "$lib/api";
  import { engineName, relativeTime } from "$lib/format";
  import { assetUrl } from "$lib/media";
  import { formatPlaytime, sessionFor } from "$lib/play";
  import { newestAdded } from "$lib/search";
  import { heroMeta } from "$lib/ubiquity";
  import { needsRepairFirst } from "$lib/repair";
  import { updateLabel, versionLabel } from "$lib/meta";
  import { t } from "$lib/i18n/index.svelte";
  import PlayButton from "../PlayButton.svelte";

  let {
    game, description, busy, readOnly, onplay, ondetails,
    sessions = [], onpickexe = () => {}, onsetdefault = () => {}, ontag,
  }: {
    game: GameSummary;
    description: string | null;
    busy: boolean;
    readOnly: boolean;
    onplay: (v: VersionInfo) => void;
    ondetails?: () => void;
    sessions?: PlaySessionView[];
    onpickexe?: (v: VersionInfo) => void;
    onsetdefault?: (gameId: number, versionId: number | null) => void;
    /** Tag clicked: the shell sets the query and opens the library. */
    ontag?: (tag: string) => void;
  } = $props();

  const current = $derived(game.versions.find((v) => v.id === game.defaultVersionId) ?? game.versions[0]);
  const session = $derived(current ? sessionFor(sessions, current.id) : null);
  const meta = $derived(heroMeta({
    developer: game.developer, released: game.released, rating: game.rating,
    engine: current ? engineName(current.engine) : null,
  }));
  const added = $derived(newestAdded(game));
  /** Logo path that failed to load; falls back to the text title (a different logo or game is tried again). */
  let badLogo = $state<string | null>(null);
</script>

<!-- Info overlay only: the art comes from the shell's stage behind the content. -->
{#key game.id}
  <section class="hero">
    <div class="content">
      {#if game.logo && badLogo !== game.logo}
        <img class="logo" src={assetUrl(game.logo)} alt={game.title} onerror={() => (badLogo = game.logo)} />
      {:else}
        <h1>{game.title}</h1>
      {/if}
      {#if meta.length}<div class="meta">{meta.join(" • ")}</div>{/if}
      {#if game.tags.length}
        <div class="tags">
          {#each game.tags.slice(0, 6) as tag (tag)}
            <button type="button" class="chip" onclick={() => ontag?.(tag)}>{tag}</button>
          {/each}
        </div>
      {/if}
      {#if description}<p class="desc">{description}</p>{/if}
      <div class="stats">
        {t("ub.playtime", { time: formatPlaytime(game.playtimeSecs) })}
        · {t("ub.lastPlayed", { when: relativeTime(game.lastPlayed) })}
        {#if added > 0}· {t("ub.added", { when: relativeTime(added) })}{/if}
      </div>
      <div class="actions">
        {#if current}
          <PlayButton versions={game.versions} defaultVersion={current} disabled={busy} {readOnly} {onplay} onpick={onpickexe}
            gameId={game.id} pinned={game.defaultPinned} {onsetdefault} {session} />
        {:else if needsRepairFirst(game)}
          <button type="button" class="details" disabled title={t("repair.first")}>{t("repair.first")}</button>
        {/if}
        {#if ondetails}<button type="button" class="details" onclick={ondetails}>{t("ub.details")}</button>{/if}
        {#if game.update}<span class="update" title={updateLabel(game.update, t)}>{t("ub.updateTo", { version: versionLabel(game.update.version) })}</span>{/if}
      </div>
    </div>
  </section>
{/key}

<style>
  .hero { position: relative; display: flex; align-items: flex-start; animation: info-in 200ms ease; }
  @keyframes info-in { from { opacity: 0; } to { opacity: 1; } }
  .content { position: relative; display: flex; flex-direction: column; gap: 10px; padding: 32px 28px 0; max-width: min(720px, 90%); }
  h1 { margin: 0; font-size: 44px; font-weight: 700; color: #fff; text-shadow: 0 2px 10px #000; overflow-wrap: anywhere; }
  .logo { max-width: 520px; max-height: 220px; width: auto; height: auto; object-fit: contain; object-position: left top; align-self: flex-start; }
  .meta { color: #d0d4dc; font-size: 14px; }
  .tags { display: flex; flex-wrap: wrap; gap: 6px; }
  .chip { padding: 2px 10px; border-radius: 12px; font-size: 12px; background: rgba(255, 255, 255, 0.12); border: 0; color: #e6e8ec; cursor: pointer; }
  .chip:hover { background: var(--ub-accent, #e0457b); color: #fff; }
  .desc {
    margin: 0; color: #cfd3da; font-size: 14px; line-height: 1.45; overflow: hidden;
    display: -webkit-box; -webkit-line-clamp: 4; line-clamp: 4; -webkit-box-orient: vertical;
  }
  .stats { color: #9aa0ab; font-size: 12px; }
  .actions { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; margin-top: 4px; }
  .details { background: rgba(255, 255, 255, 0.12); border-color: transparent; }
  .update { background: var(--warn); color: #1a1a1a; border-radius: 3px; padding: 4px 10px; font-weight: 700; font-size: 13px; }
  @media (prefers-reduced-motion: reduce) { .hero { animation: none; } }
</style>
