<script lang="ts">
  import * as api from "$lib/api";
  import type { ArchiveEntry, CleanReport } from "$lib/api";
  import { archiveAgeText, fileName, formatBytes } from "$lib/importer";
  import { t, tn } from "$lib/i18n/index.svelte";
  import ConfirmDialog from "./ConfirmDialog.svelte";

  let {
    autoOn,
    readOnly = false,
    refreshKey = 0,
    onerror,
  }: { autoOn: boolean; readOnly?: boolean; refreshKey?: number; onerror: (e: unknown) => void } = $props();

  let entries = $state<ArchiveEntry[]>([]);
  let report = $state<CleanReport | null>(null);
  let working = $state(false);
  /** Which confirmation is running: first "permanent", then possibly "force" with a reason. */
  let confirm = $state<null | { entry: ArchiveEntry; step: "delete" | "force"; reason: string }>(null);

  const total = $derived(entries.reduce((s, e) => s + e.sizeBytes, 0));

  async function load() {
    try {
      entries = await api.archiveList();
    } catch (e) {
      onerror(e);
    }
  }
  $effect(() => {
    refreshKey;
    load();
  });

  /** Reason why deleting without `force` is not safe, or null if it is safe. */
  function riskReason(e: ArchiveEntry): string | null {
    if (e.replacedVersion) return t("archive.risk.replaced");
    if (e.link.type === "notFound") return t("archive.risk.notFound");
    if (!e.link.complete) return t("archive.risk.incomplete", { reason: e.link.reason ?? t("common.unknownReason") });
    return null;
  }

  function askDelete(e: ArchiveEntry) {
    confirm = { entry: e, step: "delete", reason: riskReason(e) ?? "" };
  }

  async function doDelete(e: ArchiveEntry, force: boolean) {
    confirm = null;
    working = true;
    try {
      report = await api.archiveDelete([e.id], force);
    } catch (err) {
      onerror(err);
    }
    await load();
    working = false;
  }

  function proceed() {
    const c = confirm;
    if (!c) return;
    if (c.step === "delete" && c.reason) confirm = { ...c, step: "force" };
    else doDelete(c.entry, c.step === "force");
  }

  async function keep(e: ArchiveEntry) {
    working = true;
    try {
      await api.archiveKeep(e.id, 30);
    } catch (err) {
      onerror(err);
    }
    await load();
    working = false;
  }

  const name = (e: ArchiveEntry) => (e.parts.length ? fileName(e.parts[0]) : e.id) + (e.parts.length > 1 ? ` (+${e.parts.length - 1})` : "");
</script>

<section>
  <h3>{t("archive.title")} <span class="dim">{tn("archive.count", entries.length, { size: formatBytes(total) })}</span></h3>

  {#if report}
    <div class="report">
      <div>{t("archive.report", { n: report.deleted.length, size: formatBytes(report.freedBytes) })}</div>
      {#each report.kept as [id, why]}<div class="warn">{t("archive.kept", { id, why })}</div>{/each}
      {#each report.errors as [id, err]}<div class="err">{t("archive.error", { id, err })}</div>{/each}
      <button onclick={() => (report = null)}>{t("common.close")}</button>
    </div>
  {/if}

  {#if entries.length === 0}
    <p class="dim">{t("archive.empty")}</p>
  {:else}
    <table>
      <thead><tr><th>{t("archive.col.name")}</th><th>{t("archive.col.processedOn")}</th><th>{t("archive.col.age")}</th><th>{t("archive.col.size")}</th><th>{t("archive.col.version")}</th><th>{t("archive.col.cleanup")}</th><th></th></tr></thead>
      <tbody>
        {#each entries as e (e.id)}
          <tr>
            <td class="name" title={e.parts.join("\n")}>{name(e)}{#if e.replacedVersion} <span class="badge">{t("archive.replaced")}</span>{/if}</td>
            <td>{e.date}</td>
            <td>{t("archive.ageDays", { n: e.ageDays })}</td>
            <td>{formatBytes(e.sizeBytes)}</td>
            <td>
              {#if e.link.type === "version"}
                {e.link.game} · {e.link.folder}
                {#if e.link.complete}<span class="ok" title={t("archive.complete")}>✓</span>{:else}<span class="warn" title={e.link.reason ?? ""}>⚠ {e.link.reason ?? ""}</span>{/if}
              {:else}
                <span class="dim">{t("archive.unlinked")}</span>
              {/if}
            </td>
            <td class="dim">{archiveAgeText(e, autoOn)}</td>
            <td class="btns">
              <button onclick={() => askDelete(e)} disabled={working || readOnly}>{t("archive.deleteNow")}</button>
              <button onclick={() => keep(e)} disabled={working || readOnly}>{t("archive.keepLonger")}</button>
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
</section>

{#if confirm}
  {#if confirm.step === "delete"}
    <ConfirmDialog text={t("archive.confirmDelete")} confirmLabel={t("archive.confirmDeleteLabel")}
      onconfirm={proceed} oncancel={() => (confirm = null)} />
  {:else}
    <ConfirmDialog text={t("archive.forceText", { reason: confirm.reason })} confirmLabel={t("archive.forceLabel")}
      onconfirm={proceed} oncancel={() => (confirm = null)} />
  {/if}
{/if}

<style>
  section { margin-top: 24px; }
  h3 { margin: 0 0 8px; }
  .dim { color: var(--text-dim); font-weight: 400; font-size: 13px; }
  table { width: 100%; border-collapse: collapse; font-size: 13px; }
  th { text-align: left; color: var(--text-dim); font-weight: 500; padding: 4px 8px; }
  td { padding: 6px 8px; border-top: 1px solid #1f2a38; vertical-align: top; }
  .name { overflow-wrap: anywhere; max-width: 260px; }
  .btns { display: flex; gap: 6px; flex-wrap: wrap; }
  .ok { color: var(--accent); }
  .warn { color: var(--warn); }
  .err { color: var(--danger); }
  .badge { background: #2a3544; border-radius: 3px; padding: 0 5px; font-size: 11px; }
  .report { background: #101822; border-radius: 4px; padding: 8px 12px; margin-bottom: 8px; display: flex; flex-direction: column; gap: 4px; align-items: flex-start; }
</style>
