<script lang="ts">
  import { onMount } from "svelte";
  import { open } from "@tauri-apps/plugin-dialog";
  import * as api from "$lib/api";
  import type { ActionKind, FolderImportReport, GameSummary, ImportProgress, ImportSettings, ImportStatus, JobView, MetaBrief, UserAction } from "$lib/api";
  import { briefLabelKey, orderCandidates, recentAdded, versionChangeText } from "$lib/added";
  import {
    actionLabel, attentionText, dropOutcome, knownPasswordLabel, fileName, folderReportText, formatBytes, gameFolderName, heldText, incompleteText, sortJobs, stateLabel, titleFromArchive,
  } from "$lib/importer";
  import { locale, t } from "$lib/i18n/index.svelte";
  import ArchivePanel from "./ArchivePanel.svelte";
  import ConfirmDialog from "./ConfirmDialog.svelte";
  import MergePanel from "./MergePanel.svelte";
  import RenameDialog from "./RenameDialog.svelte";

  let {
    queue,
    games,
    readOnly = false,
    settingsKey = 0,
    dragging = false,
    mergeDrop = null,
    onopenorganizer,
    onrefresh,
    onshowgame,
    onerror,
    ontoast,
  }: {
    queue: JobView[];
    games: GameSummary[];
    readOnly?: boolean;
    /** Changes when the import settings have been saved. */
    settingsKey?: number;
    /** Something is being dragged over the window: the drop zone lights up. */
    dragging?: boolean;
    /** A dragged folder without archives; `n` changes on every new drag action. */
    mergeDrop?: { path: string; n: number } | null;
    onopenorganizer?: () => void;
    onrefresh?: () => Promise<unknown>;
    onshowgame: (gameId: number) => void;
    onerror: (e: unknown) => void;
    ontoast?: (text: string) => void;
  } = $props();

  let status = $state<ImportStatus | null>(null);
  let settings = $state<ImportSettings | null>(null);
  let progress = $state<Record<string, number | null>>({});
  let passwords = $state<Record<string, string>>({});
  let known = $state<api.KnownPassword[]>([]);
  /** Refresh the list of known passwords as soon as there is a password prompt. */
  const askingPassword = $derived(queue.some((j) => j.actions.includes("password")));
  $effect(() => {
    if (askingPassword) {
      api.knownArchivePasswords().then((l) => (known = l)).catch(onerror);
    }
  });
  let titles = $state<Record<string, string>>({});
  let links = $state<Record<string, string>>({});
  let confirmStop = $state(false);
  let confirmReplace = $state<string | null>(null);

  const sorted = $derived(sortJobs(queue));
  const finished = $derived(sorted.finished.slice(0, 20));
  const sortedGames = $derived(games.slice().sort((a, b) => a.title.localeCompare(b.title, locale())));
  const held = $derived(heldText(status?.held ?? []));
  let enabling = $state(false);
  let folderBusy = $state(false);
  let folderResult = $state<FolderImportReport | null>(null);
  const folderIncomplete = $derived(folderResult ? incompleteText(folderResult) : null);

  async function pickFiles() {
    try {
      // `*.part1.rar` falls under "rar"; split parts (.001) have their own extension.
      const picked = await open({
        multiple: true,
        title: t("import.pickFilesTitle"),
        filters: [{ name: t("import.archiveFilter"), extensions: ["zip", "rar", "7z", "001"] }],
      });
      const paths = Array.isArray(picked) ? picked : typeof picked === "string" ? [picked] : [];
      if (paths.length === 0) return;
      const r = await api.importAddPaths(paths);
      const inc = incompleteText(r);
      ontoast?.(inc ? `${dropOutcome(r).toast}. ${inc}` : dropOutcome(r).toast);
    } catch (e) {
      onerror(e);
    }
  }

  // The game whose download page the user just opened is on top for ambiguous cases.
  let hintId = $state<number | null>(null);
  // Only reread when there is something to choose (an ambiguous job or a link choice),
  // not on every queue or progress event: the derived counter does not change then.
  const choiceCount = $derived(
    queue.filter((j) => j.attention?.type === "ambiguousGame" || j.actions.includes("linkToGame")).length,
  );
  $effect(() => {
    choiceCount;
    api.downloadHint().then((id) => (hintId = id)).catch(() => (hintId = null));
  });

  const recent = $derived(recentAdded(queue, games));
  const recentIds = $derived(recent.map((r) => r.gameId).filter((x): x is number => x !== null));
  let briefs = $state<Record<number, MetaBrief>>({});
  $effect(() => {
    const ids = recentIds;
    queue;
    if (ids.length === 0) return;
    let stop = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const load = async () => {
      try {
        const list = await api.metaStates(ids);
        if (stop) return;
        briefs = Object.fromEntries(list.map((b) => [b.gameId, b]));
        // While metadata is still being fetched, look again every now and then.
        if (list.some((b) => b.queued || b.running)) timer = setTimeout(load, 3000);
      } catch {
        // the state is informational only
      }
    };
    load();
    return () => {
      stop = true;
      clearTimeout(timer);
    };
  });

  async function importFolder() {
    try {
      const picked = await open({ directory: true, multiple: false, title: t("import.pickFolderTitle") });
      if (typeof picked !== "string") return;
      folderBusy = true;
      const r = await api.importAddFolder(picked);
      folderResult = r;
      ontoast?.(folderReportText(r));
    } catch (e) {
      onerror(e);
    }
    folderBusy = false;
  }

  let mergeSource = $state<string | null>(null);
  let showRenameRj = $state(false);
  $effect(() => {
    if (mergeDrop) mergeSource = mergeDrop.path;
  });
  async function pickMergeFolder() {
    try {
      const picked = await open({ directory: true, multiple: false, title: t("merge.pickTitle") });
      if (typeof picked === "string") mergeSource = picked;
    } catch (e) {
      onerror(e);
    }
  }

  async function loadStatus() {
    try {
      status = await api.importStatus();
      settings = await api.getImportSettings();
    } catch (e) {
      onerror(e);
    }
  }
  onMount(() => {
    let un: (() => void) | undefined;
    let disposed = false;
    api
      .onImportProgress((p: ImportProgress) => (progress[p.jobId] = p.percent))
      .then((f) => (disposed ? f() : (un = f)))
      .catch(onerror);
    return () => {
      disposed = true;
      un?.();
    };
  });
  async function enableImport() {
    enabling = true;
    try {
      status = await api.importSetEnabled(true);
    } catch (e) {
      onerror(e);
    }
    enabling = false;
  }
  $effect(() => {
    queue; // status (busy/paused) can change with the queue
    settingsKey;
    loadStatus();
  });
  // The archive changes when an import finishes or the settings change.
  const archiveKey = $derived(queue.filter((j) => j.state === "done").length * 1000 + settingsKey);

  function pct(j: JobView): number | null {
    return progress[j.id] ?? j.progress ?? null;
  }
  async function send(j: JobView, action: UserAction) {
    try {
      await api.importAction(j.id, action);
    } catch (e) {
      onerror(e);
    } finally {
      // A password never stays on the page, not even after a failed attempt.
      if (action.type === "password") delete passwords[j.id];
    }
  }
  function simple(j: JobView, k: ActionKind) {
    if (k === "replace") confirmReplace = j.id;
    else send(j, { type: k } as UserAction);
  }
  const simpleKinds = (j: JobView) =>
    j.actions.filter((k) => k !== "password" && k !== "asNewGame" && k !== "linkToGame");

  function linkOptions(j: JobView): { value: string; label: string; hinted: boolean }[] {
    const raw =
      j.attention?.type === "ambiguousGame"
        ? j.attention.candidates.map((c) => ({ value: c, label: c, gameId: gameIdFor(c, c) }))
        : sortedGames.map((g) => ({ value: gameFolderName(g), label: g.title, gameId: g.id as number | null }));
    return orderCandidates(raw, hintId);
  }
  function gameIdFor(gameFolder: string, title: string): number | null {
    const n = fileName(gameFolder).toLowerCase();
    const g = games.find((x) => gameFolderName(x).toLowerCase() === n) ?? games.find((x) => x.title.toLowerCase() === title.toLowerCase());
    return g?.id ?? null;
  }
  async function stop() {
    confirmStop = false;
    try {
      await api.importCancelCurrent();
    } catch (e) {
      onerror(e);
    }
  }
  async function openInbox() {
    try {
      await api.importOpenInbox();
    } catch (e) {
      onerror(e);
    }
  }
  const sourceText = (s: string) =>
    s === "bundled" ? t("settings.sevenZipSource.bundled")
    : s === "installed" ? t("settings.sevenZipSource.installed")
    : s === "setting" ? t("settings.sevenZipSource.setting") : s;
</script>

<div class="page">
  <div class="top">
    <h2>{t("import.title")}</h2>
    <span class="spacer"></span>
    <button class="primary" disabled={readOnly} onclick={pickFiles}>{t("import.pickFiles")}</button>
    <button disabled={folderBusy || readOnly} onclick={importFolder}>{t("import.folder")}</button>
    <button disabled={readOnly || mergeSource !== null} onclick={pickMergeFolder}>{t("merge.button")}</button>
    <button disabled={readOnly} onclick={() => (showRenameRj = true)}>{t("rename.bulkButton")}</button>
    <button onclick={openInbox}>{t("import.openInbox")}</button>
  </div>
  <button type="button" class="drop" class:active={dragging} disabled={readOnly} onclick={pickFiles}>{dragging ? t("import.dropRelease") : t("import.dropZone")}</button>
  {#if mergeSource !== null}
    {#key mergeSource + (mergeDrop?.n ?? 0)}
      <MergePanel source={mergeSource} {games} {readOnly} {onerror} onclose={() => (mergeSource = null)}
        {onopenorganizer} onrefresh={() => onrefresh?.()} {ontoast} />
    {/key}
  {/if}
  {#if showRenameRj}
    <RenameDialog allRj {readOnly} {onerror} onclose={() => (showRenameRj = false)}
      ondone={(r, folders) => { ontoast?.(r.failed.length ? t("rename.failed", { n: r.failed.length }) : t("rename.done", { n: Math.max(0, folders - r.failed.length) })); void onrefresh?.(); }} />
  {/if}
  {#if folderIncomplete}
    <div class="note warn" role="status">{folderIncomplete}</div>
  {/if}

  {#if status?.sevenZipError}
    <div class="note err" role="alert">{status.sevenZipError}</div>
  {:else if status?.sevenZip}
    <div class="dim">{t("import.sevenZipLine", { version: status.sevenZip.version, source: sourceText(status.sevenZip.source) })}</div>
  {/if}
  {#if status && !status.enabled && status.inbox}
    <div class="card enable">
      <strong>{t("import.disabledTitle")}</strong>
      <span class="dim">{t("import.disabledBody")}</span>
      <div><button class="primary" disabled={enabling || readOnly} onclick={enableImport}>{t("import.enable")}</button></div>
    </div>
  {:else if status?.pausedReason}
    <div class="note warn">{status.pausedReason}</div>
  {/if}
  {#if status?.warning}
    <div class="note warn" role="status">{status.warning}</div>
  {/if}
  {#if held}
    <div class="note info">{held}</div>
  {/if}
  {#if readOnly}
    <div class="note warn">{t("import.readOnly")}</div>
  {/if}

  <h3>{t("import.active")}</h3>
  {#if sorted.active}
    {@const a = sorted.active}
    <div class="card">
      <div class="row"><strong class="name">{fileName(a.archive)}</strong><span class="dim">{stateLabel(a.state)} · {formatBytes(a.totalBytes)}</span>
        <span class="spacer"></span><button onclick={() => (confirmStop = true)}>{t("import.stop")}</button></div>
      <progress max="100" value={pct(a) ?? undefined}></progress>
      {#if pct(a) !== null}<span class="dim">{Math.round(pct(a) ?? 0)}%</span>{/if}
    </div>
  {:else}
    <p class="dim">{t("import.idle")}</p>
  {/if}

  {#if sorted.waiting.length}
    <h3>{t("import.waiting", { n: sorted.waiting.length })}</h3>
    {#each sorted.waiting as w (w.id)}
      <div class="card row">
        <span class="name">{fileName(w.archive)}</span>
        <span class="dim">{formatBytes(w.totalBytes)}</span>
        {#if w.external}<span class="badge">{t("import.external")}</span>{/if}
      </div>
    {/each}
  {/if}

  {#if sorted.attention.length}
    <h3>{t("import.attention", { n: sorted.attention.length })}</h3>
    {#each sorted.attention as j (j.id)}
      <div class="card">
        <div class="row"><strong class="name">{fileName(j.archive)}</strong>{#if j.external}<span class="badge">{t("import.external")}</span>{/if}</div>
        {#if j.attention}<div class="warn">{attentionText(j.attention)}</div>{/if}
        <div class="actions">
          {#if j.actions.includes("password")}
            <span class="inline">
              <input type="password" placeholder={t("import.password")} bind:value={passwords[j.id]} autocomplete="off" />
              <button disabled={!passwords[j.id] || readOnly} onclick={() => send(j, { type: "password", password: passwords[j.id] })}>{t("import.unlock")}</button>
            </span>
            {#if known.length}
              <div class="tried">
                <span class="dim">{t("import.triedPasswords")}</span>
                {#each known as k (k.password)}
                  <button class="chip" type="button" disabled={readOnly} onclick={() => (passwords[j.id] = k.password)}>{knownPasswordLabel(k)}</button>
                {/each}
              </div>
            {/if}
          {/if}
          {#if j.actions.includes("asNewGame")}
            <span class="inline">
              <input type="text" bind:value={titles[j.id]} placeholder={titleFromArchive(j.archive)} />
              <button disabled={readOnly} onclick={() => send(j, { type: "asNewGame", title: (titles[j.id] ?? "").trim() || titleFromArchive(j.archive) })}>{actionLabel("asNewGame")}</button>
            </span>
          {/if}
          {#if j.actions.includes("linkToGame")}
            <span class="inline">
              <select bind:value={links[j.id]}>
                <option value="" disabled selected>{t("import.pickGame")}</option>
                {#each linkOptions(j) as o}<option value={o.value}>{o.label}{o.hinted ? ` ${t("import.hinted")}` : ""}</option>{/each}
              </select>
              <button disabled={!links[j.id] || readOnly} onclick={() => send(j, { type: "linkToGame", game: links[j.id] })}>{t("import.link")}</button>
            </span>
          {/if}
          {#each simpleKinds(j) as k}
            <button disabled={readOnly} onclick={() => simple(j, k)}>{actionLabel(k)}</button>
          {/each}
        </div>
      </div>
    {/each}
  {/if}

  {#if finished.length}
    <h3>{t("import.done")}</h3>
    {#each finished as j (j.id)}
      <div class="card">
        <div class="dim name">{fileName(j.archive)}</div>
        {#each j.result?.placed ?? [] as p}
          {@const gid = gameIdFor(p.gameFolder, p.title)}
          <div class="row">
            <span>{p.title} — {p.versionFolder}</span>
            {#if versionChangeText(p)}<span class="badge">{versionChangeText(p)}</span>{/if}
            {#if p.newGame}<span class="badge">{t("import.newGame")}</span>{/if}
            <span class="dim">
              {#if p.savesNote}{p.savesNote}{:else if p.savesCopied || p.savesSkipped}{t("import.savesCopied", { copied: p.savesCopied, skipped: p.savesSkipped })}{/if}
              {#if p.extras} · {t("import.extras", { n: p.extras })}{/if}
            </span>
            <span class="spacer"></span>
            {#if gid !== null}<button onclick={() => onshowgame(gid)}>{t("import.showInLibrary")}</button>{/if}
          </div>
        {/each}
        {#each j.result?.warnings ?? [] as w}<div class="warn">{w}</div>{/each}
      </div>
    {/each}
  {/if}

  {#if recent.length}
    <h3>{t("import.recent")}</h3>
    {#each recent as r (r.gameFolder)}
      <div class="card row">
        <span class="name">{r.title}</span>
        {#if r.gameId !== null}
          <span class="dim">{t(briefLabelKey(briefs[r.gameId]))}</span>
          <span class="spacer"></span>
          <button onclick={() => onshowgame(r.gameId!)}>{t("import.showInLibrary")}</button>
        {/if}
      </div>
    {/each}
  {/if}

  {#if sorted.skipped.length}
    <h3>{t("import.skipped")}</h3>
    {#each sorted.skipped as j (j.id)}
      <div class="card row">
        <span class="name">{fileName(j.archive)}</span>
        <span class="spacer"></span>
        <button disabled={readOnly} onclick={() => send(j, { type: "retry" })}>{actionLabel("retry")}</button>
      </div>
    {/each}
  {/if}

  <ArchivePanel autoOn={settings?.autoDeleteArchives ?? false} {readOnly} refreshKey={archiveKey} {onerror} />
</div>

{#if confirmStop}
  <ConfirmDialog text={t("import.stopConfirm")} confirmLabel={t("import.stop")} onconfirm={stop} oncancel={() => (confirmStop = false)} />
{/if}
{#if confirmReplace}
  {@const rid = confirmReplace}
  <ConfirmDialog text={t("import.replaceConfirm")} confirmLabel={actionLabel("replace")}
    onconfirm={() => { const j = queue.find((x) => x.id === rid); confirmReplace = null; if (j) send(j, { type: "replace" }); }}
    oncancel={() => (confirmReplace = null)} />
{/if}

<style>
  .tried { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; flex-basis: 100%; font-size: 12px; }
  .tried .dim { color: var(--text-dim); }
  .chip { padding: 2px 8px; border-radius: 10px; font-size: 12px; }
  .page { padding: 16px 20px; display: flex; flex-direction: column; gap: 8px; }
  .top { display: flex; align-items: center; gap: 8px; }
  h2, h3 { margin: 0; }
  h3 { margin-top: 12px; font-size: 15px; }
  .spacer { flex: 1; }
  .drop { padding: 28px 12px; border: 2px dashed var(--accent); border-radius: 6px; background: transparent; color: var(--text-dim); font-size: 15px; cursor: pointer; }
  .drop:hover:not(:disabled) { color: var(--text); }
  .drop.active { border-style: solid; background: rgba(60, 140, 220, 0.18); color: var(--text); font-size: 18px; }
  .dim { color: var(--text-dim); font-size: 13px; }
  .note { padding: 8px 12px; border-radius: 4px; }
  .note.err { background: var(--danger); color: #fff; }
  .note.warn { background: var(--warn); color: #1a1a1a; }
  .note.info { background: #1d2b3c; color: var(--text); }
  .card.enable { border: 1px solid var(--accent); }
  .card { background: #101822; border-radius: 4px; padding: 8px 12px; display: flex; flex-direction: column; gap: 6px; }
  .row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .name { overflow-wrap: anywhere; }
  .badge { background: #2a3544; border-radius: 3px; padding: 0 6px; font-size: 11px; }
  .warn { color: var(--warn); }
  .actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
  .inline { display: inline-flex; gap: 4px; }
  progress { width: 100%; }
</style>
