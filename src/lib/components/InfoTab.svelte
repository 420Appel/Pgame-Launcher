<script lang="ts">
  import { openUrl } from "@tauri-apps/plugin-opener";
  import * as api from "$lib/api";
  import type { GameDetails, MetaField, MetaInfo, VersionInfo } from "$lib/api";
  import { engineName, relativeTime } from "$lib/format";
  import { isWebUrl } from "$lib/attachments";
  import { formatPlaytime } from "$lib/play";
  import { descriptionParagraphs, isUserEdited, parseTags, siteName, stateKey, tagsToText } from "$lib/meta";
  import { extraRows, fieldSourceLabel, sourcesOfTag } from "$lib/provenance";
  import { t } from "$lib/i18n/index.svelte";
  import ConfirmDialog from "./ConfirmDialog.svelte";

  let {
    details,
    current,
    meta,
    gameId,
    readOnly = false,
    onerror,
    ontoast,
    onreload,
    onsearch,
  }: {
    details: GameDetails | null;
    current: VersionInfo;
    meta: MetaInfo | null;
    gameId: number;
    readOnly?: boolean;
    onerror: (e: unknown) => void;
    ontoast: (text: string) => void;
    /** Reload details and metadata after a change. */
    onreload: () => void;
    /** Opens the search window; with a site, only for that source. */
    onsearch: (site?: string) => void;
  } = $props();

  // Sources that can be searched manually (SteamGridDB only supplies images).
  const SEARCH_SITES = ["otomi", "kimochi", "ryuu", "f95", "dlsite", "vndb", "egs", "fanza", "bangumi"];
  let showSites = $state(false);

  let editing = $state<MetaField | null>(null);
  let draft = $state("");
  let busy = $state(false);
  let confirmClear = $state(false);

  const edited = (f: MetaField) => isUserEdited(meta?.userEdited ?? [], f);
  const paragraphs = $derived(descriptionParagraphs(details?.description));
  // Close an open edit when switching to another game.
  $effect(() => { void gameId; editing = null; });

  async function open(url: string) {
    if (!isWebUrl(url)) { onerror(t("info.httpsOnly")); return; }
    try { await openUrl(url); } catch (e) { onerror(e); }
  }

  async function guard(f: () => Promise<void>) {
    busy = true;
    try { await f(); } catch (e) { onerror(e); }
    busy = false;
  }

  function startEdit(f: MetaField) {
    if (!details) return;
    draft = f === "description" ? (details.description ?? "") : f === "tags" ? tagsToText(details.tags) : (details.developer ?? "");
    editing = f;
  }

  const save = () => guard(async () => {
    const f = editing;
    if (!f) return;
    await api.metaSetField(gameId, f, f === "tags" ? parseTags(draft) : draft.trim());
    editing = null;
    onreload();
  });

  const reset = (f: MetaField) => guard(async () => {
    await api.metaResetField(gameId, f);
    // The value stays until the next refresh: for a linked game, schedule it now.
    if (meta && meta.sources.length > 0) await api.metaRefresh(gameId);
    ontoast(t("meta.resetDone"));
    onreload();
  });

  const unlink = (site: string) => guard(async () => { await api.metaUnlink(gameId, site); onreload(); });
  const clearMeta = () => guard(async () => {
    confirmClear = false;
    await api.metaClear(gameId);
    ontoast(t("meta.clearDone"));
    onreload();
  });
  const refresh = () => guard(async () => { await api.metaRefresh(gameId); ontoast(t("meta.refreshQueued")); onreload(); });
</script>

{#snippet tools(f: MetaField)}
  {#if edited(f)}<span class="manual">{t("meta.by.you")}</span>
    <button class="link" disabled={readOnly || busy} onclick={() => reset(f)}>{t("meta.reset")}</button>
  {:else}
    {@const src = fieldSourceLabel(f, meta?.fieldSources ?? {})}
    {#if src}<span class="from" title={t("meta.by.tip", { site: siteName(src) })}>{siteName(src)}</span>{/if}
  {/if}
  <button class="link" disabled={readOnly || busy} onclick={() => startEdit(f)}>{t("meta.edit")}</button>
{/snippet}

{#snippet editor(multiline: boolean, hint: string | null)}
  {#if multiline}
    <textarea bind:value={draft} rows="8" disabled={busy}></textarea>
  {:else}
    <input type="text" bind:value={draft} disabled={busy} onkeydown={(e) => e.key === "Enter" && save()} />
  {/if}
  {#if hint}<small class="dim">{hint}</small>{/if}
  <div class="btns">
    <button class="ok" disabled={busy} onclick={save}>{t("common.save")}</button>
    <button disabled={busy} onclick={() => (editing = null)}>{t("common.cancel")}</button>
  </div>
{/snippet}

<div class="tab">
  {#if details?.manifestError}
    <div class="warn">{t("info.corruptManifest")}</div>
  {/if}
  {#if !details}
    <p class="dim">{t("common.loading")}</p>
  {:else}
    <div class="status">
      <span class="state {meta?.state ?? 'none'}">{meta?.queued ? t("meta.status.queued") : t(stateKey(meta?.state ?? null))}</span>
      {#if meta?.checkedAt}<span class="dim">{t("meta.status.checked", { when: relativeTime(meta.checkedAt) })}</span>{/if}
      <span class="grow"></span>
      {#if meta && meta.sources.length > 0}
        <button disabled={readOnly || busy || meta.queued} onclick={refresh}>{t("meta.refresh")}</button>
      {/if}
      <button disabled={readOnly} onclick={() => onsearch()}>{t("meta.search")}</button>
      <span class="sitemenu">
        <button disabled={readOnly} aria-haspopup="menu" aria-expanded={showSites} onclick={() => (showSites = !showSites)}>{t("meta.searchOn")}</button>
        {#if showSites}
          <ul class="menu" role="menu">
            {#each SEARCH_SITES as s (s)}
              <li role="none"><button role="menuitem" onclick={() => { showSites = false; onsearch(s); }}>{siteName(s)}</button></li>
            {/each}
          </ul>
        {/if}
      </span>
      <button disabled={readOnly || busy} onclick={() => (confirmClear = true)}>{t("meta.clear")}</button>
    </div>
    {#if meta?.message && (meta.state === "error" || meta.state === "notFound")}
      <p class="dim msg">{meta.message}</p>
    {/if}

    <div class="head">
      <span class="label">{t("info.description")}</span>
      {#if editing !== "description"}{@render tools("description")}{/if}
    </div>
    {#if editing === "description"}
      {@render editor(true, null)}
    {:else if paragraphs.length === 0}
      <p class="desc dim">{t("info.noDescription")}</p>
    {:else}
      {#each paragraphs as p, i (i)}<p class="desc">{p}</p>{/each}
    {/if}

    <dl>
      <dt>{t("info.developer")}</dt>
      <dd>
        {#if editing === "developer"}
          {@render editor(false, null)}
        {:else}
          <span class:dim={!details.developer}>{details.developer ?? "—"}</span>
          {@render tools("developer")}
        {/if}
      </dd>
      {#each extraRows(meta?.extra, t("info.present")) as row (row.field)}
        <dt>{t(row.labelKey, row.labelArgs)}</dt>
        <dd>
          <span>{row.value}</span>
          {#if isUserEdited(meta?.userEdited ?? [], row.field)}
            <span class="manual">{t("meta.by.you")}</span>
          {:else}
            {@const src = fieldSourceLabel(row.field, meta?.fieldSources ?? {})}
            {#if src}<span class="from" title={t("meta.by.tip", { site: siteName(src) })}>{siteName(src)}</span>{/if}
          {/if}
        </dd>
      {/each}
      <dt>{t("detail.engine")}</dt><dd>{engineName(current.engine)}</dd>
      <dt>{t("info.totalPlaytime")}</dt><dd>{formatPlaytime(details.playtimeSecs)}</dd>
      <dt>{t("info.tags")}</dt>
      <dd>
        {#if editing === "tags"}
          {@render editor(false, t("meta.tagsHint"))}
        {:else}
          <span class="tags">
            {#each details.tags as tag (tag)}
              {@const from = edited("tags") ? [] : sourcesOfTag(tag, meta?.tagSources ?? {})}
              <span class="tag" title={from.length ? t("meta.by.tip", { site: from.map(siteName).join(", ") }) : undefined}>{tag}</span>
            {/each}
            {#if details.tags.length === 0}<span class="dim">—</span>{/if}
          </span>
          {@render tools("tags")}
        {/if}
      </dd>
      {#if details.sources.length}
        <dt>{t("info.sources")}</dt>
        <dd>
          {#each details.sources as s (s.url)}
            <div class="src"><b>{siteName(s.site)}</b>: <span class="url">{s.url}</span>
              <button class="link" onclick={() => open(s.url)}>{t("info.openLink")}</button>
              <button class="link" disabled={readOnly || busy} onclick={() => unlink(s.site)}>{t("meta.unlink")}</button></div>
          {/each}
        </dd>
      {/if}
    </dl>
  {/if}
</div>

{#if confirmClear}
  <ConfirmDialog text={t("meta.clearConfirm")} confirmLabel={t("meta.clear")}
    onconfirm={clearMeta} oncancel={() => (confirmClear = false)} />
{/if}

<style>
  .tab { padding: 16px 32px 32px; max-width: 900px; }
  .warn { background: var(--warn); color: #1a1a1a; padding: 8px 12px; border-radius: 3px; margin-bottom: 12px; }
  .dim { color: var(--text-dim); }
  .status { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; margin-bottom: 12px; }
  .grow { flex: 1; }
  .state { border-radius: 3px; padding: 1px 8px; font-size: 12px; background: var(--panel); }
  .state.linked { background: #3d7a1d; color: #fff; }
  .state.needsChoice { background: var(--warn); color: #1a1a1a; }
  .state.error { background: var(--danger); color: #fff; }
  .msg { margin: -4px 0 12px; font-size: 12px; }
  .head { display: flex; align-items: center; gap: 8px; margin-bottom: 6px; }
  .label { color: var(--text-dim); font-size: 12px; text-transform: uppercase; }
  .desc { white-space: pre-line; margin: 0 0 10px; overflow-wrap: anywhere; line-height: 1.5; }
  dl { display: grid; grid-template-columns: max-content 1fr; gap: 8px 20px; margin: 16px 0 0; }
  dt { color: var(--text-dim); font-size: 12px; text-transform: uppercase; padding-top: 2px; }
  dd { margin: 0; overflow-wrap: anywhere; display: flex; flex-wrap: wrap; align-items: baseline; gap: 4px 8px; }
  .tags { display: flex; flex-wrap: wrap; gap: 6px; }
  .tag { background: var(--panel); border-radius: 3px; padding: 1px 8px; font-size: 12px; }
  .src { width: 100%; }
  .url { color: var(--text-dim); }
  .link { background: transparent; color: var(--accent); padding: 0 6px; }
  .from { font-size: 11px; color: var(--text-dim); border: 1px solid #3a4f66; border-radius: 3px; padding: 0 6px; }
  .sitemenu { position: relative; }
  .menu { position: absolute; z-index: 10; left: 0; top: 100%; margin: 4px 0 0; padding: 4px; list-style: none; min-width: 160px;
    background: #1b2838; border: 1px solid #3a4f66; border-radius: 3px; box-shadow: 0 4px 16px rgba(0, 0, 0, 0.6); }
  .menu button { width: 100%; text-align: left; background: transparent; }
  .menu button:hover:not(:disabled) { background: var(--panel-hover); }
  .manual { font-size: 11px; background: #4a4a2a; color: #e8d890; border-radius: 3px; padding: 0 6px; }
  textarea, dd input { width: 100%; font: inherit; color: var(--text); background: #101822; border: 1px solid #3a4f66; border-radius: 3px; padding: 6px 8px; }
  textarea { resize: vertical; }
  .btns { display: flex; gap: 8px; width: 100%; margin-bottom: 8px; }
  .ok { background: var(--play-to); color: #fff; }
</style>
