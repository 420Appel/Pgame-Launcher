<script lang="ts">
  import { open } from "@tauri-apps/plugin-dialog";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { onMount } from "svelte";
  import type { ImportSettings, Layout, LocaleEmuStatus, MtoolStatus, ScanReport, SevenZipInfo, TileShape } from "$lib/api";
  import { f95LoginOpen, f95SetEnabled, f95Status, getImportSettings, getSettings, importSetEnabled, importStatus, metaScanAll, metaScanStop, localeEmuDetect, localeEmuOpenFolder, localeEmuSetPath, localeEmuStatus, mtoolDetect, mtoolSetPath, mtoolStatus, onMetaProgress, onUpdateCheckProgress, setArchivePasswords, setAutoMetadata, setImportSettings, setLanguage, setLayout, setTileShape, updateCheckNow, updateCheckStatus } from "$lib/api";
  import { parsePasswordLines } from "$lib/importer";
  import type { CheckReport, MetaProgress, UpdateCheckStatus } from "$lib/api";
  import { relativeTime } from "$lib/format";
  import { LANGUAGES, i18n, isLang, setLang, t, tn, type Key } from "$lib/i18n/index.svelte";
  import ConfirmDialog from "./ConfirmDialog.svelte";
  import ToolInstallDialog from "./ToolInstallDialog.svelte";

  const MTOOL_URL = "https://mtool.app";
  const LE_URL = "https://github.com/xupefei/Locale-Emulator/releases";
  /** Opens a fixed download page in the default browser. */
  async function openLink(url: string) {
    try { await openUrl(url); } catch (e) { onerror(e); }
  }
  
  import SourcesSettings from "./SourcesSettings.svelte";

  let {
    onimportsaved,
    libraryPath,
    report,
    busy = false,
    onchoose,
    onerror,
    onclose,
    readOnly = false,
    onrescanfull,
    ontakeover,
    layout = "steam",
    tileShape = "portrait",
    onlayout,
  }: {
    layout?: Layout;
    tileShape?: TileShape;
    onlayout?: (l: Layout, s: TileShape) => void;
    onimportsaved?: () => void;
    readOnly?: boolean;
    onrescanfull: () => void;
    ontakeover: () => void;
    onerror: (e: unknown) => void;
    libraryPath: string | null;
    report: ScanReport | null;
    busy?: boolean;
    onchoose: (path: string) => void;
    onclose: () => void;
  } = $props();

  let curLayout = $state<Layout>("steam");
  let curShape = $state<TileShape>("portrait");
  $effect.pre(() => {
    curLayout = layout;
    curShape = tileShape;
  });
  async function changeLayout(l: Layout) {
    try {
      await setLayout(l);
      curLayout = l;
      onlayout?.(curLayout, curShape);
    } catch (e) {
      onerror(e);
    }
  }
  async function changeShape(s: TileShape) {
    try {
      await setTileShape(s);
      curShape = s;
      onlayout?.(curLayout, curShape);
    } catch (e) {
      onerror(e);
    }
  }

  let confirmTakeover = $state(false);
  let imp = $state<ImportSettings | null>(null);
  let sevenZip = $state<SevenZipInfo | null>(null);
  let sevenZipError = $state<string | null>(null);
  let importEnabled = $state(false);
  let importWarning = $state<string | null>(null);
  let saving = $state(false);
  let autoMeta = $state(false);
  let portableDir = $state<string | null>(null);
  let portableFallback = $state(false);
  let archivePw = $state("");
  async function saveArchivePw() {
    try {
      const list = parsePasswordLines(archivePw);
      await setArchivePasswords(list);
      archivePw = list.join("\n");
    } catch (e) {
      onerror(e);
    }
  }
  let mtool = $state<MtoolStatus | null>(null);
  let mtoolNote = $state<string | null>(null);
  let mtoolZip = $state<string | null>(null);
  async function loadMtool() {
    try {
      mtool = await mtoolStatus();
    } catch (e) {
      onerror(e);
    }
  }
  async function setMtool(path: string | null) {
    mtoolNote = null;
    try {
      await mtoolSetPath(path);
    } catch (e) {
      onerror(e);
    }
    await loadMtool();
  }
  async function pickMtool() {
    try {
      const picked = await open({ directory: true, multiple: false, defaultPath: mtool?.path ?? undefined });
      if (typeof picked === "string") await setMtool(picked);
    } catch (e) {
      onerror(e);
    }
  }
  async function detectMtool() {
    try {
      const found = await mtoolDetect();
      if (found) await setMtool(found);
      else mtoolNote = t("settings.mtoolNotFound");
    } catch (e) {
      onerror(e);
    }
  }
  async function installMtoolZip() {
    mtoolNote = null;
    try {
      const picked = await open({ multiple: false, filters: [{ name: "zip", extensions: ["zip"] }] });
      if (typeof picked !== "string") return;
      mtoolZip = picked;
    } catch (e) {
      onerror(e);
    }
  }
  async function mtoolInstalled() {
    mtoolZip = null;
    mtoolNote = t("settings.mtoolInstalled");
    await loadMtool();
  }
  let le = $state<LocaleEmuStatus | null>(null);
  let leNote = $state<string | null>(null);
  let leZip = $state<string | null>(null);
  async function loadLe() {
    try {
      le = await localeEmuStatus();
    } catch (e) {
      onerror(e);
    }
  }
  async function setLe(path: string | null) {
    leNote = null;
    try {
      await localeEmuSetPath(path);
    } catch (e) {
      onerror(e);
    }
    await loadLe();
  }
  async function pickLe() {
    try {
      const picked = await open({ directory: true, multiple: false, defaultPath: le?.path ?? undefined });
      if (typeof picked === "string") await setLe(picked);
    } catch (e) {
      onerror(e);
    }
  }
  async function detectLe() {
    try {
      const found = await localeEmuDetect();
      if (found) await setLe(found);
      else leNote = t("settings.leNotFound");
    } catch (e) {
      onerror(e);
    }
  }
  async function installLeZip() {
    leNote = null;
    try {
      const picked = await open({ multiple: false, filters: [{ name: "zip", extensions: ["zip"] }] });
      if (typeof picked !== "string") return;
      leZip = picked;
    } catch (e) {
      onerror(e);
    }
  }
  async function leInstalled() {
    leZip = null;
    await loadLe();
    leNote = t(le?.missingCommon ? "settings.leMissingCommon" : "settings.leInstalled");
  }
  async function openLeFolder() {
    try {
      await localeEmuOpenFolder();
    } catch (e) {
      onerror(e);
    }
  }
  async function testLe() {
    leNote = null;
    await loadLe();
    leNote = le?.valid ? t("settings.leOk") : t(le?.missingCommon ? "settings.leMissingCommon" : "settings.leInvalid");
  }
  async function testMtool() {
    mtoolNote = null;
    await loadMtool();
    mtoolNote = mtool?.valid ? t("settings.mtoolOk") : t("settings.mtoolInvalid");
  }
  let metaBusy = $state(false);
  let metaQueued = $state<number | null>(null);
  let metaProgress = $state<MetaProgress | null>(null);
  // Update check: last run, running progress and the outcome of "Check now".
  let upd = $state<UpdateCheckStatus | null>(null);
  let updProgress = $state<{ done: number; total: number } | null>(null);
  let updReport = $state<CheckReport | null>(null);
  let updBusy = $state(false);
  async function loadUpdates() {
    try {
      upd = await updateCheckStatus();
    } catch (e) {
      onerror(e);
    }
  }
  async function checkNow() {
    updBusy = true;
    updReport = null;
    try {
      updReport = await updateCheckNow();
    } catch (e) {
      onerror(e);
    }
    updBusy = false;
    updProgress = null;
    await loadUpdates();
  }
  // F95Zone: only "logged in or not"; null = not checked yet.
  let f95LoggedIn = $state<boolean | null>(null);
  let f95Enabled = $state(false);
  let f95Busy = $state(false);
  // After "Log in": when returning to this window, check the status and then turn F95 on.
  // Stops after a successful login, 3 attempts or 10 minutes.
  let f95Awaiting = false;
  let f95Attempts = 0;
  let f95AwaitUntil = 0;

  async function refreshF95(enable = false) {
    f95Busy = true;
    try {
      const st = await f95Status(enable);
      f95LoggedIn = st.loggedIn;
      f95Enabled = st.enabled;
      if (st.loggedIn) f95Awaiting = false;
    } catch (e) {
      f95LoggedIn = null;
      onerror(e);
    }
    f95Busy = false;
  }

  async function f95Login() {
    try {
      await f95LoginOpen();
      f95Awaiting = true;
      f95Attempts = 0;
      f95AwaitUntil = Date.now() + 10 * 60 * 1000;
    } catch (e) {
      onerror(e);
    }
  }

  async function toggleF95(on: boolean) {
    try {
      await f95SetEnabled(on);
      f95Enabled = on;
    } catch (e) {
      onerror(e);
    }
  }

  async function toggleAutoMeta(on: boolean) {
    autoMeta = on;
    try {
      await setAutoMetadata(on);
    } catch (e) {
      autoMeta = !on;
      onerror(e);
    }
  }

  async function scanAll() {
    metaBusy = true;
    metaQueued = null;
    try {
      metaQueued = await metaScanAll();
    } catch (e) {
      onerror(e);
    }
    metaBusy = false;
  }

  async function stopScan() {
    try {
      await metaScanStop();
      metaProgress = null;
      metaQueued = null;
    } catch (e) {
      onerror(e);
    }
  }

  const sourceKeys: Record<string, Key> = {
    bundled: "settings.sevenZipSource.bundled",
    installed: "settings.sevenZipSource.installed",
    setting: "settings.sevenZipSource.setting",
  };
  const sourceLabel = (s: string) => (sourceKeys[s] ? t(sourceKeys[s]) : s);

  async function changeLanguage(code: string) {
    if (!isLang(code)) return;
    const previous = i18n.lang;
    setLang(code);
    try {
      await setLanguage(code);
    } catch (e) {
      setLang(previous);
      onerror(e);
    }
  }

  onMount(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    onMetaProgress((p) => (metaProgress = p))
      .then((f) => (disposed ? f() : (unlisten = f)))
      .catch(onerror);
    let unlistenUpd: (() => void) | undefined;
    onUpdateCheckProgress((p) => (updProgress = p.total > 0 && p.done < p.total ? p : null))
      .then((f) => (disposed ? f() : (unlistenUpd = f)))
      .catch(onerror);
    loadUpdates();
    loadMtool();
    loadLe();
    getSettings().then((s) => { portableDir = s.portable ? s.portableDir : null; portableFallback = s.portableFallback; autoMeta = s.autoMetadata; f95Enabled = s.f95Enabled; archivePw = s.archivePasswords.join("\n"); }).catch(onerror);
    const onFocus = () => {
      if (f95Awaiting && (f95Attempts >= 3 || Date.now() > f95AwaitUntil)) f95Awaiting = false;
      if (!f95Awaiting || f95Busy) return;
      f95Attempts += 1;
      refreshF95(true);
    };
    window.addEventListener("focus", onFocus);
    return () => { disposed = true; unlisten?.(); unlistenUpd?.(); window.removeEventListener("focus", onFocus); };
  });

  onMount(async () => {
    try {
      imp = await getImportSettings();
      const st = await importStatus();
      sevenZip = st.sevenZip;
      sevenZipError = st.sevenZipError;
      importEnabled = st.enabled;
      importWarning = st.warning;
    } catch (e) {
      onerror(e);
    }
  });

  async function toggleEnabled(on: boolean) {
    saving = true;
    try {
      const st = await importSetEnabled(on);
      importEnabled = st.enabled;
      onimportsaved?.();
    } catch (e) {
      importEnabled = !on;
      onerror(e);
    }
    saving = false;
  }

  async function saveImport(next: ImportSettings) {
    saving = true;
    try {
      const st = await setImportSettings(next);
      imp = next;
      sevenZip = st.sevenZip;
      sevenZipError = st.sevenZipError;
      importEnabled = st.enabled;
      importWarning = st.warning;
      onimportsaved?.();
    } catch (e) {
      onerror(e);
    }
    saving = false;
  }
  function setDays(v: number) {
    if (!imp || !Number.isFinite(v)) return;
    saveImport({ ...imp, archiveDays: Math.min(3650, Math.max(1, Math.round(v))) });
  }
  async function pickSevenZip() {
    if (!imp) return;
    try {
      const picked = await open({ multiple: false, filters: [{ name: "7z.exe", extensions: ["exe"] }] });
      if (typeof picked === "string") await saveImport({ ...imp, sevenZipPath: picked });
    } catch (e) {
      onerror(e);
    }
  }

  async function pick() {
    try {
      const picked = await open({ directory: true, multiple: false, defaultPath: libraryPath ?? undefined });
      if (typeof picked === "string") onchoose(picked);
    } catch (e) {
      onerror(e);
    }
  }
</script>

<div class="backdrop" role="presentation" onclick={onclose}>
  <div class="dialog" role="dialog" aria-modal="true" aria-label={t("settings.title")} tabindex="-1"
    onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && onclose()}>
    <h3>{t("settings.title")}</h3>
    <div class="label">{t("lang.label")}</div>
    <select aria-label={t("lang.label")} value={i18n.lang} onchange={(e) => changeLanguage(e.currentTarget.value)}>
      {#each LANGUAGES as l (l.code)}<option value={l.code}>{l.label}</option>{/each}
    </select>
    <div class="label">{t("settings.layout")}</div>
    <select aria-label={t("settings.layout")} value={curLayout} onchange={(e) => changeLayout(e.currentTarget.value === "ubiquity" ? "ubiquity" : "steam")}>
      <option value="steam">{t("settings.layout.steam")}</option>
      <option value="ubiquity">{t("settings.layout.ubiquity")}</option>
    </select>
    {#if curLayout === "ubiquity"}
      <div class="label">{t("settings.tileShape")}</div>
      <select aria-label={t("settings.tileShape")} value={curShape} onchange={(e) => changeShape(e.currentTarget.value === "square" ? "square" : "portrait")}>
        <option value="portrait">{t("settings.tileShape.portrait")}</option>
        <option value="square">{t("settings.tileShape.square")}</option>
      </select>
    {/if}
    {#if portableDir}
      <small class="hint">{t("settings.portable", { path: portableDir })}</small>
    {/if}
    {#if portableFallback}
      <small class="hint">{t("settings.portableFallback")}</small>
    {/if}
    <div class="label">{t("settings.library")}</div>
    <div class="path">{libraryPath ?? t("settings.noLibrary")}</div>
    <button onclick={pick} disabled={busy}>{busy ? t("settings.scanning") : t("settings.chooseFolder")}</button>
    <button onclick={onrescanfull} disabled={busy || readOnly || !libraryPath}>{t("settings.rescanFull")}</button>
    <small class="hint">{t("settings.rescanHint")}</small>
    {#if readOnly}
      <button onclick={() => (confirmTakeover = true)} disabled={busy}>{t("settings.takeOver")}</button>
    {/if}
    {#if report}
      <p class="report">
        {t("settings.scanReport", { added: report.added, removed: report.removed, unchanged: report.unchanged, rescanned: report.rescanned })}
      </p>
    {/if}
    {#if imp}
      <div class="label">{t("settings.importSection")}</div>
      <label class="check">
        <input type="checkbox" checked={importEnabled} disabled={saving || readOnly || !libraryPath}
          onchange={(e) => toggleEnabled(e.currentTarget.checked)} />
        {t("settings.importEnabled")}
      </label>
      <small class="hint">{t("settings.importEnabledHint")}</small>
      <label class="check">
        <input type="checkbox" checked={imp.autoDeleteArchives} disabled={saving || readOnly}
          onchange={(e) => imp && saveImport({ ...imp, autoDeleteArchives: e.currentTarget.checked })} />
        {t("settings.archiveDeleteBefore")}
        <input type="number" min="1" max="3650" class="days" value={imp.archiveDays} disabled={saving || readOnly}
          onchange={(e) => setDays(e.currentTarget.valueAsNumber)} />
        {t("settings.archiveDeleteAfter")}
      </label>
      <small class="hint">{t("settings.archiveDeleteHint")}</small>
      <label class="check">
        <input type="checkbox" checked={imp.moveDroppedArchives} disabled={saving || readOnly}
          onchange={(e) => imp && saveImport({ ...imp, moveDroppedArchives: e.currentTarget.checked })} />
        {t("settings.moveDropped")}
      </label>
      <small class="hint">{t("settings.moveDroppedHint")}</small>
      <label class="check">
        <input type="checkbox" checked={imp.autostart} disabled={saving}
          onchange={(e) => imp && saveImport({ ...imp, autostart: e.currentTarget.checked })} />
        {t("settings.autostart")}
      </label>
      {#if importWarning}<small class="hint">{importWarning}</small>{/if}
      <div class="label">{t("settings.sevenZip")}</div>
      {#if sevenZipError}
        <div class="path err">{sevenZipError}</div>
      {:else if sevenZip}
        <div class="path">{t("settings.sevenZipInfo", { version: sevenZip.version, source: sourceLabel(sevenZip.source) })}{#if sevenZip.source !== "bundled"}<br />{sevenZip.exe}{/if}</div>
      {/if}
      <div class="row">
        <button onclick={pickSevenZip} disabled={saving}>{t("settings.pickSevenZip")}</button>
        <button onclick={() => imp && saveImport({ ...imp, sevenZipPath: null })} disabled={saving || !imp.sevenZipPath}>{t("settings.sevenZipAuto")}</button>
      </div>
    {/if}
    <div class="label">{t("settings.archivePasswords")}</div>
    <textarea rows="3" bind:value={archivePw} onblur={saveArchivePw} disabled={readOnly} spellcheck="false" autocomplete="off"></textarea>
    <small class="hint">{t("settings.archivePasswordsHint")}</small>
    <div class="label">{t("settings.mtoolSection")}</div>
    <small class="hint">{t("settings.mtoolHint")}</small>
    <button type="button" class="link" onclick={() => openLink(MTOOL_URL)}>{t("settings.mtoolDownload")} ↗</button>
    {#if mtool?.path}
      <div class="path" class:err={!mtool.valid}>{mtool.path}{#if !mtool.valid}<br />{t("settings.mtoolInvalid")}{/if}</div>
    {:else}
      <div class="path">{t("settings.mtoolNone")}</div>
    {/if}
    <div class="row">
      <button onclick={pickMtool}>{t("settings.mtoolPick")}</button>
      <button onclick={detectMtool}>{t("settings.mtoolAuto")}</button>
      <button onclick={installMtoolZip}>{t("settings.mtoolInstall")}</button>
      <button onclick={testMtool} disabled={!mtool?.path}>{t("settings.mtoolTest")}</button>
      <button onclick={() => setMtool(null)} disabled={!mtool?.path}>{t("settings.mtoolClear")}</button>
    </div>
    {#if mtoolNote}<small class="hint">{mtoolNote}</small>{/if}
    <div class="label">{t("settings.leSection")}</div>
    <small class="hint">{t("settings.leHint")}</small>
    <button type="button" class="link" onclick={() => openLink(LE_URL)}>{t("settings.leDownload")} ↗</button>
    <ol class="steps">
      <li>{t("settings.leStep1")}</li>
      <li>{t("settings.leStep2")}</li>
      <li><strong>{t("settings.leStep3")}</strong></li>
      <li>{t("settings.leStep4")}</li>
    </ol>
    {#if le?.path}
      <div class="path" class:err={!le.valid}>{le.path}{#if !le.valid}<br />{t(le.missingCommon ? "settings.leMissingCommon" : "settings.leInvalid")}{/if}</div>
    {:else}
      <div class="path">{t("settings.leNone")}</div>
    {/if}
    <div class="row">
      <button onclick={pickLe}>{t("settings.lePick")}</button>
      <button onclick={detectLe}>{t("settings.leAuto")}</button>
      <button onclick={installLeZip}>{t("settings.leInstall")}</button>
      <button onclick={openLeFolder} disabled={!le?.path}>{t("settings.leOpenFolder")}</button>
      <button onclick={testLe} disabled={!le?.path}>{t("settings.leTest")}</button>
      <button onclick={() => setLe(null)} disabled={!le?.path}>{t("settings.leClear")}</button>
    </div>
    {#if leNote}<small class="hint">{leNote}</small>{/if}
    <div class="label">{t("settings.metaSection")}</div>
    <label class="check">
      <input type="checkbox" checked={autoMeta} disabled={!libraryPath}
        onchange={(e) => toggleAutoMeta(e.currentTarget.checked)} />
      {t("settings.autoMetadata")}
    </label>
    <small class="hint">{t("settings.autoMetadataHint")}</small>
    <button onclick={scanAll} disabled={metaBusy || readOnly || !libraryPath}>{t("settings.metaScanAll")}</button>
    <small class="hint">{t("settings.metaScanHint")}</small>
    {#if metaQueued !== null}<small class="hint">{tn("settings.metaScanQueued", metaQueued)}</small>{/if}
    {#if metaProgress && metaProgress.total > 0}
      <progress max={metaProgress.total} value={metaProgress.done}></progress>
      <small class="hint">{metaProgress.done >= metaProgress.total
        ? t("settings.metaDone")
        : t("settings.metaProgress", { done: metaProgress.done, total: metaProgress.total })}</small>
      {#if metaProgress.done < metaProgress.total}
        <button onclick={stopScan}>{t("settings.metaScanStop")}</button>
      {/if}
    {/if}
    <SourcesSettings {readOnly} {libraryPath} {onerror} />
    <div class="label">{t("settings.f95Title")}</div>
    <small class="hint">{t("settings.f95Hint")}</small>
    <div class="f95-status">
      {f95LoggedIn === null ? t("settings.f95Unknown") : f95LoggedIn ? t("settings.f95LoggedIn") : t("settings.f95LoggedOut")}
      {#if !f95Enabled}<span class="hint"> · {t("settings.f95Off")}</span>{/if}
    </div>
    <div class="row">
      <button onclick={f95Login}>{t("settings.f95Login")}</button>
      <button onclick={() => refreshF95(false)} disabled={f95Busy}>{t("settings.f95Refresh")}</button>
      {#if f95Enabled}
        <button onclick={() => toggleF95(false)}>{t("settings.f95Disable")}</button>
      {:else if f95LoggedIn}
        <button onclick={() => toggleF95(true)}>{t("settings.f95Enable")}</button>
      {/if}
    </div>
    <div class="label">{t("settings.updatesTitle")}</div>
    <small class="hint">{t("settings.updatesHint")}</small>
    {#if upd}
      <div>{t("settings.updatesLast", { when: relativeTime(upd.lastRun) })}</div>
      <small class="hint">{tn("settings.updatesCount", upd.lastUpdates)}</small>
      {#each upd.lastErrors as err}<small class="err">{err}</small>{/each}
    {/if}
    <button onclick={checkNow} disabled={updBusy || upd?.running || readOnly || !libraryPath}>{t("settings.updatesCheckNow")}</button>
    {#if updProgress}
      <progress max={updProgress.total} value={updProgress.done}></progress>
      <small class="hint">{t("settings.updatesChecking", { done: updProgress.done, total: updProgress.total })}</small>
    {/if}
    {#if updReport}
      <small class="hint">{t("settings.updatesDone", { checked: updReport.checked, updates: updReport.updates })}</small>
      {#each updReport.errors as err}<small class="err">{err}</small>{/each}
    {/if}
    <div class="actions"><button onclick={onclose}>{t("settings.close")}</button></div>
  </div>
</div>

{#if confirmTakeover}
  {#if mtoolZip}
    <ToolInstallDialog tool="mtool" zip={mtoolZip} oninstalled={mtoolInstalled} oncancel={() => (mtoolZip = null)} />
  {/if}
  {#if leZip}
    <ToolInstallDialog tool="le" zip={leZip} oninstalled={leInstalled} oncancel={() => (leZip = null)} />
  {/if}
  <ConfirmDialog
    text={t("settings.takeOverConfirm")}
    onconfirm={() => { confirmTakeover = false; ontakeover(); }}
    oncancel={() => (confirmTakeover = false)} />
{/if}

<style>
  .hint { color: var(--text-dim); }
  .backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.6); display: grid; place-items: center; z-index: 50; }
  .dialog { background: var(--bg-2); border: 1px solid #3a4f66; border-radius: 4px; padding: 20px; width: min(520px, 90vw); max-height: 90vh; overflow-y: auto; overscroll-behavior: contain; display: flex; flex-direction: column; gap: 8px; align-items: flex-start; }
  h3 { margin: 0 0 8px; }
  .label { color: var(--text-dim); font-size: 12px; text-transform: uppercase; }
  .path { background: #101822; padding: 8px; border-radius: 3px; width: 100%; overflow-wrap: anywhere; }
  .report { color: var(--accent); margin: 4px 0; }
  /* Close stays visible at the bottom while the rest scrolls. */
  .actions { position: sticky; bottom: -20px; align-self: stretch; display: flex; justify-content: flex-end; background: var(--bg-2); padding: 8px 0 0; margin-bottom: -8px; }
  .check { display: flex; align-items: center; gap: 6px; }
  .days { width: 70px; }
  .row { display: flex; gap: 8px; }
  .err { color: var(--danger); }
  progress { width: 100%; }
  /* In the scrolling flex column a textarea would shrink to almost nothing (min-height auto is 0 for scroll boxes). */
  textarea { flex-shrink: 0; align-self: stretch; box-sizing: border-box; min-height: 4.5em; resize: vertical; font-family: inherit; }
  .link { background: none; border: none; padding: 0; color: var(--accent); cursor: pointer; text-decoration: underline; font-size: 13px; }
  .steps { margin: 4px 0 6px; padding-left: 22px; font-size: 12px; color: var(--text-dim); }
  .steps li { margin: 2px 0; }
  .steps strong { color: var(--text, inherit); }
</style>
