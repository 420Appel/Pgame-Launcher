<script lang="ts">
  import { onMount } from "svelte";
  import * as api from "$lib/api";
  import type { ExecReport, Progress, RenamePlan } from "$lib/api";
  import { canRunRename, includedCount, selectedRequests } from "$lib/rename";
  import { t } from "$lib/i18n/index.svelte";

  let {
    gameIds = null,
    allRj = false,
    readOnly = false,
    onclose,
    ondone,
    onerror,
  }: {
    /** One or more games; `null` with `allRj` = all games with an RJ placeholder as folder name. */
    gameIds?: number[] | null;
    allRj?: boolean;
    readOnly?: boolean;
    onclose: () => void;
    /** After execution (also when partially successful): the report, so the caller can refresh. */
    ondone: (report: ExecReport, folders: number) => void;
    onerror: (e: unknown) => void;
  } = $props();

  let plan = $state<RenamePlan | null>(null);
  let included = $state<Record<number, boolean>>({});
  let loading = $state(true);
  let busy = $state(false);
  let progress = $state<Progress | null>(null);
  let report = $state<ExecReport | null>(null);

  /** The first proposal: the list of rows. `plan` is always the proposal for the checked rows only. */
  let base = $state<RenamePlan | null>(null);
  let seq = 0;

  onMount(async () => {
    try {
      base = plan = await api.renamePlan(gameIds, allRj);
    } catch (e) {
      onerror(e);
      onclose();
    } finally {
      loading = false;
    }
  });

  /** Plans again for the checked rows, so " (2)" suffixes match what is executed. */
  async function replan() {
    if (!base) return;
    const mine = ++seq;
    const ids = base.items.filter((i) => included[i.gameId] !== false).map((i) => i.gameId);
    loading = true;
    try {
      const p = ids.length ? await api.renamePlan(ids, false) : { items: [], skipped: [], problems: base.problems };
      if (mine === seq) plan = p;
    } catch (e) {
      if (mine === seq) onerror(e);
    } finally {
      if (mine === seq) loading = false;
    }
  }
  function toggle(id: number, on: boolean) {
    included[id] = on;
    void replan();
  }
  const targetOf = (id: number, fallback: string) => plan?.items.find((i) => i.gameId === id)?.to ?? fallback;
  const skippedAll = $derived([
    ...(plan?.skipped ?? []),
    ...(base?.skipped ?? []).filter((s) => !plan?.skipped.some((x) => x.gameId === s.gameId)),
  ]);

  const canRun = $derived(canRunRename(plan, {}, busy || loading, readOnly));
  const count = $derived(includedCount(plan, {}));

  async function run() {
    if (!plan || !canRun) return;
    busy = true;
    progress = null;
    let unlisten: (() => void) | null = null;
    try {
      unlisten = await api.onOrganizerProgress((p) => (progress = p));
      report = await api.renameExecute(selectedRequests(plan, {}));
      ondone(report, count);
    } catch (e) {
      onerror(e);
      // After an error (e.g. outdated proposal) refresh the proposal.
      void replan();
    } finally {
      unlisten?.();
      busy = false;
    }
  }
</script>

<div class="backdrop" role="presentation" onclick={() => !busy && onclose()}>
  <div class="dialog" role="dialog" aria-modal="true" aria-label={t("rename.title")} tabindex="-1"
    onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && !busy && onclose()}>
    <h3>{t("rename.title")}</h3>

    {#if report}
      <p>{report.failed.length ? t("rename.failed", { n: report.failed.length }) : t("rename.done", { n: Math.max(0, count - report.failed.length) })}</p>
      {#each report.warnings as w (w)}<p class="hint">{w}</p>{/each}
      <div class="actions"><button class="ok" onclick={onclose}>{t("common.close")}</button></div>
    {:else}
      <p class="intro">{t("rename.intro")}</p>
      {#if loading}<p class="hint">{t("rename.loading")}</p>{/if}

      {#if plan?.problems.length}
        <ul class="problems">{#each plan.problems as p (p)}<li>{p}</li>{/each}</ul>
      {/if}

      {#if base && plan}
        {#if base.items.length === 0}<p class="hint">{t("rename.empty")}</p>{/if}
        <ul class="rows">
          {#each base.items as i (i.gameId)}
            <li>
              <label>
                <input type="checkbox" checked={included[i.gameId] !== false} disabled={busy}
                  onchange={(e) => toggle(i.gameId, e.currentTarget.checked)} />
                <span class="from">{i.from}</span> <span class="arrow">→</span> <span class="to">{targetOf(i.gameId, i.to)}</span>
              </label>
            </li>
          {/each}
        </ul>
        {#if skippedAll.length}
          <details>
            <summary>{t("rename.skipped", { n: skippedAll.length })}</summary>
            <ul class="skipped">
              {#each skippedAll as s (s.gameId)}<li><span class="from">{s.from || s.title}</span>: {s.reason}</li>{/each}
            </ul>
          </details>
        {/if}
      {/if}

      {#if busy && progress}<p class="hint">{t("rename.running")} {progress.done}/{progress.total}</p>{/if}

      <div class="actions">
        <button onclick={onclose} disabled={busy}>{t("common.cancel")}</button>
        <button class="ok" disabled={!canRun} onclick={run}>{busy ? t("rename.running") : t("rename.run", { n: count })}</button>
      </div>
    {/if}
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.6); display: grid; place-items: center; z-index: 60; }
  .dialog { background: var(--bg-2); border: 1px solid #3a4f66; border-radius: 4px; padding: 20px; width: min(720px, 94vw);
    max-height: 88vh; display: flex; flex-direction: column; }
  h3 { margin: 0 0 8px; }
  .intro { margin: 0 0 12px; color: var(--text-dim); font-size: 13px; }
  .hint { color: var(--text-dim); font-size: 12px; margin: 6px 0; }
  .problems { margin: 8px 0; padding: 8px 12px 8px 28px; background: var(--warn); color: #1a1a1a; border-radius: 3px; font-size: 13px; }
  .rows, .skipped { list-style: none; margin: 0; padding: 0; overflow: auto; min-height: 0; font-size: 13px; }
  .rows li { padding: 2px 0; }
  .rows label { display: flex; gap: 8px; align-items: baseline; }
  .from { color: var(--text-dim); overflow-wrap: anywhere; }
  .to { overflow-wrap: anywhere; }
  .skipped { margin-top: 4px; color: var(--text-dim); font-size: 12px; }
  details { margin-top: 10px; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 16px; }
  .ok { background: var(--play-to); color: #fff; }
</style>
