<script lang="ts">
  import "../app.css";
  import { onMount } from "svelte";
  import * as api from "$lib/api";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import type { GameSummary, JobView, LooseAttachment, PlaySessionView, ScanReport, VersionInfo } from "$lib/api";
  import LooseAttachments from "$lib/components/LooseAttachments.svelte";
  import { addReportText, isArchiveName, splitDrop } from "$lib/attachments";
  import ImportPage from "$lib/components/ImportPage.svelte";
  import { filterGames, type SortKey } from "$lib/filter";
  import Sidebar from "$lib/components/Sidebar.svelte";
  import HomeGrid from "$lib/components/HomeGrid.svelte";
  import GameDetail from "$lib/components/GameDetail.svelte";
  import SettingsDialog from "$lib/components/SettingsDialog.svelte";
  import ExePicker from "$lib/components/ExePicker.svelte";
  import OrganizerPage from "$lib/components/OrganizerPage.svelte";
  import UbiquityShell, { type UbView } from "$lib/components/ubiquity/UbiquityShell.svelte";
  import WikiPage from "$lib/components/WikiPage.svelte";
  import ToolInstallDialog from "$lib/components/ToolInstallDialog.svelte";
  import ConfirmDialog from "$lib/components/ConfirmDialog.svelte";
  import type { RunSummary } from "$lib/api";
  import { mergeRunLabel, pickUnfinishedRun } from "$lib/organizer";
  import { shouldOpenMerge } from "$lib/merge";
  import { dropOutcome, incompleteText } from "$lib/importer";
  import { createRunner } from "$lib/runner";
  import { errorText } from "$lib/errors";
  import { t, tn } from "$lib/i18n/index.svelte";
  import { needsSettingsOnStart, shouldRefreshOnStart } from "$lib/startup";

  let games = $state<GameSummary[]>([]);
  let libraryPath = $state<string | null>(null);
  let readOnly = $state(false);
  let error = $state<string | null>(null);
  let busy = $state(false);
  let report = $state<ScanReport | null>(null);
  let query = $state("");
  let savedFilters = $state<api.SavedFilter[]>([]);
  let sort = $state<SortKey>("name");
  let layout = $state<api.Layout>("steam");
  let tileShape = $state<api.TileShape>("portrait");
  /** Ubiquity: which list view is active when no game is open. */
  let ubList = $state<"home" | "library">("home");
  let selectedId = $state<number | null>(null);
  let showSettings = $state(false);
  let pickerVersion = $state<VersionInfo | null>(null);
  let view = $state<"library" | "organizer" | "import" | "attachments" | "wiki">("library");
  let sessions = $state<PlaySessionView[]>([]);
  let loose = $state<LooseAttachment[]>([]);
  let dropTarget = $state<number | null>(null);
  let reloadKey = $state(0);
  let proposalGames = $state<number[]>([]);
  let pendingAttach = $state<string[] | null>(null);
  let pendingMtool = $state<string | null>(null);
  let pendingLe = $state<string | null>(null);
  let queue = $state<JobView[]>([]);
  let settingsKey = $state(0);
  let dragging = $state(false);
  /** A dragged folder without archives: opens the "Add folder" proposal on the import page. */
  let mergeDrop = $state<{ path: string; n: number } | null>(null);
  /** Just dragged while import is off: ask whether it may be turned on. */
  let pendingEnableImport = $state(false);
  let toast = $state<string | null>(null);
  let toastTimer: ReturnType<typeof setTimeout> | undefined;
  const attentionCount = $derived(queue.filter((j) => j.state === "attention").length);
  let organizerTarget = $state<string | null>(null);
  let unfinished = $state<RunSummary | null>(null);
  let canUndoUnfinished = $state(false);
  let confirmUndoRun = $state(false);

  const visible = $derived(filterGames(games, query, sort));
  const selected = $derived(games.find((g) => g.id === selectedId) ?? null);
  // Ubiquity view derived from the existing view + selectedId (detail = selected game).
  const ubView = $derived<UbView>(view === "library" ? (selected ? "detail" : ubList) : view);
  function setUbView(v: UbView) {
    if (v === "detail") {
      view = "library";
    } else if (v === "home" || v === "library") {
      ubList = v;
      view = "library";
      selectedId = null;
    } else {
      view = v;
    }
  }

  const runner = createRunner((m) => (error = m));
  const run = runner.action;

  // Metadata changed (worker or own action): reload the list, at most every 2 s; the
  // first change of a series always schedules a (trailing) reload.
  const META_MIN_GAP_MS = 2000;
  let metaTimer: ReturnType<typeof setTimeout> | undefined;
  let metaLastRun = 0;
  const metaPending = new Set<number>();
  function metaChanged(gameId: number) {
    metaPending.add(gameId);
    if (metaTimer !== undefined) return;
    const wait = Math.max(300, metaLastRun + META_MIN_GAP_MS - Date.now());
    metaTimer = setTimeout(async () => {
      metaTimer = undefined;
      metaLastRun = Date.now();
      const open = selectedId !== null && metaPending.has(selectedId);
      metaPending.clear();
      const list = await runner.quiet(api.listGames);
      if (list) games = list;
      if (open) reloadKey++;
    }, wait);
  }

  /** Returns false if the list could not be loaded. */
  async function refresh(): Promise<boolean> {
    const list = await runner.quiet(api.listGames);
    if (list) games = list;
    reloadKey++;
    const lo = await runner.quiet(api.looseAttachments);
    if (lo) loose = lo;
    const ro = await runner.quiet(api.isReadOnly);
    if (ro !== undefined) readOnly = ro;
    const s = await runner.quiet(api.getSettings);
    if (s) {
      libraryPath = s.libraryPath ?? null;
      organizerTarget = s.organizerTarget ?? null;
      savedFilters = s.savedFilters ?? [];
      layout = s.layout ?? "steam";
      tileShape = s.tileShape ?? "portrait";
    }
    return list !== undefined;
  }

  onMount(async () => {
    const s = await runner.quiet(api.getSettings);
    libraryPath = s?.libraryPath ?? null;
    organizerTarget = s?.organizerTarget ?? null;
    savedFilters = s?.savedFilters ?? [];
    layout = s?.layout ?? "steam";
    tileShape = s?.tileShape ?? "portrait";
    const ok = shouldRefreshOnStart(libraryPath) ? await refresh() : true;
    if (needsSettingsOnStart(libraryPath, ok)) showSettings = true;
    await checkUnfinished();
    const q = await runner.quiet(api.importQueue);
    if (q) queue = q;
    const ps = await runner.quiet(api.playSessions);
    if (ps) sessions = ps;
  });

  function showToast(text: string) {
    toast = text;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (toast = null), 5000);
  }

  async function dropPaths(paths: string[]) {
    if (paths.length === 0) return;
    // Look read-only first: a folder with extracted games opens "Add folder" and puts NOTHING
    // in the import queue (archives deep inside game folders do not belong there).
    if (paths.every((p) => !isArchiveName(p))) {
      // If the check fails, we show the error and import NOTHING (no fallback to import for folders).
      const c = await run(() => api.mergeClassifyDrop(paths));
      if (c === undefined) return;
      if (shouldOpenMerge(paths, c.kind, isArchiveName)) {
        mergeDrop = { path: paths[0], n: (mergeDrop?.n ?? 0) + 1 };
        view = "import";
        if (paths.length > 1) showToast(t("app.mergeOthers", { n: paths.length - 1 }));
        return;
      }
    }
    const r = await run(() => api.importAddPaths(paths));
    if (r === undefined) return;
    if (r.mtoolPackages.length > 0) pendingMtool = r.mtoolPackages[0];
    else if (r.lePackages.length > 0) pendingLe = r.lePackages[0];
    const onlyMtool = r.mtoolPackages.length + r.lePackages.length > 0 && r.queued === 0 && r.already === 0 && r.incomplete.length === 0 && r.skipped.length === 0;
    if (onlyMtool) return;
    if (r.importDisabled && r.queued > 0 && !readOnly) pendingEnableImport = true;
    const out = dropOutcome(r);
    showToast(incompleteText(r) ? `${out.toast}. ${incompleteText(r)}` : out.toast);
    if (out.navigate) view = "import";
  }

  const titleOf = (id: number) => games.find((g) => g.id === id)?.title ?? t("common.gameN", { id });

  /** Dragged files: archives go to the import, attachments to a game or the loose pool. */
  async function handleDrop(paths: string[]) {
    const { archives, attachments } = splitDrop(paths);
    // First determine where the attachments go: the import can switch the view.
    const askGame = view === "library" && selected !== null && attachments.length > 0 && !readOnly;
    if (askGame) pendingAttach = attachments;
    await dropPaths(archives);
    if (attachments.length === 0 || askGame) return;
    await addAttach(attachments, null);
  }

  async function enableImportNow() {
    pendingEnableImport = false;
    if ((await run(() => api.importSetEnabled(true))) === undefined) return;
    settingsKey++;
  }

  function leInstalled() {
    pendingLe = null;
    showToast(t("app.leInstalled"));
    settingsKey++;
  }

  function mtoolInstalled() {
    pendingMtool = null;
    showToast(t("app.mtoolInstalled"));
    settingsKey++;
  }

  async function addAttach(paths: string[], gameId: number | null) {
    pendingAttach = null;
    if (readOnly) { showToast(t("app.readOnlyAttach")); return; }
    const r = await run(() => api.addAttachments(paths, gameId));
    if (!r) return;
    showToast(addReportText(r, titleOf));
    await refresh();
  }

  async function reloadAttachments() {
    reloadKey++;
    const lo = await runner.quiet(api.looseAttachments);
    if (lo) loose = lo;
  }

  // Listeners (backend events and dragging); cleaned up when leaving the page.
  onMount(() => {
    const unlisten: (() => void)[] = [];
    let disposed = false;
    const keep = (p: Promise<() => void>) => p.then((f) => (disposed ? f() : unlisten.push(f))).catch((e) => (error = errorText(e)));
    keep(api.onImportQueue((q) => (queue = q)));
    keep(api.onLibraryChanged(() => { refresh(); }));
    keep(api.onMetaChanged((e) => metaChanged(e.gameId)));
    keep(api.onPlaySessions((s) => {
      const active = (l: PlaySessionView[]) => l.filter((x) => x.state !== "pending").length;
      const ended = active(s) < active(sessions);
      sessions = s;
      if (ended) refresh(); // play time/last played were just updated
    }));
    keep(api.onAttachmentsChanged(() => { reloadAttachments(); }));
    keep(api.onSaveProposals((p) => {
      const g = games.find((x) => x.id === p.gameId);
      showToast(t("app.saveProposal", { title: g?.title ?? t("app.aGame") }));
      if (g) proposalGames = [...proposalGames.filter((id) => id !== g.id), g.id];
    }));
    keep(getCurrentWebview().onDragDropEvent((e) => {
      const kind = e.payload.type;
      if (kind === "enter" || kind === "over") dragging = true;
      else if (kind === "leave") dragging = false;
      else if (kind === "drop") {
        dragging = false;
        handleDrop(e.payload.paths);
      }
    }));
    return () => {
      disposed = true;
      unlisten.forEach((f) => f());
      clearTimeout(toastTimer);
      clearTimeout(metaTimer);
    };
  });

  async function saveFilters(next: api.SavedFilter[]): Promise<boolean> {
    try {
      savedFilters = await api.setSavedFilters(next);
      return true;
    } catch (e) {
      error = errorText(e);
      return false;
    }
  }
  const saveFilter = (name: string, icon: string) => saveFilters([...savedFilters, { name, query, icon }]);
  const deleteFilter = (name: string) => saveFilters(savedFilters.filter((f) => f.name !== name));

  function showGame(id: number) {
    selectedId = id;
    view = "library";
  }

  async function checkUnfinished() {
    const runs = await runner.quiet(api.organizerRuns);
    if (!runs) return;
    const p = pickUnfinishedRun(runs);
    unfinished = p?.run ?? null;
    canUndoUnfinished = p?.canUndo ?? false;
  }

  async function finishRun(undo: boolean) {
    const r = unfinished;
    confirmUndoRun = false;
    if (!r) return;
    busy = true;
    const resume = undo || r.status === "undoIncomplete" || r.status === "undoneWithErrors" ? api.organizerUndo : api.organizerResume;
    await run(() => resume(r.runId));
    await refresh();
    await checkUnfinished();
    busy = false;
  }

  async function doRescanFull() {
    busy = true;
    const r = await run(api.rescanFull);
    if (r) report = r;
    await refresh();
    busy = false;
  }

  async function takeOver() {
    busy = true;
    await run(api.takeOverLock);
    await refresh();
    busy = false;
  }

  async function setDefault(gameId: number, versionId: number | null) {
    await run(() => api.setDefaultVersion(gameId, versionId));
    await refresh();
  }

  function dialogError(e: unknown) {
    error = errorText(e);
    showSettings = false;
    pickerVersion = null;
  }

  async function doRescan() {
    busy = true;
    const r = await run(api.rescan);
    if (r) report = r;
    await refresh();
    busy = false;
  }

  async function chooseLibrary(path: string) {
    busy = true;
    const r = await run(() => api.setLibraryPath(path));
    if (r) {
      report = r;
      libraryPath = path;
    }
    await refresh();
    busy = false;
  }

  async function play(v: VersionInfo) {
    if (busy) return;
    busy = true;
    const r = await run(() => api.launchVersion(v.id));
    if (r?.note) showToast(r.note);
    await refresh();
    busy = false;
  }

  async function chooseExe(path: string) {
    const v = pickerVersion;
    pickerVersion = null;
    if (!v) return;
    await run(() => api.setLaunchTarget(v.id, path));
    await refresh();
  }
</script>

{#snippet banners()}
  {#if error}
    <div class="banner error" role="alert">
      <span>{error}</span>
      <button onclick={() => (error = null)} aria-label={t("common.close")}>✕</button>
    </div>
  {/if}
  {#if readOnly}
    <div class="banner warn">{t("app.readOnlyBanner")}</div>
  {/if}

  {#if unfinished}
    <div class="banner warn">
      <span>{mergeRunLabel(unfinished) ? t("app.unfinishedMerge", { kind: mergeRunLabel(unfinished) ?? "" }) : t("app.unfinished")}</span>
      <span class="btns">
        <button onclick={() => finishRun(false)} disabled={busy || readOnly}>{unfinished.status === "undoneWithErrors" ? t("common.retry") : t("app.resume")}</button>
        {#if canUndoUnfinished}
          <button onclick={() => (confirmUndoRun = true)} disabled={busy || readOnly}>{t("common.undo")}</button>
        {/if}
      </span>
    </div>
  {/if}
{/snippet}

{#snippet pages()}
  {#if view === "wiki"}
    <WikiPage />
  {:else if view === "attachments"}
    <LooseAttachments items={loose} games={games} {readOnly} bind:dropTarget onchanged={reloadAttachments}
      onerror={(e) => (error = errorText(e))} ontoast={showToast} />
  {:else if view === "import"}
    <ImportPage {queue} {games} {readOnly} {settingsKey} {dragging} {mergeDrop} onopenorganizer={() => (view = "organizer")} onrefresh={async () => { await refresh(); }} onshowgame={showGame} onerror={(e) => (error = errorText(e))} ontoast={showToast} />
  {:else if view === "organizer"}
    <OrganizerPage
      {libraryPath}
      {organizerTarget}
      {busy}
      {readOnly}
      setBusy={(b) => (busy = b)}
      onrefresh={async () => { await refresh(); await checkUnfinished(); }}
      onerror={(e) => (error = errorText(e))} />
  {/if}
{/snippet}

{#snippet detail()}
  {#if selected}
    <GameDetail
      game={selected}
      {busy}
      {readOnly}
      {sessions}
      {reloadKey}
      saveBadge={proposalGames.includes(selected.id)}
      onsaveseen={() => (proposalGames = proposalGames.filter((id) => id !== selected.id))}
      onchanged={refresh}
      onerror={(e) => (error = errorText(e))}
      ontoast={showToast}
      onsettings={() => (showSettings = true)}
      onplay={play}
      onfolder={(v) => run(() => api.openVersionFolder(v.id))}
      onpickexe={(v) => (pickerVersion = v)}
      onsetdefault={setDefault}
      variant={layout === "ubiquity" ? "ubiquity" : "steam"}
    />
  {/if}
{/snippet}

{#if layout === "ubiquity"}
  <UbiquityShell {games} {visible} {selectedId} bind:query bind:sort bind:view={() => ubView, setUbView} {tileShape} {savedFilters}
    {busy} {readOnly} {libraryPath} {attentionCount} looseCount={loose.length}
    {banners} {detail} {pages} {sessions}
    onplay={play} onpickexe={(v) => (pickerVersion = v)} onsetdefault={setDefault}
    onopen={(id) => { selectedId = id; view = "library"; }}
    onsavefilter={saveFilter} ondeletefilter={deleteFilter}
    onrescan={doRescan} onsettings={() => (showSettings = true)} />
{:else}
<div class="app">
  <header>
    <span class="brand">Pgame Launcher</span>
    <span class="spacer"></span>
    <button onclick={() => (view = view === "import" ? "library" : "import")} disabled={busy}>
      {view === "import" ? t("app.back") : t("app.import")}{#if attentionCount > 0 && view !== "import"} <span class="badge">{attentionCount}</span>{/if}
    </button>
    <button onclick={() => (view = view === "attachments" ? "library" : "attachments")} disabled={busy}>
      {view === "attachments" ? t("app.back") : t("app.attachments")}{#if loose.length > 0 && view !== "attachments"} <span class="badge">{loose.length}</span>{/if}
    </button>
    <button onclick={() => (view = view === "organizer" ? "library" : "organizer")} disabled={busy}>
      {view === "organizer" ? t("app.back") : t("app.organizer")}
    </button>
    <button onclick={() => (view = view === "wiki" ? "library" : "wiki")}>
      {view === "wiki" ? t("app.back") : t("app.wiki")}
    </button>
    <button onclick={doRescan} disabled={busy || readOnly || !libraryPath}>{t("app.rescan")}</button>
    <button onclick={() => (showSettings = true)}>{t("app.settings")}</button>
  </header>

  {@render banners()}

  <div class="body">
    {#if view === "library" || view === "attachments"}
      <Sidebar games={visible} {selectedId} bind:query bind:sort {dropTarget}
        allGames={games} {savedFilters} onsavefilter={saveFilter} ondeletefilter={deleteFilter}
        onselect={(id) => { selectedId = id; view = "library"; }} />
    {/if}
    <main>
      {#if view !== "library"}
        {@render pages()}
      {:else if selected}
        {@render detail()}
      {:else}
        <HomeGrid games={visible} onselect={(id) => (selectedId = id)} />
      {/if}
    </main>
  </div>
</div>
{/if}

{#if showSettings}
  <SettingsDialog {libraryPath} {report} {busy} {readOnly} onchoose={chooseLibrary} onerror={dialogError}
    onrescanfull={doRescanFull} ontakeover={takeOver} onimportsaved={() => settingsKey++} onclose={() => (showSettings = false)}
    {layout} {tileShape} onlayout={(l, s) => { layout = l; tileShape = s; }} />
{/if}
{#if dragging && view !== "import"}
  <div class="drop-overlay" aria-hidden="true">{t("app.dropOverlay")}</div>
{/if}
{#if pendingAttach && selected}
  <ConfirmDialog
    text={tn("app.attachConfirm", pendingAttach.length, { title: selected.title })}
    confirmLabel={t("app.attachToGame")}
    onconfirm={() => addAttach(pendingAttach!, selected!.id)}
    altLabel={t("app.attachLoose")}
    onalt={() => addAttach(pendingAttach!, null)}
    oncancel={() => (pendingAttach = null)} />
{/if}
{#if pendingLe}
  <ToolInstallDialog
    tool="le"
    zip={pendingLe}
    oninstalled={leInstalled}
    oncancel={() => (pendingLe = null)} />
{/if}
{#if pendingMtool}
  <ToolInstallDialog
    zip={pendingMtool}
    oninstalled={mtoolInstalled}
    oncancel={() => (pendingMtool = null)} />
{/if}
{#if pendingEnableImport}
  <ConfirmDialog
    text={t("app.importOffConfirm")}
    confirmLabel={t("app.importTurnOn")}
    onconfirm={enableImportNow}
    oncancel={() => (pendingEnableImport = false)} />
{/if}
{#if toast}
  <div class="toast" role="status">{toast}</div>
{/if}
{#if confirmUndoRun}
  <ConfirmDialog text={t("organizer.undoConfirm")} confirmLabel={t("common.undo")}
    onconfirm={() => finishRun(true)} oncancel={() => (confirmUndoRun = false)} />
{/if}
{#if pickerVersion}
  <ExePicker version={pickerVersion} onchoose={chooseExe} onerror={dialogError} onclose={() => (pickerVersion = null)} />
{/if}

<style>
  .app { display: flex; flex-direction: column; height: 100vh; }
  header { display: flex; align-items: center; gap: 8px; padding: 8px 12px; background: #171a21; border-bottom: 1px solid #0e1218; }
  .brand { font-weight: 700; letter-spacing: 0.05em; }
  .spacer { flex: 1; }
  .banner { display: flex; justify-content: space-between; align-items: center; padding: 8px 14px; color: #fff; }
  .banner.error { background: var(--danger); }
  .banner.warn { background: var(--warn); color: #1a1a1a; }
  .btns { display: flex; gap: 8px; }
  .badge { background: var(--warn); color: #1a1a1a; border-radius: 9px; padding: 0 6px; font-size: 12px; font-weight: 700; }
  .drop-overlay { position: fixed; inset: 0; z-index: 100; display: grid; place-items: center; background: rgba(20, 40, 70, 0.8);
    border: 3px dashed var(--accent); font-size: 24px; pointer-events: none; }
  .toast { position: fixed; bottom: 20px; left: 50%; transform: translateX(-50%); background: var(--bg-2); border: 1px solid #3a4f66;
    padding: 10px 16px; border-radius: 4px; z-index: 90; }
  .banner button { background: transparent; padding: 2px 8px; color: inherit; }
  .body { flex: 1; display: flex; min-height: 0; }
  main { flex: 1; overflow-y: auto; background: linear-gradient(to bottom, var(--bg-2), var(--bg)); }
</style>
