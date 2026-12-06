<script lang="ts">
  import { onMount } from "svelte";
  import * as api from "$lib/api";
  import type { RepairPlan } from "$lib/api";
  import { baseName, canRunRepair, groupMoves, versionSourceText } from "$lib/repair";
  import { t } from "$lib/i18n/index.svelte";

  let {
    gameId,
    title,
    readOnly = false,
    onclose,
    ondone,
    onerror,
  }: {
    gameId: number;
    title: string;
    readOnly?: boolean;
    onclose: () => void;
    /** After execution (also when partially successful): the report, so the caller can refresh. */
    ondone: (report: api.ExecReport) => void;
    onerror: (e: unknown) => void;
  } = $props();

  let plan = $state<RepairPlan | null>(null);
  let name = $state("");
  let busy = $state(false);
  let loading = $state(true);
  // Only the newest proposal counts (fast typing).
  let seq = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  async function load(typed: string | null) {
    const mine = ++seq;
    loading = true;
    try {
      const p = await api.repairPlan(gameId, typed);
      if (mine !== seq) return;
      plan = p;
      if (typed === null) name = p.versionName;
    } catch (e) {
      if (mine === seq) onerror(e);
    } finally {
      if (mine === seq) loading = false;
    }
  }

  onMount(() => { load(null); return () => { clearTimeout(timer); seq++; }; });

  function edited() {
    clearTimeout(timer);
    loading = true;
    timer = setTimeout(() => load(name.trim() === "" ? null : name.trim()), 300);
  }

  const groups = $derived(plan ? groupMoves(plan) : null);
  const canRun = $derived(canRunRepair(plan, busy || loading, readOnly));

  async function run() {
    if (!plan || !canRun) return;
    busy = true;
    try {
      ondone(await api.repairExecute(gameId, plan.versionName));
    } catch (e) {
      onerror(e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="backdrop" role="presentation" onclick={() => !busy && onclose()}>
  <div class="dialog" role="dialog" aria-modal="true" aria-label={t("repair.title")} tabindex="-1"
    onclick={(e) => e.stopPropagation()} onkeydown={(e) => e.key === "Escape" && !busy && onclose()}>
    <h3>{t("repair.title")}</h3>
    <p class="intro">{t("repair.intro", { title })}</p>

    <label for="repair-version">{t("repair.versionName")}</label>
    <!-- svelte-ignore a11y_autofocus -->
    <input id="repair-version" type="text" bind:value={name} oninput={edited} disabled={busy} autofocus
      onkeydown={(e) => e.key === "Enter" && canRun && run()} />
    {#if plan}<p class="hint">{versionSourceText(plan.versionSource)}</p>{/if}

    {#if plan?.problems.length}
      <ul class="problems">
        {#each plan.problems as p (p)}<li>{p}</li>{/each}
      </ul>
    {/if}

    {#if plan?.warnings?.length}
      <ul class="problems">
        {#each plan.warnings as w (w)}<li>{w}</li>{/each}
      </ul>
    {/if}

    {#if plan && groups}
      <div class="lists">
        <section>
          <h4>{t("repair.toVersion", { folder: plan.versionName, n: groups.game.length })}</h4>
          <ul>
            {#each groups.game as m (m.from)}<li title={m.from}>{m.isDir ? "📁 " : ""}{m.name}</li>{/each}
          </ul>
          {#if groups.game.length === 0}<p class="hint">{t("repair.nothing")}</p>{/if}
        </section>
        {#if groups.attachments.length}
          <section>
            <h4>{t("repair.toAttachments", { n: groups.attachments.length })}</h4>
            {#if plan.renameLegacyAttachments}<p class="hint">{t("repair.renameLegacy")}</p>{/if}
            <ul>
              {#each groups.attachments as m (m.from)}
                <li title={m.to}>{m.name}{#if baseName(m.to) !== m.name} → {baseName(m.to)}{/if}</li>
              {/each}
            </ul>
          </section>
        {/if}
      </div>
      <p class="hint">{t("repair.stays")}</p>
    {/if}

    <div class="actions">
      <button onclick={onclose} disabled={busy}>{t("common.cancel")}</button>
      <button class="ok" disabled={!canRun} onclick={run}>{busy ? t("repair.running") : t("repair.run")}</button>
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.6); display: grid; place-items: center; z-index: 60; }
  .dialog { background: var(--bg-2); border: 1px solid #3a4f66; border-radius: 4px; padding: 20px; width: min(560px, 92vw);
    max-height: 88vh; display: flex; flex-direction: column; }
  h3 { margin: 0 0 8px; }
  h4 { margin: 12px 0 4px; font-size: 13px; }
  .intro { margin: 0 0 12px; color: var(--text-dim); font-size: 13px; }
  label { font-size: 12px; color: var(--text-dim); text-transform: uppercase; }
  input { width: 100%; margin-top: 4px; }
  .hint { color: var(--text-dim); font-size: 12px; margin: 6px 0; }
  .problems { margin: 8px 0; padding: 8px 12px 8px 28px; background: var(--warn); color: #1a1a1a; border-radius: 3px; font-size: 13px; }
  .lists { overflow: auto; min-height: 0; }
  .lists ul { margin: 0; padding-left: 20px; font-size: 12px; columns: 2; column-gap: 24px; }
  .lists li { overflow-wrap: anywhere; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; margin-top: 16px; }
  .ok { background: var(--play-to); color: #fff; }
</style>
