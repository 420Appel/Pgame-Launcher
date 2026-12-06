import { locale, t, tn, type Key } from "./i18n/index.svelte";
import type { ActionKind, ArchiveEntry, AttentionReason, FolderImportReport, GameSummary, HeldGroup, JobState, JobView } from "./api";

export const stateLabel = (s: JobState): string => t(`import.state.${s}` as Key);

export const actionLabel = (k: ActionKind): string => t(`import.action.${k}` as Key);

/** Number format of the current language, base 1024, 1 decimal from MB. */
export function formatBytes(n: number): string {
  if (!(n > 0)) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let i = 0;
  let v = n;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  if (i < 2) return `${Math.round(v)} ${units[i]}`;
  return `${v.toLocaleString(locale(), { minimumFractionDigits: 1, maximumFractionDigits: 1 })} ${units[i]}`;
}

export function attentionText(r: AttentionReason): string {
  switch (r.type) {
    case "noSpace": return t("attention.noSpace", { needed: formatBytes(r.needed), free: formatBytes(r.free) });
    case "passwordRequired": return t("attention.passwordRequired");
    case "wrongPassword": return t("attention.wrongPassword");
    case "corrupt": return t("attention.corrupt", { detail: r.detail });
    case "missingVolume": return t("attention.missingVolume", { detail: r.detail });
    case "notAnArchive": return t("attention.notAnArchive");
    case "notAGame": return t("attention.notAGame", { detail: r.detail, extracted: r.extracted ? t("attention.alreadyExtracted") : "" });
    case "unclear": return t("attention.unclear", { items: r.items.join(", ") });
    case "ambiguousGame": return t("attention.ambiguousGame", { candidates: r.candidates.join(", ") });
    case "sameVersion": return t("attention.sameVersion", { folder: r.folder, game: r.game });
    case "unknownVersion": return t("attention.unknownVersion", { game: r.game });
    case "corruptManifest": return t("attention.corruptManifest", { game: r.game });
    case "sourceChanged": return t("attention.sourceChanged");
    case "placeFailed": return t("attention.placeFailed", { detail: r.detail });
    case "archiveMoveFailed": return t("attention.archiveMoveFailed", { detail: r.detail });
    case "sevenZip": return t("attention.sevenZip", { detail: r.detail });
    case "failed": return t("attention.failed", { detail: r.detail });
  }
}

/** Line for groups in the inbox that are not ready yet; `null` if nothing is waiting. */
export function heldText(held: HeldGroup[]): string | null {
  if (!held.length) return null;
  const why = (h: HeldGroup) => (h.reason === "downloading" ? t("held.downloading") : t("held.missing"));
  return t("held.line", { list: held.map((h) => `${h.name} (${why(h)})`).join(", ") });
}

/** Message after "Import folder" or dragging: "N archives queued, M were already in, K incomplete". */
export function folderReportText(r: FolderImportReport): string {
  if (r.isInbox) return t("folderReport.isInbox");
  const k = r.incomplete.length;
  if (r.queued <= 0 && r.already <= 0 && k === 0) return t("folderReport.none");
  const parts = [tn("folderReport.queued", r.queued)];
  if (r.already > 0) parts.push(tn("folderReport.already", r.already));
  if (k > 0) parts.push(t("folderReport.incomplete", { n: k }));
  let text = parts.join(", ");
  if (r.importDisabled && r.queued > 0) text += ` ${t("folderReport.disabledNote")}`;
  return text;
}

/** Names of incomplete and skipped sets, or null if everything was complete and usable. */
export function incompleteText(r: FolderImportReport): string | null {
  const parts: string[] = [];
  if (r.incomplete.length) parts.push(t("folderReport.incompleteList", { list: r.incomplete.join(", ") }));
  if (r.skipped.length) parts.push(t("folderReport.skippedList", { list: r.skipped.join(", ") }));
  return parts.length ? parts.join(". ") : null;
}

/** What should happen after dropping files or folders: a message and whether we go to the import page. */
export function dropOutcome(r: FolderImportReport): { toast: string; navigate: boolean } {
  return { toast: folderReportText(r), navigate: r.queued > 0 };
}

const ACTIVE: JobState[] = ["checking", "extracting", "placing"];

export function sortJobs(jobs: JobView[]): {
  active: JobView | null; waiting: JobView[]; attention: JobView[]; finished: JobView[]; skipped: JobView[];
} {
  const by = (s: JobState) => jobs.filter((j) => j.state === s);
  const byAdded = (a: JobView, b: JobView) => a.addedAt - b.addedAt;
  const newest = (a: JobView, b: JobView) => b.updatedAt - a.updatedAt;
  return {
    active: jobs.filter((j) => ACTIVE.includes(j.state)).sort(byAdded)[0] ?? null,
    waiting: by("waiting").sort(byAdded),
    attention: by("attention").sort(byAdded),
    finished: by("done").sort(newest),
    skipped: by("skipped").sort(newest),
  };
}

export function archiveAgeText(e: ArchiveEntry, autoOn: boolean): string {
  if (!autoOn) return t("archiveAge.keep");
  if (e.keepUntil) return t("archiveAge.keepUntil", { date: e.keepUntil });
  if (e.link.type === "notFound") return t("archiveAge.notFound");
  if (!e.link.complete) return t("archiveAge.incomplete", { reason: e.link.reason ?? t("archiveAge.incompleteDefault") });
  if (e.daysLeft === 0) return t("archiveAge.nextCleanup");
  if (e.daysLeft !== null) return tn("archiveAge.daysLeft", e.daysLeft);
  return t("archiveAge.keep");
}

export function fileName(path: string): string {
  const i = Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/"));
  return i < 0 ? path : path.slice(i + 1);
}

/** Name of the game folder (parent of the first version folder), as the backend expects it for `linkToGame`. */
export function gameFolderName(g: GameSummary): string {
  const p = (g.versions[0]?.path ?? "").replace(/[\\/]+$/, "");
  const parent = p.slice(0, Math.max(p.lastIndexOf("\\"), p.lastIndexOf("/")));
  return fileName(parent) || g.title;
}

/** Guess a game title from an archive name: without extension/part number and version suffix. */
export function titleFromArchive(path: string): string {
  let n = fileName(path).replace(/\.(7z|zip|rar|tar|gz)(\.\d+)?$/i, "").replace(/\.part\d+$/i, "").replace(/\.\d{3}$/, "");
  n = n.replace(/[-_ ]v?\d+(\.\d+)+.*$/i, "").replace(/[_]+/g, " ").trim();
  return n || fileName(path);
}

/** A password from the password textarea: one per line, without empty lines and duplicates. */
export function parsePasswordLines(text: string): string[] {
  const out: string[] = [];
  for (const line of text.split(/\r?\n/)) {
    const p = line.trim();
    if (p && !out.includes(p)) out.push(p);
  }
  return out;
}

/** Chip text for a known password: `kimochi.info (kimochi)`; custom passwords without a site. */
export const knownPasswordLabel = (k: { password: string; site: string | null }): string =>
  k.site ? `${k.password} (${k.site})` : k.password;
