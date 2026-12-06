<script lang="ts">
  import { onMount } from "svelte";
  import * as api from "$lib/api";
  import type { ExecReport, FailedAction, GameSummary, MergeItem, MergePlan, Progress } from "$lib/api";
  import { gameFolderName } from "$lib/importer";
  import {
    buildOverrides, canRunMerge, mergeKindText, mergeProblemText, mergeSummaryText, runCounts, summarizeMerge, withEdit,
    isRunnable, type MergeEdits,
  } from "$lib/merge";
  import { locale, t } from "$lib/i18n/index.svelte";
  import ConfirmDialog from "./ConfirmDialog.svelte";

  let {
    source,
    games,
    readOnly = false,
    onerror,
    onclose,
    onopenorganizer,
    onrefresh,
    ontoast,
  }: {
    source: string;
    games: GameSummary[];
    readOnly?: boolean;
    onerror: (e: unknown) => void;
    onclose: () => void;
    onopenorganizer?: () => void;
    onrefresh?: () => Promise<unknown> | void;
    ontoast?: (text: string) => void;
  } = $props();

  let plan = $state<MergePlan | null>(null);
  let edits = $state<MergeEdits>({});
  let busy = $state(false);
  let editing = $state<string | null>(null);
  let editValue = $state("");
  let checkResult = $state<FailedAction[] | null>(null);
  let progress = $state<Progress | null>(null);
  let result = $state<ExecReport | null>(null);
  let confirm = $state(false);
  let stopping = $state(false);

  const summary = $derived(plan ? summarizeMerge(plan, edits) : null);
  const blocked = $derived(busy || readOnly);
  const canRun = $derived(canRunMerge(plan, edits, blocked));
  const sortedGames = $derived(games.slice().sort((a, b) => a.title.localeCompare(b.title, locale())));

  function rel(path: string | null, base: string): string {
    if (!path) return "";
    return path.toLowerCase().startsWith(base.toLowerCase()) ? path.slice(base.length).replace(/^[\\/]+/, "") : path;
  }
  async function guarded<T>(fn: () => Promise<T>): Promise<T | undefined> {
    busy = true;
    try {
      return await fn();
    } catch (e) {
      onerror(e);
      return undefined;
    } finally {
      busy = false;
    }
  }

  async function makePlan() {
    checkResult = null;
    const p = await guarded(() => api.mergePlan(source, buildOverrides(edits)));
    if (p) plan = p;
  }
  onMount(makePlan);

  function edit(item: MergeItem, patch: api.MergeOverride) {
    edits = withEdit(edits, item.source, patch);
    void makePlan();
  }
  function startEdit(m: MergeItem) {
    editing = m.source;
    editValue = m.title;
  }
  function commitEdit() {
    const from = editing;
    editing = null;
    if (from === null || !plan) return;
    const item = plan.items.find((i) => i.source === from);
    const value = editValue.trim();
    if (item && value && value !== item.title) edit(item, { title: value });
  }
  /** For a new version or ambiguous row there is a choice; otherwise a fixed text. */
  const needsGameChoice = (m: MergeItem) => m.kind.type === "newVersion" || m.kind.type === "ambiguous";
  function gameOptions(m: MergeItem): { value: string; label: string }[] {
    if (m.kind.type === "ambiguous") return m.kind.candidates.map((c) => ({ value: c, label: c }));
    return sortedGames.map((g) => ({ value: gameFolderName(g), label: g.title }));
  }
  function chosenGame(m: MergeItem): string {
    return edits[m.source]?.gameFolder ?? (m.kind.type === "newVersion" ? m.kind.gameFolder : "");
  }

  async function check() {
    if (!plan) return;
    const id = plan.id;
    const r = await guarded(() => api.mergeCheck(id));
    if (r) checkResult = r;
  }

  async function stop() {
    stopping = true;
    try {
      await api.mergeCancel();
    } catch (e) {
      onerror(e);
    }
  }

  async function execute() {
    confirm = false;
    stopping = false;
    if (!plan) return;
    const id = plan.id;
    progress = null;
    let unlisten: (() => void) | null = null;
    try {
      unlisten = await api.onOrganizerProgress((p) => (progress = p));
    } catch (e) {
      onerror(e); // progress not available; execution continues
    }
    try {
      const r = await guarded(() => api.mergeExecute(id));
      if (r) {
        result = r;
        plan = null;
        ontoast?.(t("merge.resultLine", { done: r.done, failed: r.failed.length }));
      }
    } finally {
      unlisten?.();
      progress = null;
    }
    await onrefresh?.();
  }
</script>

<section class="merge">
  <div class="head">
    <h3>{t("merge.title")}</h3>
    <span class="spacer"></span>
    <button onclick={onclose} disabled={busy}>{t("common.close")}</button>
  </div>
  <p class="dim path">{source}</p>
  {#if readOnly}<p class="problem">{t("merge.readOnly")}</p>{/if}

  {#if progress}
    <div class="progress">
      <progress value={progress.done} max={Math.max(progress.total, 1)}></progress>
      <span>{progress.done} / {progress.total} — {progress.current}</span>
      <button onclick={stop} disabled={stopping}>{stopping ? t("merge.stopping") : t("merge.stop")}</button>
    </div>
  {:else if busy}
    <div class="progress"><span>{t("merge.busy")}</span></div>
  {/if}

  {#if result}
    <div class="result">
      <h4>{t("merge.result")}</h4>
      <p>{t("merge.resultLine", { done: result.done, failed: result.failed.length })}</p>
      {#if result.failed.length}
        <ul class="problems">{#each result.failed as f}<li>{f.description}: {f.error}</li>{/each}</ul>
      {/if}
      {#if result.warnings.length}
        <ul class="warnings">{#each result.warnings as w}<li>{w}</li>{/each}</ul>
      {/if}
      <p class="dim">{t("merge.undoHint")}</p>
      {#if onopenorganizer}
        <div><button class="link" onclick={onopenorganizer}>{t("merge.openRuns")}</button></div>
      {/if}
    </div>
  {/if}

  {#if plan && summary}
    <p class="summary">{mergeSummaryText(summary)}</p>
    {#if plan.skippedLinks.length > 0}
      <p class="summary" title={plan.skippedLinks.join(", ")}>{t("merge.skippedLinks", { n: plan.skippedLinks.length })}</p>
    {/if}
    <p class="dim">{summary.copy ? t("merge.copyHint") : t("merge.moveHint")}</p>
    {#if plan.problems.length}
      <ul class="problems">{#each plan.problems as p}<li>{mergeProblemText(p)}</li>{/each}</ul>
    {/if}
    {#if summary.ambiguous > 0}
      <p class="warn">{t("merge.ambiguousNote", { n: summary.ambiguous })}</p>
    {/if}

    <div class="tablewrap">
      <table>
        <thead>
          <tr>
            <th></th><th>{t("merge.col.title")}</th><th>{t("merge.col.version")}</th><th>{t("merge.col.kind")}</th>
            <th>{t("merge.col.game")}</th><th>{t("merge.col.target")}</th>
          </tr>
        </thead>
        <tbody>
          {#each plan.items as m (m.source)}
            {@const runnable = isRunnable(m, edits[m.source])}
            <tr class:skipped={!runnable}>
              <td>
                <input type="checkbox" checked={edits[m.source]?.include ?? m.include}
                  disabled={blocked || m.kind.type === "notGame" || m.kind.type === "alreadyPresent"}
                  aria-label={t("merge.include")}
                  onchange={(e) => edit(m, { include: e.currentTarget.checked })} />
              </td>
              <td>
                {#if editing === m.source}
                  <!-- svelte-ignore a11y_autofocus -->
                  <input bind:value={editValue} autofocus onblur={commitEdit}
                    onkeydown={(e) => { if (e.key === "Enter") commitEdit(); if (e.key === "Escape") editing = null; }} />
                {:else}
                  {m.title}
                  {#if m.kind.type !== "notGame"}
                    <button class="icon" title={t("merge.editTitle")} aria-label={t("merge.editTitle")}
                      disabled={blocked} onclick={() => startEdit(m)}>✎</button>
                  {/if}
                {/if}
              </td>
              <td>{m.version ?? ""}</td>
              <td>{mergeKindText(m.kind)}</td>
              <td>
                {#if needsGameChoice(m)}
                  <select value={chosenGame(m)} disabled={blocked} aria-label={t("merge.col.game")}
                    onchange={(e) => edit(m, { gameFolder: e.currentTarget.value })}>
                    <option value="" disabled>{t("merge.pickGame")}</option>
                    {#each gameOptions(m) as o}<option value={o.value}>{o.label}</option>{/each}
                  </select>
                {:else if m.kind.type === "alreadyPresent"}
                  {m.kind.gameFolder}
                {/if}
              </td>
              <td class="path dim">{rel(m.target, plan.target)}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>

    <div class="row">
      <button onclick={check} disabled={busy}>{t("merge.check")}</button>
      <button class="primary" onclick={() => (confirm = true)} disabled={!canRun}>{t("merge.execute")}</button>
    </div>
    {#if checkResult}
      {#if checkResult.length === 0}
        <p class="ok">{t("merge.noProblems")}</p>
      {:else}
        <ul class="problems">{#each checkResult as f}<li>{f.description}: {f.error}</li>{/each}</ul>
      {/if}
    {/if}
  {/if}
</section>

{#if confirm && plan && summary}
  {@const c = runCounts(plan, edits)}
  <ConfirmDialog
    text={t(summary.copy ? "merge.confirmCopy" : "merge.confirmMove", { games: c.games, versions: c.versions, target: plan.target })}
    confirmLabel={t("merge.execute")}
    onconfirm={execute}
    oncancel={() => (confirm = false)} />
{/if}

<style>
  .merge { display: flex; flex-direction: column; gap: 8px; background: #101822; border: 1px solid var(--accent); border-radius: 4px; padding: 10px 14px; }
  .head, .row { display: flex; gap: 8px; align-items: center; flex-wrap: wrap; }
  .spacer { flex: 1; }
  h3, h4, p { margin: 0; }
  .dim { color: var(--text-dim); font-size: 13px; }
  .path { overflow-wrap: anywhere; }
  .summary { color: var(--accent); }
  .warn, .warnings { color: var(--warn); }
  .ok { color: var(--accent); }
  .primary { background: linear-gradient(to right, var(--play-from), var(--play-to)); color: #fff; }
  .progress { display: flex; gap: 10px; align-items: center; }
  .progress progress { width: 260px; }
  .problems, .problem { color: #fff; background: var(--danger); padding: 8px 8px 8px 28px; border-radius: 3px; margin: 0; }
  .problem { padding-left: 8px; }
  .tablewrap { max-height: 420px; overflow: auto; border: 1px solid #0e1218; }
  table { width: 100%; border-collapse: collapse; font-size: 13px; }
  th { position: sticky; top: 0; background: #171a21; text-align: left; padding: 6px; }
  td { padding: 4px 6px; border-top: 1px solid #0e1218; vertical-align: middle; }
  tr.skipped { opacity: 0.55; }
  .icon { background: transparent; padding: 0 4px; }
  .link { background: transparent; padding: 2px 0; }
</style>
