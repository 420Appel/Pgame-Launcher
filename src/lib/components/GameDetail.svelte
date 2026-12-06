<script lang="ts" module>
  export type DetailTab = "info" | "screenshots" | "attachments" | "versions";
  // Active tab per game, for this session only (not in localStorage).
  const tabByGame = $state<Record<number, DetailTab>>({});
</script>

<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import * as api from "$lib/api";
  import type { ApplyReport, GameAttachments, GameDetails, GameSummary, MetaInfo, PlaySessionView, RankedCandidate, VersionInfo } from "$lib/api";
  import { isNotOrganizedError } from "$lib/attachments";
  import { engineName, gradientFor, relativeTime, versionName } from "$lib/format";
  import { bestSaveDir, formatPlaytime, sessionFor, sessionLabel } from "$lib/play";
  import { availableMethods, dismissHintLocal, effectiveMethod, localHintDismissed, mergeDismissals, suggestedMethod, type Method, type MethodOption } from "$lib/startMethod";
  import { assetUrl } from "$lib/media";
  import { siteName, updateLabel } from "$lib/meta";
  import { t } from "$lib/i18n/index.svelte";
  import type { Key } from "$lib/i18n/nl";
  import PlayButton from "./PlayButton.svelte";
  import InfoTab from "./InfoTab.svelte";
  import VersionsTab from "./VersionsTab.svelte";
  import AttachmentsTab from "./AttachmentsTab.svelte";
  import SavePanel from "./SavePanel.svelte";
  import TitleDialog from "./TitleDialog.svelte";
  import ScreenshotsTab from "./ScreenshotsTab.svelte";
  import MetadataDialog from "./MetadataDialog.svelte";
  import RepairDialog from "./RepairDialog.svelte";
  import RenameDialog from "./RenameDialog.svelte";
  import { needsRepairFirst, showLooseBanner, showTidyNote } from "$lib/repair";

  let {
    game,
    busy = false,
    readOnly = false,
    sessions = [],
    reloadKey = 0,
    saveBadge = false,
    onsaveseen = () => {},
    onplay,
    onfolder,
    onpickexe,
    onsetdefault,
    onchanged,
    onerror,
    ontoast,
    onsettings = () => {},
    variant = "steam",
  }: {
    /** "ubiquity": no hero band (the shell's art stage shows the art) and styled for the translucent panel; tabs and actions stay the same. */
    variant?: "steam" | "ubiquity";
    onsetdefault: (gameId: number, versionId: number | null) => void;
    game: GameSummary;
    busy?: boolean;
    readOnly?: boolean;
    sessions?: PlaySessionView[];
    /** Increase to reload details/attachments. */
    reloadKey?: number;
    /** There is a save-folder proposal for this game (badge on 💾; opens nothing by itself). */
    saveBadge?: boolean;
    onsaveseen?: () => void;
    onplay: (v: VersionInfo) => void;
    onfolder: (v: VersionInfo) => void;
    onpickexe: (v: VersionInfo) => void;
    onchanged: () => void;
    onerror: (e: unknown) => void;
    ontoast: (t: string) => void;
    /** Opens Settings (for "Set up Locale Emulator/MTool"). */
    onsettings?: () => void;
  } = $props();

  const current = $derived(
    game.versions.find((v) => v.id === game.defaultVersionId) ?? game.versions[0],
  );
  const tab = $derived<DetailTab>(tabByGame[game.id] ?? "info");
  const session = $derived(current ? sessionFor(sessions, current.id) : null);

  let details = $state<GameDetails | null>(null);
  let mtoolValid = $state(false);
  let leValid = $state(false);
  let localDismissed = $state<Record<api.PlayWith, boolean>>({ jpLocale: false, mtool: false });
  const curDetails = $derived(details?.versions.find((v) => v.versionId === current?.id) ?? null);
  const avail = $derived(availableMethods(curDetails, mtoolValid, leValid, current?.target != null));
  const method = $derived(effectiveMethod(details?.playWith ?? null, avail));
  // What the radio button shows: the saved choice, even if it is temporarily unavailable.
  const storedMethod = $derived<Method>(details?.playWith ?? "normal");
  const suggestion = $derived(suggestedMethod(curDetails, details?.playWith ?? null, mergeDismissals(details?.hintsDismissed, localDismissed)));
  $effect(() => { localDismissed = { jpLocale: localHintDismissed(game.id, "jpLocale"), mtool: localHintDismissed(game.id, "mtool") }; });
  let attachments = $state<GameAttachments | null>(null);
  let showSave = $state(false);
  let showMenu = $state(false);
  let showTitle = $state(false);
  let showRepair = $state(false);
  let showRename = $state(false);
  let showMeta = $state(false);
  let meta = $state<MetaInfo | null>(null);
  // Search at a single source (menu "Search on…" or the F95 notice); null = all sources.
  let metaSite = $state<string | null>(null);
  let f95Cands = $state<RankedCandidate[]>([]);
  let localKey = $state(0);
  let coverFailed = $state(false);
  const sourceLinks = $derived(meta?.sources ?? []);
  const openSite = (site: string) => { api.openSourcePage(game.id, site).catch((e) => onerror(e)); };

  $effect(() => {
    const id = game.id;
    void reloadKey;
    void localKey;
    void game.playtimeSecs;
    let stale = false;
    api.metaStatus(id).then((m) => { if (!stale) meta = m; }).catch(() => { if (!stale) meta = null; });
    // F95 candidates only exist if the game is not yet linked to F95.
    if (game.hasF95) f95Cands = [];
    else api.metaF95Candidates(id).then((c) => { if (!stale) f95Cands = c; }).catch(() => { if (!stale) f95Cands = []; });
    api.mtoolStatus().then((m) => { if (!stale) mtoolValid = m.valid; }).catch(() => { if (!stale) mtoolValid = false; });
    api.localeEmuStatus().then((m) => { if (!stale) leValid = m.valid; }).catch(() => { if (!stale) leValid = false; });
    api.gameDetails(id).then((d) => { if (!stale) details = d; }).catch((e) => { if (!stale) onerror(e); });
    api.listAttachments(id).then((a) => { if (!stale) attachments = a; }).catch((e) => {
      if (stale) return;
      // Non-organized library: neutral empty state instead of a red message.
      if (isNotOrganizedError(e)) attachments = { files: [], inGame: [], folder: null };
      else onerror(e);
    });
    return () => { stale = true; };
  });
  // Do not show stale data when switching games.
  $effect(() => { void game.id; details = null; attachments = null; meta = null; f95Cands = []; showMenu = false; showMeta = false; metaSite = null; });
  const openSearch = (site?: string) => { metaSite = site ?? null; showMeta = true; };
  $effect(() => { void game.cover; coverFailed = false; });
  const reload = () => { localKey++; };
  const linked = (r: ApplyReport) => {
    const kept = r.keptUserEdited.length ? ` ${t("meta.keptEdited", { fields: r.keptUserEdited.join(", ") })}` : "";
    ontoast(`${t("meta.linkedToast")}.${kept}`);
    onchanged();
  };

  const pending = $derived(sessions.filter((s) => s.state === "pending" && s.gameId === game.id));
  const waiting = $derived(sessions.filter((s) => s.state === "waiting" && s.gameId === game.id));
  const stopWaiting = (id: string) => guard(async () => { await api.cancelWaitingSession(id); onchanged(); });
  const discard = (id: string) => guard(async () => { await api.discardSession(id); onchanged(); });
  const openSave = () => { showSave = true; onsaveseen(); };

  async function guard(f: () => Promise<void>) {
    try { await f(); } catch (e) { onerror(e); }
  }

  const quickSave = () => guard(async () => {
    if (!current) return;
    const info = await api.saveInfo(current.id);
    const dir = bestSaveDir(info);
    if (dir) await api.openSaveDir(current.id, dir);
    else {
      if (info.hint) ontoast(info.hint);
      openSave();
    }
  });

  const pickSaveDir = () => guard(async () => {
    showMenu = false;
    if (!current) return;
    const picked = await open({ directory: true, multiple: false, defaultPath: current.path });
    if (typeof picked !== "string") return;
    await api.setSaveOverride(current.id, picked);
    ontoast(t("detail.saveFolderSet"));
  });

  // Start once with a different method; the saved choice (playWith) is left untouched.
  const playOnce = (v: VersionInfo, m: api.PlayWith | "normal") => guard(async () => {
    const r = m === "normal" ? await api.launchNormal(v.id) : await api.launchWithMethod(v.id, m);
    if (r.note) ontoast(r.note);
    onchanged();
  });

  const chooseMethod = (m: Method) => guard(async () => {
    await api.setPlayWith(game.id, m === "normal" ? null : m);
    reload();
  });

  // "Don't show again": permanently in game.json; only via localStorage on a read-only library.
  const dismissSuggestion = () => guard(async () => {
    const hint = suggestion;
    if (!hint) return;
    if (readOnly) {
      dismissHintLocal(game.id, hint);
      localDismissed = { ...localDismissed, [hint]: true };
      return;
    }
    await api.dismissHint(game.id, hint);
    if (details) details = { ...details, hintsDismissed: { jpLocale: false, mtool: false, ...details.hintsDismissed, [hint]: true } };
  });
  const enableSuggestion = (m: api.PlayWith) => {
    const ready = m === "mtool" ? avail.mtool.available : avail.jpLocale.available;
    if (ready) void chooseMethod(m);
    else onsettings();
  };

  const saveTitle = (title: string) => guard(async () => {
    showTitle = false;
    await api.setGameTitle(game.id, title);
    onchanged();
  });

  const methodRows = $derived<[Method, string, MethodOption][]>([
    ["normal", t("startMethod.normal"), avail.normal],
    ["mtool", t("startMethod.mtool"), avail.mtool],
    ["jpLocale", t("startMethod.jpLocale"), avail.jpLocale],
  ]);

  const tidy = () => guard(async () => {
    const r = await api.tidyExecute(game.id);
    ontoast(r.failed.length ? t("repair.failed", { n: r.failed.length }) : t("tidy.done", { n: r.done }));
    onchanged();
  });
  const renamed = (r: api.ExecReport, folders: number) => {
    ontoast(r.failed.length ? t("rename.failed", { n: r.failed.length }) : t("rename.done", { n: Math.max(0, folders - r.failed.length) }));
    // The backend already rescanned (same game id); refresh the list and this detail.
    onchanged();
    reload();
  };
  const repaired = (r: api.ExecReport) => {
    showRepair = false;
    ontoast(r.failed.length ? t("repair.failed", { n: r.failed.length }) : t("repair.done", { n: r.done }));
    // Rescanning already happened in the backend; refresh the list and this detail.
    onchanged();
    reload();
  };

  const titleOf = (id: number) => (id === game.id ? game.title : t("common.gameN", { id }));
  const tabs = $derived<[DetailTab, string][]>([
    ["info", t("detail.tab.info")],
    ["screenshots", t("detail.tab.screenshots")],
    ["attachments", t("detail.tab.attachments", { n: attachments?.files.length ?? 0 })],
    ["versions", t("detail.tab.versions")],
  ]);
</script>

<svelte:window onclick={(e) => { if (showMenu && !(e.target as Element).closest("[data-gear]")) showMenu = false; }} />

{#if current}
  <div class="detail" class:ubiquity={variant === "ubiquity"}>
    <!-- Ubiquity: no hero band, the shell's art stage shows the art, logo and title. -->
    {#if variant !== "ubiquity"}
      <div class="hero" style:background={gradientFor(game.title)}>
        {#if game.cover && !coverFailed}
          <img class="bg" src={assetUrl(game.cover)} alt="" onerror={() => (coverFailed = true)} />
          <div class="shade"></div>
        {/if}
        <h1>{game.title}</h1>
      </div>
    {/if}
    <div class="bar">
      <PlayButton versions={game.versions} defaultVersion={current} disabled={busy} {readOnly} {onplay} onpick={onpickexe}
        gameId={game.id} pinned={game.defaultPinned} {onsetdefault} {session} {method}
        mtool={avail.mtool.available} jpLocale={avail.jpLocale.available} ononce={playOnce} />
      <div class="info">
        <div><span>{t("detail.version")}</span>{versionName(current)}</div>
        <div><span>{t("detail.engine")}</span>{engineName(current.engine)}</div>
        <div><span>{t("detail.lastPlayed")}</span>{relativeTime(game.lastPlayed)}</div>
        <div><span>{t("detail.playtime")}</span>{formatPlaytime(game.playtimeSecs)}</div>
        <div><span>{t("detail.versions")}</span>{game.versions.length}</div>
      </div>
      {#if game.update}
        <span class="update">{updateLabel(game.update, t)}</span>
        <button class="open-page" onclick={() => openSite(game.update!.site)}>{t("update.openPage")}</button>
      {/if}
    </div>
    <div class="tools">
      {#each sourceLinks as s (s.site)}
        <button class="source" title={t("update.openSource", { site: siteName(s.site) })} onclick={() => openSite(s.site)}>{siteName(s.site)}{#if s.version} <small>{s.version}</small>{/if}</button>
      {/each}
      <button onclick={() => onfolder(current)}>{t("detail.gameFolder")}</button>
      <button disabled={readOnly} onclick={() => openSearch()}>{t("meta.search")}</button>
      <div class="split">
        <button class="left" onclick={quickSave}>{t("detail.saveFolder")}{#if saveBadge} <span class="dot" title={t("detail.saveBadge")}></span>{/if}</button>
        <button class="right" aria-label={t("detail.saveOptions")} onclick={openSave}>▾</button>
      </div>
      <div class="gear" data-gear>
        <button aria-label={t("detail.moreOptions")} onclick={() => (showMenu = !showMenu)}>⚙</button>
        {#if showMenu}
          <ul class="menu">
            <li><button disabled={readOnly} onclick={() => { showMenu = false; onpickexe(current); }}>{t("detail.pickOtherExe")}</button></li>
            <li><button disabled={readOnly} onclick={pickSaveDir}>{t("detail.pickSaveFolder")}</button></li>
            <li><button disabled={readOnly} onclick={() => { showMenu = false; showTitle = true; }}>{t("detail.editTitle")}</button></li>
            <li><button disabled={readOnly} onclick={() => { showMenu = false; showRename = true; }}>{t("rename.menu")}</button></li>
            <li class="sep" role="presentation"></li>
            <li class="head" role="presentation">{t("startMethod.title")}</li>
            {#each methodRows as [m, label, opt] (m)}
              <li role="presentation">
                <button class="radio" disabled={readOnly || (!opt.available && storedMethod !== m)} role="menuitemradio" aria-checked={storedMethod === m}
                  onclick={() => chooseMethod(m)}>
                  <span>{storedMethod === m ? "◉" : "○"} {label}</span>
                  {#if opt.reason}<small>{t(opt.reason as Key)}</small>{/if}
                </button>
              </li>
            {/each}
          </ul>
        {/if}
      </div>
    </div>

    {#if showLooseBanner(game)}
      <div class="loose-banner">
        <span>{t("repair.banner")}</span>
        <button disabled={readOnly} onclick={() => (showRepair = true)}>{t("repair.button")}</button>
      </div>
    {/if}

    {#if showTidyNote(game)}
      <div class="loose-banner">
        <span>{t("tidy.note")}</span>
        <button disabled={readOnly} onclick={tidy}>{t("tidy.button")}</button>
      </div>
    {/if}

    {#if !game.hasF95 && f95Cands.length > 0}
      <div class="f95-banner">
        <span>{t("meta.f95Banner")}</span>
        <button disabled={readOnly} onclick={() => openSearch("f95")}>{t("meta.f95Choose")}</button>
      </div>
    {/if}

    {#if suggestion}
      <div class="suggest">
        <span>{suggestion === "mtool" ? t("startMethod.suggestMtool") : t("startMethod.suggestJp")}</span>
        <span class="acts">
          <button disabled={readOnly} onclick={() => enableSuggestion(suggestion)}>{(suggestion === "mtool" ? avail.mtool.available : avail.jpLocale.available) ? t("startMethod.enable") : suggestion === "mtool" ? t("startMethod.setupMtool") : t("startMethod.setupLe")}</button>
          <button onclick={dismissSuggestion}>{t("startMethod.dismiss")}</button>
        </span>
      </div>
    {/if}

    {#each waiting as w (w.id)}
      <div class="pending">
        <span>{sessionLabel(w)}</span>
        <button onclick={() => stopWaiting(w.id)}>{t("detail.stopWaiting")}</button>
      </div>
    {/each}

    {#each pending as p (p.id)}
      <div class="pending">
        <span>{t("play.pending", { note: p.note ?? t("common.unknownReason") })}</span>
        <button disabled={readOnly} onclick={() => discard(p.id)}>{t("detail.discard")}</button>
      </div>
    {/each}

    <div class="tabs" role="tablist">
      {#each tabs as [id, label] (id)}
        <button role="tab" aria-selected={tab === id} class:active={tab === id} onclick={() => (tabByGame[game.id] = id)}>{label}</button>
      {/each}
    </div>

    {#if tab === "info"}
      <InfoTab {details} {current} {meta} gameId={game.id} {readOnly} {onerror} {ontoast} onreload={reload} onsearch={openSearch} />
    {:else if tab === "screenshots"}
      <ScreenshotsTab gameId={game.id} {reloadKey} {onerror} />
    {:else if tab === "attachments"}
      <AttachmentsTab gameId={game.id} data={attachments} {readOnly} {titleOf} {onchanged} {onerror} {ontoast} />
    {:else}
      <VersionsTab {game} {details} {busy} {readOnly} {onplay} {onfolder} {onpickexe} {onsetdefault} />
    {/if}
  </div>

  {#if showSave}
    <SavePanel version={current} {readOnly} onclose={() => (showSave = false)} {onerror} {ontoast} />
  {/if}
  {#if showMeta}
    <MetadataDialog gameId={game.id} title={game.title} {readOnly} site={metaSite}
      stored={metaSite === "f95" ? f95Cands : metaSite ? [] : meta?.state === "needsChoice" || meta?.state === "notFound" ? meta.candidates : []}
      storedWeak={!metaSite && meta?.state === "notFound"}
      onlinked={linked} onclose={() => { showMeta = false; reload(); }} />
  {/if}
  {#if showRepair}
    <RepairDialog gameId={game.id} title={game.title} {readOnly} onclose={() => (showRepair = false)} ondone={repaired} {onerror} />
  {/if}
  {#if showRename}
    <RenameDialog gameIds={[game.id]} {readOnly} onclose={() => (showRename = false)} ondone={renamed} {onerror} />
  {/if}
  {#if showTitle}
    <TitleDialog title={game.title} onsave={saveTitle} onclose={() => (showTitle = false)} />
  {/if}
{:else if needsRepairFirst(game)}
  <!-- Loose game folder without a version folder: no playable version, repair first. -->
  <div class="detail" class:ubiquity={variant === "ubiquity"}>
    {#if variant !== "ubiquity"}
      <div class="hero" style:background={gradientFor(game.title)}>
        <h1>{game.title}</h1>
      </div>
    {/if}
    <div class="bar">
      <button class="play-disabled" disabled title={t("repair.first")}>{t("repair.first")}</button>
    </div>
    <div class="loose-banner">
      <span>{t("repair.banner")}</span>
      <button disabled={readOnly} onclick={() => (showRepair = true)}>{t("repair.button")}</button>
    </div>
  </div>
  {#if showRepair}
    <RepairDialog gameId={game.id} title={game.title} {readOnly} onclose={() => (showRepair = false)} ondone={repaired} {onerror} />
  {/if}
{/if}

<style>
  .hero {
    position: relative; overflow: hidden;
    aspect-ratio: 1920 / 620; max-height: 340px; width: 100%;
    display: flex; align-items: flex-end; padding: 24px 32px;
  }
  .bg { position: absolute; inset: -24px; width: calc(100% + 48px); height: calc(100% + 48px); object-fit: cover;
    filter: blur(14px) brightness(0.55); }
  .shade { position: absolute; inset: 0; background: linear-gradient(to top, var(--bg-2), rgba(0, 0, 0, 0) 70%); }
  .source small { opacity: 0.7; }
  .update { background: var(--warn); color: #1a1a1a; border-radius: 3px; padding: 4px 10px; font-weight: 700; }
  h1 { position: relative; margin: 0; font-size: 40px; color: #fff; text-shadow: 0 2px 8px #000; overflow-wrap: anywhere; }
  .bar { display: flex; align-items: center; gap: 32px; padding: 16px 32px; background: rgba(0, 0, 0, 0.25); flex-wrap: wrap; }
  .info { display: flex; gap: 28px; flex-wrap: wrap; }
  .info div { display: flex; flex-direction: column; }
  .info span { color: var(--text-dim); font-size: 11px; text-transform: uppercase; }
  .tools { display: flex; gap: 8px; padding: 12px 32px; }
  .split { display: flex; }
  .split .left { border-radius: 3px 0 0 3px; }
  .split .right { border-radius: 0 3px 3px 0; border-left: 1px solid #1b2838; padding: 6px 8px; }
  .gear { position: relative; }
  .menu { position: absolute; z-index: 10; left: 0; top: 100%; margin: 4px 0 0; padding: 4px; list-style: none; min-width: 200px;
    background: #1b2838; border: 1px solid #3a4f66; border-radius: 3px; box-shadow: 0 4px 16px rgba(0, 0, 0, 0.6); }
  .menu button { width: 100%; text-align: left; background: transparent; }
  .menu button:hover:not(:disabled) { background: var(--panel-hover); }
  .menu .sep { height: 1px; background: #3a4f66; margin: 4px 0; }
  .menu .head { color: var(--text-dim); font-size: 11px; text-transform: uppercase; padding: 4px 8px 2px; }
  .menu .radio { display: flex; flex-direction: column; align-items: flex-start; }
  .menu .radio small { color: var(--text-dim); }
  .suggest { display: flex; justify-content: space-between; align-items: center; gap: 12px; margin: 8px 32px 0;
    padding: 8px 12px; background: #2a3a4f; border-radius: 3px; flex-wrap: wrap; }
  .suggest .acts { display: flex; gap: 8px; }
  .tabs { display: flex; gap: 2px; padding: 0 32px; border-bottom: 1px solid #0e1218; }
  .tabs button { background: transparent; border-radius: 3px 3px 0 0; color: var(--text-dim); }
  .tabs button.active { background: var(--panel); color: var(--text); }
  .dot { display: inline-block; width: 8px; height: 8px; border-radius: 50%; background: #f0c040; vertical-align: middle; }
  .f95-banner { display: flex; justify-content: space-between; align-items: center; gap: 12px; margin: 8px 32px 0;
    padding: 8px 12px; background: #2a3a4f; border-radius: 3px; }
  .play-disabled { padding: 10px 24px; border-radius: 4px; opacity: .6; cursor: not-allowed; }
  .loose-banner { display: flex; justify-content: space-between; align-items: center; gap: 12px; margin: 8px 32px 0;
    padding: 8px 12px; background: var(--warn); color: #1a1a1a; border-radius: 3px; }
  .pending { display: flex; justify-content: space-between; align-items: center; gap: 12px; margin: 8px 32px 0;
    padding: 8px 12px; background: var(--warn); color: #1a1a1a; border-radius: 3px; }

  /* Ubiquity: the detail sits on the shell's translucent dark panel. Only under .detail.ubiquity,
     so the Steam rendering above stays as it is. */
  .detail.ubiquity { padding-bottom: 28px; }
  .detail.ubiquity .bar { background: transparent; gap: 28px; padding: 22px 28px 14px; border-bottom: 1px solid rgba(255, 255, 255, 0.08); }
  .detail.ubiquity .info span { color: #9aa0ab; letter-spacing: 0.04em; }
  .detail.ubiquity .tools { flex-wrap: wrap; padding: 14px 28px 6px; }
  .detail.ubiquity .tools > button, .detail.ubiquity .split button, .detail.ubiquity .gear > button {
    background: rgba(255, 255, 255, 0.08); border-color: transparent; }
  .detail.ubiquity .tools > button:hover:not(:disabled), .detail.ubiquity .split button:hover:not(:disabled),
  .detail.ubiquity .gear > button:hover:not(:disabled) { background: rgba(255, 255, 255, 0.16); }
  .detail.ubiquity .split .left { border-radius: 6px 0 0 6px; }
  .detail.ubiquity .split .right { border-radius: 0 6px 6px 0; border-left-color: rgba(0, 0, 0, 0.35); }
  .detail.ubiquity .tools > button, .detail.ubiquity .gear > button { border-radius: 6px; }
  .detail.ubiquity .menu { background: rgba(22, 25, 31, 0.97); border-color: rgba(255, 255, 255, 0.12); border-radius: 6px;
    backdrop-filter: blur(8px); }
  .detail.ubiquity .menu .sep { background: rgba(255, 255, 255, 0.12); }
  .detail.ubiquity .suggest, .detail.ubiquity .f95-banner { background: rgba(255, 255, 255, 0.08); }
  .detail.ubiquity .suggest, .detail.ubiquity .f95-banner, .detail.ubiquity .loose-banner, .detail.ubiquity .pending {
    margin: 8px 28px 0; border-radius: 6px; }
  .detail.ubiquity .tabs { margin-top: 18px; padding: 0 28px; gap: 4px; border-bottom-color: rgba(255, 255, 255, 0.1); }
  .detail.ubiquity .tabs button { border-radius: 0; border-color: transparent; color: #9aa0ab; }
  .detail.ubiquity .tabs button:hover { color: var(--text); }
  .detail.ubiquity .tabs button.active { background: transparent; color: #fff; box-shadow: inset 0 -2px 0 var(--ub-accent, #e0457b); }
</style>
