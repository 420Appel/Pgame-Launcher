import type { DropKind, MergeItem, MergeOverride, MergeOverrides, MergePlan, PlanProblem } from "./api";
import { t } from "./i18n/index.svelte";
import { problemText } from "./organizer";

/** What the user changed in the table, per source folder. */
export type MergeEdits = Record<string, MergeOverride>;

export interface MergeSummary {
  newGames: number; newVersions: number; alreadyPresent: number; ambiguous: number; notGames: number;
  /** Rows that are actually executed (included and executable). */
  runnable: number; copy: boolean;
}

/** Is this row executable? An ambiguous row only after a game has been chosen. */
export function isRunnable(item: MergeItem, edit?: MergeOverride): boolean {
  const included = edit?.include ?? item.include;
  if (!included) return false;
  switch (item.kind.type) {
    case "newGame":
    case "newVersion":
      return true;
    case "ambiguous":
      return !!edit?.gameFolder;
    default:
      return false;
  }
}

export function summarizeMerge(plan: MergePlan, edits: MergeEdits = {}): MergeSummary {
  const s: MergeSummary = { newGames: 0, newVersions: 0, alreadyPresent: 0, ambiguous: 0, notGames: 0, runnable: 0, copy: plan.copy };
  for (const it of plan.items) {
    switch (it.kind.type) {
      case "newGame": s.newGames++; break;
      case "newVersion": s.newVersions++; break;
      case "alreadyPresent": s.alreadyPresent++; break;
      case "ambiguous": s.ambiguous++; break;
      case "notGame": s.notGames++; break;
    }
    if (isRunnable(it, edits[it.source])) s.runnable++;
  }
  return s;
}

/** Counts for the confirmation: what is actually being added. */
export function runCounts(plan: MergePlan, edits: MergeEdits = {}): { games: number; versions: number } {
  let games = 0, versions = 0;
  for (const it of plan.items) {
    if (!isRunnable(it, edits[it.source])) continue;
    if (it.kind.type === "newGame") games++;
    else versions++; // new version, or ambiguous with a chosen game
  }
  return { games, versions };
}

export function canRunMerge(plan: MergePlan | null, edits: MergeEdits, blocked: boolean): boolean {
  return !!plan && !blocked && plan.problems.length === 0 && summarizeMerge(plan, edits).runnable > 0;
}

/** Only forward real deviations; empty titles and empty choices are dropped. */
export function buildOverrides(edits: MergeEdits): MergeOverrides {
  const out: MergeOverrides["items"] = {};
  for (const [source, e] of Object.entries(edits)) {
    const o: MergeOverride = {};
    const title = e.title?.trim();
    if (title) o.title = title;
    if (e.gameFolder) o.gameFolder = e.gameFolder;
    if (e.include !== undefined) o.include = e.include;
    if (Object.keys(o).length) out[source] = o;
  }
  return { items: out };
}

/** New edit set with a changed field for one source folder. */
export function withEdit(edits: MergeEdits, source: string, patch: MergeOverride): MergeEdits {
  return { ...edits, [source]: { ...edits[source], ...patch } };
}

export function mergeKindText(kind: MergeItem["kind"]): string {
  switch (kind.type) {
    case "newGame": return t("merge.kind.newGame");
    case "newVersion": return t("merge.kind.newVersion");
    case "alreadyPresent": return t("merge.kind.alreadyPresent");
    case "ambiguous": return t("merge.kind.ambiguous");
    case "notGame": return t("merge.kind.notGame");
  }
}

export function mergeProblemText(p: PlanProblem): string {
  const known = problemText(p);
  return known ?? t("merge.problem.other", { detail: "detail" in p ? String(p.detail) : p.type });
}

export function mergeSummaryText(s: MergeSummary): string {
  return t("merge.summaryLine", {
    games: s.newGames, versions: s.newVersions, present: s.alreadyPresent, nonGames: s.notGames,
    mode: s.copy ? t("merge.mode.copy") : t("merge.mode.move"),
  });
}

/**
 * A dragged folder with extracted games opens the merge proposal (and puts nothing in the import):
 * only paths that do not look like a file, for which the backend found game roots.
 */
export function shouldOpenMerge(paths: string[], kind: DropKind | undefined, looksLikeFile: (p: string) => boolean): boolean {
  return paths.length > 0 && paths.every((p) => !looksLikeFile(p)) && kind === "unpackedGames";
}
