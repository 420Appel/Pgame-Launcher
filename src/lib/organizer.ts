import type { ExecReport, PlannedMove, PlanProblem, ReorgPlan, RunSummary } from "./api";
import { t, tn, type Key } from "./i18n/index.svelte";

/** Run for the "not finished" bar; `canUndo` only if this is also the newest non-undone run. */
export function pickUnfinishedRun(runs: RunSummary[]): { run: RunSummary; canUndo: boolean } | null {
  const newest = (list: RunSummary[]) => list.slice().sort((a, b) => b.startedAt - a.startedAt)[0];
  const run = newest(runs.filter((r) => r.status === "incomplete" || r.status === "undoIncomplete" || r.status === "undoneWithErrors"));
  if (!run) return null;
  const latest = newest(runs.filter((r) => r.status !== "undone"));
  return { run, canUndo: latest?.runId === run.runId };
}

export type MoveFilter = "all" | "versions" | "archive" | "import" | "duplicates" | "skipped";

export function filterMoves(moves: PlannedMove[], filter: MoveFilter, query: string): PlannedMove[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  return moves.filter((m) => {
    if (filter === "versions" && m.kind.type !== "version") return false;
    if (filter === "archive" && m.kind.type !== "archive") return false;
    if (filter === "import" && m.kind.type !== "import") return false;
    if (filter === "duplicates" && !m.duplicate) return false;
    if (filter === "skipped" && !m.skipped) return false;
    const hay = `${m.title}\n${m.from}\n${m.to}`.toLowerCase();
    return words.every((w) => hay.includes(w));
  });
}

export function summarizePlan(plan: ReorgPlan) {
  const titles = new Set<string>();
  let versions = 0, archive = 0, imports = 0, duplicates = 0, skipped = 0;
  for (const m of plan.moves) {
    if (m.kind.type === "version") {
      versions++;
      if (!m.skipped) titles.add(m.title);
    } else if (m.kind.type === "archive") archive++;
    else imports++;
    if (m.duplicate) duplicates++;
    if (m.skipped) skipped++;
  }
  return { versions, games: titles.size, archive, import: imports, duplicates, skipped, nonGames: plan.nonGames.length };
}

/** Folder next to the source named `Pgames`. */
export function suggestTarget(source: string): string {
  const trimmed = source.replace(/[\\/]+$/, "");
  const i = Math.max(trimmed.lastIndexOf("\\"), trimmed.lastIndexOf("/"));
  if (i < 0 && /^[A-Za-z]:$/.test(trimmed)) return `${trimmed}\\Pgames`; // drive root itself
  const parent = i >= 0 ? trimmed.slice(0, i) : "";
  return `${parent}\\Pgames`;
}

/** Label for a merge run ("Add folder"); `null` for a regular reorganization. */
export function mergeRunLabel(r: { merge?: "move" | "copy" | "repair" | "rename" | "unknown" | null }): string | null {
  if (!r.merge) return null;
  return t(`organizer.runKind.merge.${r.merge}` as Key);
}

export function problemText(p: PlanProblem): string {
  switch (p.type) {
    case "sameFolder": return t("organizer.problem.sameFolder");
    case "targetInsideSource": return t("organizer.problem.targetInsideSource");
    case "sourceInsideTarget": return t("organizer.problem.sourceInsideTarget");
    case "differentVolume": return t("organizer.problem.differentVolume");
    case "targetLocked": return t("organizer.problem.targetLocked", { detail: p.detail });
    case "unreadable": return t("organizer.problem.unreadable", { detail: p.detail });
    case "onlyArchives": return t("organizer.problem.onlyArchives");
    case "noGames": return t("organizer.problem.noGames");
    case "unfinishedRun": return t("organizer.problem.unfinishedRun");
  }
}

/** Counts of what the proposal actually moves (without skipped lines). */
export function countMoves(plan: ReorgPlan) {
  let folders = 0, archive = 0, inbox = 0;
  for (const m of plan.moves) {
    if (m.skipped) continue;
    if (m.kind.type === "version") folders++;
    else if (m.kind.type === "archive") archive++;
    else inbox++;
  }
  return { folders, archive, inbox };
}

export interface ResultSummary { games: number; versions: number; archive: number; inbox: number; failed: number }

/** Summary of an execution report in games/versions/archives/inbox instead of individual actions. */
export function summarizeResult(plan: ReorgPlan, report: ExecReport): ResultSummary {
  const failedFrom = new Set(report.failed.map((f) => f.from).filter((f): f is string => !!f));
  const games = new Set<string>();
  const out: ResultSummary = { games: 0, versions: 0, archive: 0, inbox: 0, failed: 0 };
  const moveFroms = new Set(plan.moves.filter((m) => !m.skipped).map((m) => m.from));
  // Failed MkDir/WriteManifest actions belong to no move but did fail.
  out.failed += report.failed.filter((f) => !f.from || !moveFroms.has(f.from)).length;
  for (const m of plan.moves) {
    if (m.skipped) continue;
    if (failedFrom.has(m.from)) {
      out.failed++;
      continue;
    }
    if (m.kind.type === "version") {
      out.versions++;
      games.add(m.title);
    } else if (m.kind.type === "archive") out.archive++;
    else out.inbox++;
  }
  out.games = games.size;
  return out;
}

export function summaryText(s: ResultSummary): string {
  const parts = [
    tn("organizer.summary.moved", s.versions, { games: s.games }),
    tn("organizer.summary.archive", s.archive),
    t("organizer.summary.inbox", { n: s.inbox }),
  ];
  parts.push(s.failed ? t("organizer.summary.failed", { n: s.failed }) : t("organizer.summary.noneFailed"));
  return parts.join(" · ");
}

/** Source folders/files that remained in the source after a partially failed execution. */
export function strandedSources(report: ExecReport): string[] {
  return report.failed.filter((f) => f.from && f.to).map((f) => f.from as string);
}
