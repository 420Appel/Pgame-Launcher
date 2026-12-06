<script lang="ts">
  import { onMount } from "svelte";
  import { open } from "@tauri-apps/plugin-dialog";
  import * as api from "$lib/api";
  import type { ExecReport, FailedAction, PlanOverrides, Progress, ReorgPlan, RunStatus, RunSummary } from "$lib/api";
  import {
    countMoves, filterMoves, mergeRunLabel, problemText, strandedSources, summarizePlan, summarizeResult, summaryText, suggestTarget,
    type MoveFilter,
  } from "$lib/organizer";
  import { locale, t, type Key } from "$lib/i18n/index.svelte";
  import ConfirmDialog from "./ConfirmDialog.svelte";

  let {
    libraryPath,
    organizerTarget,
    busy,
    readOnly = false,
    setBusy,
    onrefresh,
    onerror,
  }: {
    libraryPath: string | null;
    organizerTarget: string | null;
    busy: boolean;
    readOnly?: boolean;
    setBusy: (b: boolean) => void;
    onrefresh: () => Promise<unknown>;
    onerror: (e: unknown) => void;
  } = $props();

  // svelte-ignore state_referenced_locally
  let target = $state(organizerTarget ?? (libraryPath ? suggestTarget(libraryPath) : ""));
  let plan = $state<ReorgPlan | null>(null);
  let skip = $state<string[]>([]);
  let titles = $state<Record<string, string>>({});
  let filter = $state<MoveFilter>("all");
  let query = $state("");
  let editing = $state<string | null>(null);
  let editValue = $state("");
  let checkResult = $state<FailedAction[] | null>(null);
  let progress = $state<Progress | null>(null);
  let result = $state<ExecReport | null>(null);
  let resultSummary = $state<string | null>(null);
  let resultIsExecute = $state(false);
  let runs = $state<RunSummary[]>([]);
  let confirm = $state<null | "execute" | "undo">(null);
  let showNonGames = $state(false);

  const filterKeys: MoveFilter[] = ["all", "versions", "archive", "import", "duplicates", "skipped"];
  const filters = $derived<[MoveFilter, string][]>(filterKeys.map((k) => [k, t(`organizer.filter.${k}` as Key)]));
  const statusText = (s: RunStatus): string => t(`organizer.status.${s}` as Key);

  const summary = $derived(plan ? summarizePlan(plan) : null);
  const shown = $derived(plan ? filterMoves(plan.moves, filter, query) : []);
  const counts = $derived(plan ? countMoves(plan) : { folders: 0, archive: 0, inbox: 0 });
  const stranded = $derived(result && resultIsExecute ? strandedSources(result) : []);
  const blocked = $derived(busy || readOnly);
  const canExecute = $derived(!!plan && plan.problems.length === 0 && !blocked && plan.moves.some((m) => !m.skipped));
  const lastRun = $derived(runs.find((r) => r.status !== "undone" && r.status !== "abandoned") ?? null);

  function overrides(): PlanOverrides {
    return { skip: [...skip], titles: { ...titles } };
  }
  function rel(path: string, base: string): string {
    return path.toLowerCase().startsWith(base.toLowerCase()) ? path.slice(base.length).replace(/^[\\/]+/, "") : path;
  }
  function kindText(m: ReorgPlan["moves"][number]): string {
    if (m.kind.type === "version") return t("organizer.kind.version");
    if (m.kind.type === "archive") return t("organizer.kind.archive");
    return m.kind.reason === "noCounterpart" ? t("organizer.kind.importNoCounterpart") : t("organizer.kind.importOther");
  }
  function date(sec: number): string {
    return new Date(sec * 1000).toLocaleString(locale());
  }

  async function guarded<T>(fn: () => Promise<T>): Promise<T | undefined> {
    setBusy(true);
    try {
      return await fn();
    } catch (e) {
      onerror(e);
      return undefined;
    } finally {
      setBusy(false);
    }
  }

  async function loadRuns() {
    try {
      runs = (await api.organizerRuns()).slice().sort((a, b) => b.startedAt - a.startedAt);
    } catch (e) {
      onerror(e);
    }
  }
  onMount(loadRuns);

  async function pickTarget() {
    try {
      const picked = await open({ directory: true, multiple: false, defaultPath: target || undefined });
      if (typeof picked === "string") {
        target = picked;
        plan = null;
      }
    } catch (e) {
      onerror(e);
    }
  }

  async function makePlan(reset: boolean) {
    if (reset) {
      skip = [];
      titles = {};
    }
    checkResult = null;
    result = null;
    resultSummary = null;
    const p = await guarded(() => api.organizerPlan(target, overrides()));
    if (p) plan = p;
  }

  function toggleSkip(from: string) {
    skip = skip.includes(from) ? skip.filter((s) => s !== from) : [...skip, from];
    void makePlan(false);
  }
  function startEdit(m: { from: string; title: string }) {
    editing = m.from;
    editValue = m.title;
  }
  function commitEdit() {
    const from = editing;
    editing = null;
    if (from === null) return;
    const value = editValue.trim();
    if (value) titles = { ...titles, [from]: value };
    void makePlan(false);
  }

  async function check() {
    if (!plan) return;
    const id = plan.id;
    const r = await guarded(() => api.organizerCheck(id));
    if (r) checkResult = r;
  }

  async function withProgress(fn: () => Promise<ExecReport>): Promise<ExecReport | undefined> {
    progress = null;
    let unlisten: (() => void) | null = null;
    try {
      unlisten = await api.onOrganizerProgress((p) => (progress = p));
    } catch (e) {
      onerror(e); // progress not available; execution continues
    }
    try {
      return await guarded(fn);
    } finally {
      unlisten?.();
      progress = null;
    }
  }

  async function execute() {
    confirm = null;
    if (!plan) return;
    const id = plan.id;
    const executed = plan;
    const r = await withProgress(() => api.organizerExecute(id));
    if (r) {
      result = r;
      resultSummary = summaryText(summarizeResult(executed, r));
      resultIsExecute = true;
      plan = null;
    }
    await onrefresh();
    await loadRuns();
  }
  async function abandon(runId: string) {
    const ok = await guarded(async () => {
      await api.organizerAbandon(runId);
      return true;
    });
    if (ok) await loadRuns();
  }
  async function undo(runId: string) {
    confirm = null;
    const r = await withProgress(() => api.organizerUndo(runId));
    if (r) {
      result = r;
      resultSummary = null;
      resultIsExecute = false;
    }
    await onrefresh();
    await loadRuns();
    return r;
  }
  /** After a partially failed run: put everything back to the source and immediately create a new proposal. */
  async function undoAndReplan(runId: string) {
    const r = await undo(runId);
    if (r && r.failed.length === 0) {
      await makePlan(true);
      result = r;
    }
  }
</script>

<div class="page">
  <h2>{t("organizer.title")}</h2>
  <p class="intro">{t("organizer.intro")}</p>
  {#if readOnly}
    <p class="problem">{t("organizer.readOnly")}</p>
  {/if}

  <div class="row">
    <label for="target">{t("organizer.target")}</label>
    <input id="target" class="grow" bind:value={target} disabled={busy} oninput={() => (plan = null)} />
    <button onclick={pickTarget} disabled={busy}>{t("organizer.chooseFolder")}</button>
    <button class="primary" onclick={() => makePlan(true)} disabled={blocked || !target.trim()}>{t("organizer.makePlan")}</button>
  </div>

  {#if progress}
    <div class="progress">
      <progress value={progress.done} max={Math.max(progress.total, 1)}></progress>
      <span>{progress.done} / {progress.total} — {progress.current}</span>
    </div>
  {:else if busy}
    <div class="progress"><span>{t("organizer.busy")}</span></div>
  {/if}

  {#if result}
    <section class="result">
      <h3>{t("organizer.result")}</h3>
      <p>{resultSummary ?? t("organizer.resultLine", { done: result.done, failed: result.failed.length })}</p>
      {#if result.failed.length}
        <ul class="problems">
          {#each result.failed as f}<li>{f.description}: {f.error}</li>{/each}
        </ul>
      {/if}
      {#if stranded.length}
        <p>{t("organizer.stranded")}</p>
        <ul class="stranded">
          {#each stranded as p}<li>{p}</li>{/each}
        </ul>
        <div class="row">
          <button onclick={() => result && undo(result.runId)} disabled={blocked}>{t("common.undo")}</button>
          <button onclick={() => result && undoAndReplan(result.runId)} disabled={blocked}>
            {t("organizer.undoAndReplan")}
          </button>
        </div>
      {/if}
      {#if result.warnings.length}
        <ul class="warnings">
          {#each result.warnings as w}<li>{w}</li>{/each}
        </ul>
      {/if}
    </section>
  {/if}

  {#if plan && summary}
    <section>
      <h3>{t("organizer.proposal")}</h3>
      <p class="summary">
        {t("organizer.summaryLine", { versions: summary.versions, games: summary.games, archive: summary.archive, import: summary.import, duplicates: summary.duplicates, nonGames: summary.nonGames })}
      </p>
      {#if plan.problems.length}
        <ul class="problems">
          {#each plan.problems as p}<li>{problemText(p)}</li>{/each}
        </ul>
      {/if}

      <div class="row">
        {#each filters as [key, label]}
          <button class:active={filter === key} onclick={() => (filter = key)}>{label}</button>
        {/each}
        <input class="grow" type="search" placeholder={t("common.search")} bind:value={query} />
      </div>

      <div class="tablewrap">
        <table>
          <thead>
            <tr><th></th><th>{t("organizer.col.kind")}</th><th>{t("organizer.col.title")}</th><th>{t("organizer.col.version")}</th><th>{t("organizer.col.from")}</th><th>{t("organizer.col.to")}</th><th></th></tr>
          </thead>
          <tbody>
            {#each shown as m (m.from)}
              <tr class:skipped={m.skipped}>
                <td>
                  <input type="checkbox" checked={!m.skipped} disabled={busy}
                    aria-label={t("organizer.include")} onchange={() => toggleSkip(m.from)} />
                </td>
                <td>{kindText(m)}</td>
                <td>
                  {#if editing === m.from}
                    <!-- svelte-ignore a11y_autofocus -->
                    <input bind:value={editValue} autofocus onblur={commitEdit}
                      onkeydown={(e) => { if (e.key === "Enter") commitEdit(); if (e.key === "Escape") editing = null; }} />
                  {:else}
                    {m.title}
                    {#if m.kind.type === "version"}
                      <button class="icon" title={t("organizer.editTitle")} aria-label={t("organizer.editTitle")}
                        disabled={busy} onclick={() => startEdit(m)}>✎</button>
                    {/if}
                  {/if}
                </td>
                <td>{m.version ?? m.label ?? ""}</td>
                <td class="path">{rel(m.from, plan.source)}</td>
                <td class="path">{rel(m.to, plan.target)}</td>
                <td>{#if m.duplicate}<span class="badge">{t("organizer.duplicate")}</span>{/if}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>

      <button class="link" onclick={() => (showNonGames = !showNonGames)}>
        {showNonGames ? "▾" : "▸"} {t("organizer.nonGames", { n: plan.nonGames.length })}
      </button>
      {#if showNonGames}
        <ul class="nongames">
          {#each plan.nonGames as n}<li>{n.isDir ? "📁" : "📄"} {rel(n.path, plan.source)}</li>{/each}
        </ul>
      {/if}

      <div class="row">
        <button onclick={check} disabled={busy}>{t("organizer.check")}</button>
        <button class="primary" onclick={() => (confirm = "execute")} disabled={!canExecute}>{t("organizer.execute")}</button>
      </div>
      {#if checkResult}
        {#if checkResult.length === 0}
          <p class="ok">{t("organizer.noProblems")}</p>
        {:else}
          <ul class="problems">
            {#each checkResult as f}<li>{f.description}: {f.error}</li>{/each}
          </ul>
        {/if}
      {/if}
    </section>
  {/if}

  <section>
    <h3>{t("organizer.previousRuns")}</h3>
    {#if runs.length === 0}
      <p class="dim">{t("organizer.noRuns")}</p>
    {:else}
      <ul class="runs">
        {#each runs as r (r.runId)}
          <li>
            <span>{date(r.startedAt)}</span>
            {#if mergeRunLabel(r)}<span class="kind">{mergeRunLabel(r)}</span>{/if}
            <span>{r.corrupt ? t("organizer.corruptLog") : statusText(r.status)}</span>
            <span>{t("organizer.runDone", { done: r.done, total: r.total })}{r.failed ? t("organizer.runFailed", { n: r.failed }) : ""}</span>
            {#if r.merge === "unknown" && r.status === "incomplete"}
              <button onclick={() => abandon(r.runId)} disabled={blocked} title={t("organizer.abandonHint")}>{t("organizer.abandon")}</button>
            {:else if lastRun && r.runId === lastRun.runId}
              <button onclick={() => (confirm = "undo")} disabled={blocked}>{r.status === "undoneWithErrors" ? t("common.retry") : t("common.undo")}</button>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  </section>
</div>

{#if confirm === "execute" && plan && summary}
  <ConfirmDialog
    text={t("organizer.confirmExecute", { folders: counts.folders, archive: counts.archive, inbox: counts.inbox, target: plan.target })}
    confirmLabel={t("organizer.execute")}
    onconfirm={execute}
    oncancel={() => (confirm = null)} />
{/if}
{#if confirm === "undo" && lastRun}
  <ConfirmDialog
    text={t("organizer.undoConfirm")}
    confirmLabel={t("common.undo")}
    onconfirm={() => undo(lastRun.runId)}
    oncancel={() => (confirm = null)} />
{/if}

<style>
  .page { padding: 20px 32px; display: flex; flex-direction: column; gap: 10px; }
  h2, h3, p { margin: 0; }
  .intro, .dim { color: var(--text-dim); }
  .row { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  .grow { flex: 1; min-width: 180px; }
  .primary { background: linear-gradient(to right, var(--play-from), var(--play-to)); color: #fff; }
  .active { background: var(--accent); color: #0e1218; }
  .progress { display: flex; gap: 10px; align-items: center; }
  .progress progress { width: 260px; }
  .problems, .problem { color: #fff; background: var(--danger); padding: 8px 8px 8px 28px; border-radius: 3px; margin: 0; }
  .problem { padding-left: 8px; }
  .warnings { color: var(--warn); }
  .stranded { margin: 0; padding-left: 20px; color: var(--text-dim); overflow-wrap: anywhere; }
  .ok { color: var(--accent); }
  .summary { color: var(--accent); }
  section { display: flex; flex-direction: column; gap: 8px; }
  .tablewrap { max-height: 420px; overflow: auto; border: 1px solid #0e1218; }
  table { width: 100%; border-collapse: collapse; font-size: 13px; }
  th { position: sticky; top: 0; background: #171a21; text-align: left; padding: 6px; }
  td { padding: 4px 6px; border-top: 1px solid #0e1218; vertical-align: middle; }
  tr.skipped { opacity: 0.5; }
  .path { overflow-wrap: anywhere; color: var(--text-dim); }
  .badge { background: var(--warn); color: #1a1a1a; padding: 1px 6px; border-radius: 3px; white-space: nowrap; }
  .icon { background: transparent; padding: 0 4px; }
  .link { background: transparent; align-self: flex-start; padding: 2px 0; }
  .nongames { margin: 0; padding-left: 20px; list-style: none; color: var(--text-dim); max-height: 200px; overflow: auto; }
  .runs { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 4px; }
  .runs li { display: flex; gap: 16px; align-items: center; }
</style>
