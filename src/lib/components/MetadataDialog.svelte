<script lang="ts">
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { onMount } from "svelte";
  import { metaLink, metaSearch, metaSearchSite, metaThumb } from "$lib/api";
  import type { ApplyReport, RankedCandidate, SiteError } from "$lib/api";
  import { isWebUrl } from "$lib/attachments";
  import { errorText } from "$lib/errors";
  import { t } from "$lib/i18n/index.svelte";
  import { confidenceClass, confidenceKey, createThumbLoader, isLinkable, siteErrorLine, siteName } from "$lib/meta";

  let {
    gameId,
    title,
    site = null,
    stored = [],
    storedWeak = false,
    readOnly = false,
    onlinked,
    onclose,
  }: {
    gameId: number;
    title: string;
    /** Search at this source only (even if it is off); `null` = all sources. */
    site?: string | null;
    /** Saved candidates (status "choice needed"): show immediately, without searching. */
    stored?: RankedCandidate[];
    /** The saved candidates are not sure hits ("nothing found"). */
    storedWeak?: boolean;
    readOnly?: boolean;
    onlinked: (r: ApplyReport) => void;
    onclose: () => void;
  } = $props();

  // svelte-ignore state_referenced_locally
  let query = $state(title);
  // svelte-ignore state_referenced_locally
  let results = $state<RankedCandidate[] | null>(stored.length > 0 ? stored : null);
  // svelte-ignore state_referenced_locally
  let showingStored = $state(stored.length > 0);
  let searching = $state(false);
  let linking = $state<string | null>(null);
  let pasted = $state("");
  let error = $state<string | null>(null);
  let siteErrors = $state<SiteError[]>([]);
  let thumbs = $state<Record<string, string | null>>({});
  let alive = true;
  let dialogEl: HTMLDivElement | undefined = $state();
  let queryEl: HTMLInputElement | undefined = $state();

  const loadThumb = createThumbLoader(metaThumb, () => !alive);
  const busy = $derived(searching || linking !== null);
  const heading = $derived(site ? t("meta.searchOnSite", { site: siteName(site) }) : t("meta.search"));

  function fetchThumbs(list: RankedCandidate[]) {
    for (const r of list) {
      const url = r.candidate.thumb;
      if (!url || url in thumbs) continue;
      thumbs[url] = null;
      loadThumb(url).then((d) => { if (alive && d) thumbs[url] = d; });
    }
  }

  async function search() {
    if (readOnly || searching) return;
    error = null;
    siteErrors = [];
    searching = true;
    try {
      const q = query.trim();
      const r = site ? await metaSearchSite(gameId, site, q || undefined) : await metaSearch(gameId, q || null);
      if (!alive) return;
      results = r.candidates;
      siteErrors = r.errors;
      showingStored = false;
      fetchThumbs(r.candidates);
    } catch (e) {
      if (alive) error = errorText(e);
    }
    searching = false;
  }

  async function link(url: string) {
    if (readOnly || busy) return;
    error = null;
    linking = url;
    try {
      const r = await metaLink(gameId, url);
      onlinked(r);
      onclose();
    } catch (e) {
      if (alive) error = errorText(e);
    }
    linking = null;
  }

  async function openPage(url: string) {
    if (!isWebUrl(url)) { error = t("info.httpsOnly"); return; }
    try { await openUrl(url); } catch (e) { error = errorText(e); }
  }

  const pastedOk = $derived(isLinkable(pasted));

  // Only close via the backdrop if nothing has been typed or changed.
  const dirty = $derived(query !== title || pasted !== "");

  onMount(() => {
    (queryEl ?? dialogEl)?.focus();
    if (results) fetchThumbs(results);
    else search();
    return () => { alive = false; };
  });
</script>

<div class="backdrop" role="presentation" onclick={() => { if (!dirty) onclose(); }}>
  <div class="dialog" bind:this={dialogEl} role="dialog" aria-modal="true" aria-label={heading} tabindex="-1"
    onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && onclose()}>
    <h3>{heading}</h3>
    {#if readOnly}<div class="warn">{t("app.readOnlyBanner")}</div>{/if}
    <form class="row" onsubmit={(e) => { e.preventDefault(); search(); }}>
      <input type="text" bind:this={queryEl} bind:value={query} placeholder={t("meta.queryPlaceholder")} disabled={readOnly} />
      <button type="submit" disabled={readOnly || busy}>{t("meta.searchBtn")}</button>
    </form>
    {#if error}<div class="err" role="alert">{error}</div>{/if}
    {#if siteErrors.length > 0}
      <div class="note" role="status">{t("meta.searchErrors")}
        {#each siteErrors as e (e.site)}<div>{siteErrorLine(e)}</div>{/each}
      </div>
    {/if}

    <div class="results">
      {#if searching}
        <p class="dim">{t("meta.searching")}</p>
      {:else if results && results.length === 0}
        <p class="dim">{t("meta.noResults")}</p>
      {:else if results}
        {#if showingStored}<p class="dim">{t(storedWeak ? "meta.weakHint" : "meta.chooseHint")}</p>{/if}
        {#each results as r (r.candidate.url)}
          {@const c = r.candidate}
          <div class="item">
            <div class="thumb">
              {#if c.thumb && thumbs[c.thumb]}<img src={thumbs[c.thumb]} alt="" />{/if}
            </div>
            <div class="text">
              <div class="line">
                <span class="site">{siteName(c.site)}</span>
                <span class="conf {confidenceClass(r.confidence)}">{t(confidenceKey(r.confidence))}</span>
              </div>
              <div class="ttl">{c.title}</div>
              <div class="meta">
                {#if c.developer}<span>{c.developer}</span>{/if}
                {#if c.version}<span>{c.version}</span>{/if}
                {#if c.rj_code}<span>{c.rj_code}</span>{/if}
              </div>
            </div>
            <div class="btns">
              <button class="ok" disabled={readOnly || busy} onclick={() => link(c.url)}>
                {linking === c.url ? t("meta.linking") : t("meta.link")}
              </button>
              <button class="plain" onclick={() => openPage(c.url)}>{t("meta.openPage")}</button>
            </div>
          </div>
        {/each}
      {/if}
    </div>

    <div class="paste">
      <label for="meta-paste">{t("meta.pasteLabel")}</label>
      <form class="row" onsubmit={(e) => { e.preventDefault(); if (pastedOk) link(pasted.trim()); }}>
        <input id="meta-paste" type="text" bind:value={pasted} placeholder={t("meta.pastePlaceholder")} disabled={readOnly} />
        <button type="submit" disabled={readOnly || busy || !pastedOk}>{linking === pasted.trim() ? t("meta.linking") : t("meta.link")}</button>
      </form>
      {#if pasted.trim() && !pastedOk}<small class="err">{t("meta.invalidUrl")}</small>{/if}
    </div>
    <div class="actions"><button onclick={onclose}>{t("common.close")}</button></div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.6); display: grid; place-items: center; z-index: 60; }
  .dialog { background: var(--bg-2); border: 1px solid #3a4f66; border-radius: 4px; padding: 20px; width: min(760px, 94vw);
    max-height: 90vh; display: flex; flex-direction: column; gap: 10px; }
  h3 { margin: 0; }
  .row { display: flex; gap: 8px; }
  .row input { flex: 1; }
  .warn { background: var(--warn); color: #1a1a1a; padding: 6px 10px; border-radius: 3px; }
  .err { color: #ff8a80; }
  .note { color: var(--text-dim); font-size: 12px; background: #101822; border-radius: 3px; padding: 6px 10px; }
  .dim { color: var(--text-dim); margin: 4px 0; }
  .results { overflow-y: auto; min-height: 120px; display: flex; flex-direction: column; gap: 6px; padding-right: 4px; }
  .item { display: flex; gap: 12px; align-items: center; background: #101822; border-radius: 3px; padding: 8px; }
  .thumb { width: 90px; height: 60px; flex: none; background: #0b1119; border-radius: 3px; overflow: hidden; }
  .thumb img { width: 100%; height: 100%; object-fit: cover; display: block; }
  .text { flex: 1; min-width: 0; }
  .line { display: flex; gap: 8px; align-items: center; margin-bottom: 2px; }
  .site, .conf { font-size: 11px; border-radius: 3px; padding: 1px 6px; }
  .site { background: var(--panel); }
  .conf.sure { background: #3d7a1d; color: #fff; }
  .conf.likely { background: var(--warn); color: #1a1a1a; }
  .conf.unlikely { background: #4a3a3a; color: #e0c0c0; }
  .ttl { font-weight: 600; overflow-wrap: anywhere; }
  .meta { display: flex; gap: 12px; color: var(--text-dim); font-size: 12px; flex-wrap: wrap; }
  .btns { display: flex; flex-direction: column; gap: 4px; align-items: stretch; flex: none; }
  .ok { background: var(--play-to); color: #fff; }
  .plain { background: transparent; color: var(--accent); font-size: 12px; padding: 2px 6px; }
  .paste { display: flex; flex-direction: column; gap: 4px; border-top: 1px solid #0e1218; padding-top: 10px; }
  .paste label { color: var(--text-dim); font-size: 12px; text-transform: uppercase; }
  .actions { align-self: flex-end; }
</style>
