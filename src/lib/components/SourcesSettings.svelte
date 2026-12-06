<script lang="ts">
  import { onMount } from "svelte";
  import * as api from "$lib/api";
  import type { MetaProgress, QueueStatus } from "$lib/api";
  import { errorText } from "$lib/errors";
  import { t, tn } from "$lib/i18n/index.svelte";
  import { siteName } from "$lib/meta";

  let { readOnly = false, libraryPath, onerror }: {
    readOnly?: boolean;
    libraryPath: string | null;
    onerror: (e: unknown) => void;
  } = $props();

  // F95Zone has its own block in the settings; sgdb and bangumi additionally have a secret.
  const TOGGLES = ["otomi", "kimochi", "ryuu", "dlsite", "vndb", "egs", "fanza", "bangumi", "sgdb"];
  const SECRETS = ["sgdb", "bangumi"] as const;
  type Secret = (typeof SECRETS)[number];

  let enabled = $state<Record<string, boolean>>({});
  let hasSecret = $state<Record<Secret, boolean>>({ sgdb: false, bangumi: false });
  let eroTags = $state(true);
  // Input of a secret; only filled while the user types, never with the saved value.
  let editing = $state<Record<Secret, boolean>>({ sgdb: false, bangumi: false });
  let draft = $state<Record<Secret, string>>({ sgdb: "", bangumi: "" });
  let testing = $state<string | null>(null);
  let testResult = $state<Record<string, string>>({});
  let queue = $state<QueueStatus | null>(null);
  let progress = $state<MetaProgress | null>(null);
  let queuedNow = $state<number | null>(null);
  let busy = $state(false);

  async function loadSettings() {
    const s = await api.getSettings();
    enabled = { ...s.sources };
    hasSecret = { sgdb: s.hasSgdbKey, bangumi: s.hasBangumiToken };
    eroTags = s.vndbEroTags;
  }
  const loadQueue = () => api.metaQueueStatus().then((q) => (queue = q)).catch(onerror);

  async function toggle(site: string, on: boolean) {
    enabled[site] = on;
    try {
      await api.setSourceEnabled(site, on);
    } catch (e) {
      enabled[site] = !on;
      onerror(e);
    }
  }

  async function toggleEro(on: boolean) {
    eroTags = on;
    try {
      await api.setVndbEroTags(on);
    } catch (e) {
      eroTags = !on;
      onerror(e);
    }
  }

  async function saveSecret(site: Secret) {
    busy = true;
    try {
      await api.setSourceSecret(site, draft[site]);
      draft[site] = "";
      editing[site] = false;
      await loadSettings();
    } catch (e) {
      onerror(e);
    }
    busy = false;
  }

  async function removeSecret(site: Secret) {
    busy = true;
    try {
      await api.setSourceSecret(site, "");
      draft[site] = "";
      editing[site] = false;
      await loadSettings();
    } catch (e) {
      onerror(e);
    }
    busy = false;
  }

  async function test(site: string) {
    testing = site;
    delete testResult[site];
    try {
      await api.sourceTest(site);
      testResult[site] = t("sources.testOk");
    } catch (e) {
      testResult[site] = errorText(e);
    }
    testing = null;
  }

  async function enrichAll() {
    busy = true;
    queuedNow = null;
    try {
      queuedNow = await api.metaEnrichAll();
      await loadQueue();
    } catch (e) {
      onerror(e);
    }
    busy = false;
  }

  async function setPaused(pause: boolean) {
    try {
      if (pause) await api.metaEnrichPause();
      else await api.metaEnrichResume();
      await loadQueue();
    } catch (e) {
      onerror(e);
    }
  }

  onMount(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    loadSettings().catch(onerror);
    loadQueue();
    api.onMetaProgress((p) => { progress = p; loadQueue(); })
      .then((f) => (disposed ? f() : (unlisten = f)))
      .catch(onerror);
    return () => { disposed = true; unlisten?.(); };
  });

  const blocked = $derived(queue?.blockedSources ?? []);
  const paused = $derived(queue?.paused ?? false);
  const running = $derived(progress !== null && progress.total > 0 && progress.done < progress.total);
</script>

<div class="label">{t("sources.title")}</div>
<small class="hint">{t("sources.hint")}</small>
{#each TOGGLES as site (site)}
  <div class="src">
    <label class="check">
      <input type="checkbox" checked={enabled[site] ?? false} disabled={readOnly}
        onchange={(e) => toggle(site, e.currentTarget.checked)} />
      {siteName(site)}
      {#if site === "fanza"}<span class="badge">{t("sources.experimental")}</span>{/if}
    </label>
    {#if site === "vndb"}
      <label class="check sub">
        <input type="checkbox" checked={eroTags} disabled={readOnly}
          onchange={(e) => toggleEro(e.currentTarget.checked)} />
        {t("sources.eroTags")}
      </label>
    {/if}
    {#if site === "fanza" && blocked.includes("fanza")}
      <small class="warn">{t("sources.fanzaBlocked")}</small>
    {/if}
    {#if site === "sgdb" || site === "bangumi"}
      {@const s = site as Secret}
      <div class="secret">
        <span class="name">{t(s === "sgdb" ? "sources.sgdbKey" : "sources.bangumiToken")}</span>
        {#if editing[s]}
          <input type="password" bind:value={draft[s]} autocomplete="off" spellcheck="false" disabled={readOnly || busy} />
          <button disabled={readOnly || busy || draft[s].trim() === ""} onclick={() => saveSecret(s)}>{t("common.save")}</button>
          <button disabled={busy} onclick={() => { editing[s] = false; draft[s] = ""; }}>{t("common.cancel")}</button>
        {:else}
          <span class="hint">{hasSecret[s] ? t("sources.secretSet") : t("sources.secretNotSet")}</span>
          <button disabled={readOnly || busy} onclick={() => (editing[s] = true)}>{t("sources.change")}</button>
          {#if hasSecret[s]}<button disabled={readOnly || busy} onclick={() => removeSecret(s)}>{t("sources.remove")}</button>{/if}
        {/if}
        <button disabled={testing !== null || readOnly || !libraryPath} onclick={() => test(s)}>{t("sources.test")}</button>
        {#if testResult[s]}<small class="result">{testResult[s]}</small>{/if}
      </div>
    {/if}
  </div>
{/each}

<button onclick={enrichAll} disabled={busy || readOnly || !libraryPath}>{t("sources.enrichAll")}</button>
<small class="hint">{t("sources.enrichHint")}</small>
{#if queuedNow !== null}<small class="hint">{tn("sources.enrichQueued", queuedNow)}</small>{/if}
{#if running && progress}
  <progress max={progress.total} value={progress.done}></progress>
  <small class="hint">{t("sources.progress", { done: progress.done, total: progress.total })}</small>
{/if}
{#if paused}
  <small class="warn">{t("sources.paused")}</small>
  <button onclick={() => setPaused(false)}>{t("sources.resume")}</button>
{:else if running || (queue?.queued ?? 0) > 0}
  <button onclick={() => setPaused(true)}>{t("sources.pause")}</button>
{/if}

<style>
  .label { color: var(--text-dim); font-size: 12px; text-transform: uppercase; }
  .hint { color: var(--text-dim); }
  .warn { color: var(--warn); }
  .src { display: flex; flex-direction: column; gap: 4px; width: 100%; }
  .check { display: flex; align-items: center; gap: 6px; }
  .sub { margin-left: 22px; }
  .badge { font-size: 11px; background: var(--panel); border-radius: 3px; padding: 0 6px; color: var(--text-dim); }
  .secret { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin-left: 22px; }
  .secret input { flex: 1; min-width: 140px; }
  .name { color: var(--text-dim); font-size: 12px; }
  .result { color: var(--text-dim); overflow-wrap: anywhere; }
  progress { width: 100%; }
</style>
