<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import * as api from "$lib/api";
  import type { SaveInfo, VersionInfo } from "$lib/api";
  import { saveSourceText } from "$lib/play";
  import { autofocus } from "$lib/focus";
  import { locale, t } from "$lib/i18n/index.svelte";

  let {
    version,
    readOnly = false,
    onclose,
    onerror,
    ontoast,
  }: {
    version: VersionInfo;
    readOnly?: boolean;
    onclose: () => void;
    onerror: (e: unknown) => void;
    ontoast: (t: string) => void;
  } = $props();

  let info = $state<SaveInfo | null>(null);

  async function load() {
    try { info = await api.saveInfo(version.id); } catch (e) { onerror(e); onclose(); }
  }
  $effect(() => { void version.id; load(); });

  async function guard(f: () => Promise<void>) {
    try { await f(); } catch (e) { onerror(e); }
  }
  const openDir = (path: string) => guard(() => api.openSaveDir(version.id, path));
  const setOverride = (path: string | null) => guard(async () => { info = await api.setSaveOverride(version.id, path); });
  const dismiss = () => guard(async () => { await api.dismissSaveProposals(version.id); await load(); });
  const choose = () => guard(async () => {
    const picked = await open({ directory: true, multiple: false, defaultPath: info?.overridePath ?? version.path });
    if (typeof picked === "string") await setOverride(picked);
  });
  const copyKey = (key: string) => guard(async () => { await navigator.clipboard.writeText(key); ontoast(t("save.keyCopied")); });
  const when = (s: number) => new Date(s * 1000).toLocaleString(locale());
</script>

<div class="backdrop" role="presentation" onclick={onclose}>
  <div class="dialog" role="dialog" aria-modal="true" aria-label={t("save.title")} tabindex="-1" use:autofocus
    onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && onclose()}>
    <div class="head"><h3>{t("save.heading")}</h3><button onclick={onclose} aria-label={t("common.close")}>✕</button></div>
    {#if !info}
      <p class="dim">{t("common.loading")}</p>
    {:else}
      {#if info.overridePath || info.overrideRaw}
        <section>
          <h4>{t("save.set")}</h4>
          <div class="row">
            <span class="path">{info.overridePath ?? info.overrideRaw}</span>
            {#if info.overrideMissing}<span class="bad">{t("save.missing")}</span>
            {:else if info.overridePath}<button onclick={() => openDir(info!.overridePath!)}>{t("common.open")}</button>{/if}
            <button disabled={readOnly} onclick={() => setOverride(null)}>{t("save.clear")}</button>
          </div>
        </section>
      {/if}

      <section>
        <h4>{t("save.found")}</h4>
        {#each info.found as c (c.path)}
          <div class="row" class:dim={!c.exists}>
            <span class="path">{c.path}<small>{saveSourceText(c)}{c.filePattern ? ` · ${c.filePattern}` : ""}</small></span>
            {#if c.exists}<button onclick={() => openDir(c.path)}>{t("common.open")}</button>{/if}
          </div>
        {:else}
          <p class="dim">{t("save.nothing")}</p>
        {/each}
      </section>

      {#if info.registry}
        <section>
          <h4>{t("save.registry")}</h4>
          <div class="row">
            <span class="path">{info.registry.key}<small>{info.registry.exists ? t("save.registryExists", { n: info.registry.values }) : t("play.notCreated")}</small></span>
            <button onclick={() => copyKey(info!.registry!.key)}>{t("save.copy")}</button>
          </div>
        </section>
      {/if}

      {#if info.proposals && info.proposals.dirs.length > 0}
        <section>
          <h4>{t("save.proposals")}</h4>
          {#each info.proposals.dirs as d (d.path)}
            <div class="row">
              <span class="path">{d.path}<small>{d.created ? t("save.new") : t("save.changed")} · {when(d.modified)}</small></span>
              <button onclick={() => openDir(d.path)}>{t("common.open")}</button>
              <button class="ok" disabled={readOnly} onclick={() => setOverride(d.path)}>{t("save.thisIsSave")}</button>
            </div>
          {/each}
          {#if info.proposals.truncated}<p class="dim">{t("save.notAllSearched")}</p>{/if}
          <button onclick={dismiss}>{t("save.ignore")}</button>
        </section>
      {/if}

      {#if info.hint}<section><h4>{t("save.hint")}</h4><p>{info.hint}</p></section>{/if}

      <div class="foot"><button disabled={readOnly} onclick={choose}>{t("save.chooseOther")}</button></div>
    {/if}
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.6); display: grid; place-items: center; z-index: 60; }
  .dialog { background: var(--bg-2); border: 1px solid #3a4f66; border-radius: 4px; padding: 20px; width: min(720px, 94vw); max-height: 86vh; overflow-y: auto; }
  .head { display: flex; justify-content: space-between; align-items: center; }
  h3 { margin: 0; }
  h4 { margin: 14px 0 6px; color: var(--text-dim); text-transform: uppercase; font-size: 12px; }
  .row { display: flex; align-items: center; gap: 8px; padding: 4px 0; }
  .path { flex: 1; overflow-wrap: anywhere; display: flex; flex-direction: column; }
  small { color: var(--text-dim); }
  .dim { color: var(--text-dim); }
  .bad { color: #ff7b6b; }
  .ok { background: var(--play-to); color: #fff; }
  .foot { margin-top: 16px; }
</style>
