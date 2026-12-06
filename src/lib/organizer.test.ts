import { describe, it, expect } from "vitest";
import { filterMoves, summarizePlan, suggestTarget, problemText, pickUnfinishedRun, countMoves, summarizeResult, summaryText, strandedSources } from "./organizer";
import type { ExecReport, PlannedMove, PlanProblem, ReorgPlan, RunSummary } from "./api";

describe("pickUnfinishedRun", () => {
  const r = (runId: string, startedAt: number, status: RunSummary["status"]): RunSummary =>
    ({ runId, source: "s", target: "t", startedAt, status, total: 1, done: 0, failed: 0 });
  it("returns null without unfinished runs", () => {
    expect(pickUnfinishedRun([r("a", 1, "complete"), r("b", 2, "undone")])).toBeNull();
  });
  it("allows undo when the unfinished run is the newest non-undone", () => {
    const x = pickUnfinishedRun([r("a", 1, "complete"), r("b", 2, "incomplete")]);
    expect(x?.run.runId).toBe("b");
    expect(x?.canUndo).toBe(true);
  });
  it("disallows undo when a newer complete run exists", () => {
    const x = pickUnfinishedRun([r("a", 1, "incomplete"), r("b", 2, "complete")]);
    expect(x?.run.runId).toBe("a");
    expect(x?.canUndo).toBe(false);
  });
  it("treats undoneWithErrors as unfinished (retry is undo)", () => {
    const x = pickUnfinishedRun([r("a", 1, "complete"), r("b", 2, "undoneWithErrors")]);
    expect(x?.run.runId).toBe("b");
    expect(x?.canUndo).toBe(true);
    expect(pickUnfinishedRun([r("a", 1, "undoneWithErrors"), r("b", 2, "complete")])?.canUndo).toBe(false);
  });
  it("ignores newer undone runs", () => {
    expect(pickUnfinishedRun([r("a", 1, "incomplete"), r("b", 2, "undone")])?.canUndo).toBe(true);
  });
});

function mv(p: Partial<PlannedMove>): PlannedMove {
  return { kind: { type: "version" }, from: "a", to: "b", title: "T", version: null, label: null,
    engine: null, duplicate: false, skipped: false, extraParts: [], ...p };
}
const moves: PlannedMove[] = [
  mv({ title: "Summertime", version: "2", from: "Z:\\temp\\Summertime v2", to: "common\\Summertime\\2" }),
  mv({ title: "Summertime", version: "1", from: "Z:\\temp\\Summertime v1", to: "common\\Summertime\\1 (dup)", duplicate: true }),
  mv({ kind: { type: "archive" }, title: "Alpha", from: "Z:\\temp\\Alpha.zip", to: "archive\\2026-11-30\\Alpha.zip", skipped: true }),
  mv({ kind: { type: "import", reason: "noCounterpart" }, title: "Beta", from: "Z:\\temp\\Beta.zip", to: "inbox\\Beta.zip" }),
];

describe("filterMoves", () => {
  it("filters by kind", () => {
    expect(filterMoves(moves, "all", "")).toHaveLength(4);
    expect(filterMoves(moves, "versions", "")).toHaveLength(2);
    expect(filterMoves(moves, "archive", "")).toHaveLength(1);
    expect(filterMoves(moves, "import", "")).toHaveLength(1);
    expect(filterMoves(moves, "duplicates", "")).toHaveLength(1);
    expect(filterMoves(moves, "skipped", "")).toHaveLength(1);
  });
  it("searches words case-insensitively in title/from/to", () => {
    const r = filterMoves(moves, "all", "summer 2");
    expect(r).toHaveLength(1);
    expect(r[0].to).toBe("common\\Summertime\\2");
    expect(filterMoves(moves, "all", "INBOX")).toHaveLength(1);
  });
});

describe("summarizePlan", () => {
  it("counts exactly", () => {
    const plan: ReorgPlan = { id: "p", source: "s", target: "t", moves, problems: [],
      nonGames: [{ path: "x", isDir: false }, { path: "y", isDir: true }] };
    expect(summarizePlan(plan)).toEqual({ versions: 2, games: 1, archive: 1, import: 1, duplicates: 1, skipped: 1, nonGames: 2 });
  });
});

describe("suggestTarget", () => {
  it("puts Pgames next to the source", () => {
    expect(suggestTarget("Z:\\temp Pgames")).toBe("Z:\\Pgames");
    expect(suggestTarget("\\\\OTHER-PC\\z\\temp Pgames")).toBe("\\\\OTHER-PC\\z\\Pgames");
  });
  it("handles a drive root", () => {
    expect(suggestTarget("D:\\")).toBe("D:\\Pgames");
    expect(suggestTarget("D:")).toBe("D:\\Pgames");
    expect(suggestTarget("D:\\Games")).toBe("D:\\Pgames");
  });
});

describe("problemText", () => {
  it("is non-empty for every type", () => {
    const ps: PlanProblem[] = [{ type: "sameFolder" }, { type: "targetInsideSource" }, { type: "sourceInsideTarget" },
      { type: "differentVolume" }, { type: "targetLocked", detail: "pc2" }, { type: "unreadable", detail: "x" }, { type: "onlyArchives" }, { type: "noGames" }, { type: "unfinishedRun" }];
    for (const p of ps) expect(problemText(p).length).toBeGreaterThan(0);
    expect(problemText({ type: "differentVolume" })).toContain("andere schijf");
  });
});

describe("execute result helpers", () => {
  const plan: ReorgPlan = { id: "p", source: "s", target: "t", problems: [], nonGames: [], moves: [
    mv({ title: "A", from: "s/A1", to: "t/A/1" }),
    mv({ title: "A", from: "s/A2", to: "t/A/2" }),
    mv({ title: "B", from: "s/B", to: "t/B/1" }),
    mv({ kind: { type: "archive" }, from: "s/A1.zip", to: "t/archive/A1.zip" }),
    mv({ kind: { type: "import", reason: "noCounterpart" }, from: "s/C.zip", to: "t/inbox/C.zip" }),
    mv({ kind: { type: "import", reason: "noCounterpart" }, from: "s/D.zip", to: "t/inbox/D.zip", skipped: true }),
  ] };
  const report = (failed: ExecReport["failed"]): ExecReport => ({ runId: "r", done: 9, failed, warnings: [] });
  it("counts confirm numbers without skipped moves", () => {
    expect(countMoves(plan)).toEqual({ folders: 3, archive: 1, inbox: 1 });
  });
  it("summarizes a clean run", () => {
    const s = summarizeResult(plan, report([]));
    expect(s).toEqual({ games: 2, versions: 3, archive: 1, inbox: 1, failed: 0 });
    expect(summaryText(s)).toBe("3 versies van 2 games verplaatst · 1 archieven naar archief · 1 naar inbox · geen mislukt");
  });
  it("separates failed moves and lists stranded sources", () => {
    const r = report([
      { description: "x", error: "e", from: "s/A2", to: "t/A/2" },
      { description: "y", error: "overgeslagen", from: "s/A1.zip", to: "t/archive/A1.zip" },
      { description: "z", error: "e", from: null, to: null },
    ]);
    expect(summarizeResult(plan, r)).toEqual({ games: 2, versions: 2, archive: 0, inbox: 1, failed: 3 });
    expect(strandedSources(r)).toEqual(["s/A2", "s/A1.zip"]);
  });
  it("counts a failed MkDir/WriteManifest action without from", () => {
    const s = summarizeResult(plan, report([{ description: "mkdir", error: "e" }]));
    expect(s.failed).toBe(1);
    expect(s.versions).toBe(3);
  });
  it("counts a failed action whose from matches no move", () => {
    expect(summarizeResult(plan, report([{ description: "manifest", error: "e", from: "s/other" }])).failed).toBe(1);
  });
});
