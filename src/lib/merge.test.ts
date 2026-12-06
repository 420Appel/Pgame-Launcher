import { describe, it, expect } from "vitest";
import type { MergeItem, MergePlan } from "./api";
import { buildOverrides, canRunMerge, isRunnable, runCounts, shouldOpenMerge, summarizeMerge, withEdit } from "./merge";

const item = (source: string, kind: MergeItem["kind"], include = true): MergeItem =>
  ({ source, title: source, version: "v1", kind, target: null, include });
const plan = (items: MergeItem[], copy = false, problems: MergePlan["problems"] = []): MergePlan =>
  ({ id: "p", source: "S", target: "T", copy, skippedLinks: [], items, problems });

const items = [
  item("a", { type: "newGame" }),
  item("b", { type: "newGame" }),
  item("c", { type: "newVersion", gameFolder: "G" }),
  item("d", { type: "alreadyPresent", gameFolder: "G" }, false),
  item("e", { type: "ambiguous", candidates: ["X", "Y"] }),
  item("f", { type: "notGame" }, false),
];

describe("summarizeMerge", () => {
  it("counts per kind and runnable rows (ambiguous without a pick does not run)", () => {
    const s = summarizeMerge(plan(items));
    expect(s).toEqual({ newGames: 2, newVersions: 1, alreadyPresent: 1, ambiguous: 1, notGames: 1, runnable: 3, copy: false });
  });
  it("reports copy mode and counts a picked ambiguous row", () => {
    const s = summarizeMerge(plan(items, true), { e: { gameFolder: "X" } });
    expect(s.copy).toBe(true);
    expect(s.runnable).toBe(4);
  });
  it("excluding a row removes it from runnable", () => {
    expect(summarizeMerge(plan(items), { a: { include: false } }).runnable).toBe(2);
  });
});

describe("isRunnable", () => {
  it("never runs already present or not-game rows, even if included", () => {
    expect(isRunnable(item("d", { type: "alreadyPresent", gameFolder: "G" }))).toBe(false);
    expect(isRunnable(item("f", { type: "notGame" }), { include: true })).toBe(false);
  });
  it("ambiguous needs a picked game", () => {
    const e = item("e", { type: "ambiguous", candidates: ["X"] });
    expect(isRunnable(e)).toBe(false);
    expect(isRunnable(e, { gameFolder: "X" })).toBe(true);
    expect(isRunnable(e, { gameFolder: "X", include: false })).toBe(false);
  });
});

describe("runCounts / canRunMerge", () => {
  it("splits new games and versions", () => {
    expect(runCounts(plan(items), { e: { gameFolder: "X" } })).toEqual({ games: 2, versions: 2 });
  });
  it("blocks on problems, busy, or nothing to run", () => {
    expect(canRunMerge(plan(items), {}, false)).toBe(true);
    expect(canRunMerge(plan(items), {}, true)).toBe(false);
    expect(canRunMerge(plan(items, false, [{ type: "sameFolder" }]), {}, false)).toBe(false);
    expect(canRunMerge(plan([item("f", { type: "notGame" })]), {}, false)).toBe(false);
    expect(canRunMerge(null, {}, false)).toBe(false);
  });
});

describe("buildOverrides", () => {
  it("keeps only real deviations", () => {
    const edits = withEdit(withEdit({}, "a", { title: "  New  " }), "b", { title: "   " });
    expect(buildOverrides({ ...edits, c: { gameFolder: "G", include: false }, d: {} })).toEqual({
      items: {
        a: { title: "New" },
        c: { gameFolder: "G", include: false },
      },
    });
  });
  it("withEdit merges fields per source", () => {
    expect(withEdit({ a: { title: "T" } }, "a", { include: false })).toEqual({ a: { title: "T", include: false } });
  });
});

describe("shouldOpenMerge", () => {
  const file = (p: string) => /\.zip$/i.test(p);
  it("opens only for a single folder the backend recognised as unpacked games", () => {
    expect(shouldOpenMerge(["D:\\Games"], "unpackedGames", file)).toBe(true);
    expect(shouldOpenMerge(["D:\\a", "D:\\b"], "unpackedGames", file)).toBe(true);
  });
  it("keeps the import path for archives, mixed drops, several paths, files or a failed probe", () => {
    expect(shouldOpenMerge(["D:\\Games"], "archives", file)).toBe(false);
    expect(shouldOpenMerge(["D:\\Games"], "mixed", file)).toBe(false);
    expect(shouldOpenMerge(["D:\\Games"], undefined, file)).toBe(false);
    expect(shouldOpenMerge(["D:\\a", "D:\\b"], "mixed", file)).toBe(false);
    expect(shouldOpenMerge(["D:\\a.zip"], "unpackedGames", file)).toBe(false);
  });
});
