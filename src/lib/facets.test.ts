import { describe, it, expect } from "vitest";
import {
  tagCounts, engineCounts, sourceCounts, statusCounts, chipState, cycleChip, removeToken, activeChips,
} from "./facets";
import type { Engine, GameSummary, VersionInfo } from "./api";

function v(id: number, addedAt: number, engine: Engine = "unknown"): VersionInfo {
  return { id, version: null, label: null, path: "p", engine, target: null,
    candidates: [], confident: false, userOverride: false, addedAt, lastPlayed: null, playtimeSecs: 0 };
}
function g(id: number, title: string, o: Partial<GameSummary> & { engine?: Engine; added?: number } = {}): GameSummary {
  const { engine, added, ...rest } = o;
  return { id, title, versions: [v(id * 10, added ?? 1, engine)], defaultVersionId: id * 10,
    lastPlayed: null, needsAttention: false, defaultPinned: false, playtimeSecs: 0, cover: null, hasF95: true,
    tags: [], developer: null, altTitles: [], released: null, rating: null, sources: [], logo: null, hero: null,
    update: null, ...rest };
}
const NOW = 1_800_000_000;

describe("counts", () => {
  it("tagCounts merges case and aliases, counts each game once", () => {
    const c = tagCounts([
      g(1, "a", { tags: ["NTR", "ntr", "Netorare", "Anal"] }),
      g(2, "b", { tags: ["ntr", "anal sex"] }),
      g(3, "c", { tags: ["NTR"] }),
    ]);
    expect(c).toEqual([
      { key: "ntr", label: "ntr", count: 3 },
      { key: "anal", label: "Anal", count: 2 },
    ]);
  });
  it("tagCounts picks the most frequent spelling, ties by label", () => {
    const c = tagCounts([g(1, "a", { tags: ["Zeta"] }), g(2, "b", { tags: ["Alpha"] }), g(3, "c", { tags: ["alpha"] }),
      g(4, "d", { tags: ["Alpha"] })]);
    expect(c.map((x) => [x.key, x.label, x.count])).toEqual([["alpha", "Alpha", 3], ["zeta", "Zeta", 1]]);
  });
  it("engineCounts and sourceCounts", () => {
    const gs = [g(1, "a", { engine: "renPy", sources: ["dlsite", "f95zone"] }), g(2, "b", { engine: "renPy", sources: ["dlsite"] }),
      g(3, "c", { engine: "unknown" })];
    const e = engineCounts(gs);
    expect(e).toHaveLength(1);
    expect(e[0]).toMatchObject({ key: "renPy", count: 2 });
    const s = sourceCounts(gs);
    expect(s.map((x) => [x.key, x.count])).toEqual([["dlsite", 2], ["f95zone", 1]]);
  });
  it("statusCounts counts update/new/attention", () => {
    const upd = { kind: "newer" as const, version: "2", local: null, site: "f95zone", url: "u" };
    const gs = [
      g(1, "a", { update: upd }),
      g(2, "b", { added: NOW - 86400 }),
      g(3, "c", { needsAttention: true, lastPlayed: 5 }),
    ];
    const by = Object.fromEntries(statusCounts(gs, NOW).map((c) => [c.key, c.count]));
    expect(by.update).toBe(1);
    expect(by.new).toBe(1);
    expect(by.attention).toBe(1);
    expect(by.played).toBe(1);
    expect(by.never).toBe(2);
  });
});

describe("chips", () => {
  it("cycles off, include, exclude, off", () => {
    let q = "foo";
    expect(chipState(q, "tag", "big breasts")).toBe("off");
    q = cycleChip(q, "tag", "big breasts");
    expect(q).toBe('foo tag:"big breasts"');
    expect(chipState(q, "tag", "big breasts")).toBe("include");
    q = cycleChip(q, "tag", "big breasts");
    expect(q).toBe('foo -tag:"big breasts"');
    expect(chipState(q, "tag", "big breasts")).toBe("exclude");
    q = cycleChip(q, "tag", "big breasts");
    expect(q).toBe("foo");
    expect(chipState(q, "tag", "big breasts")).toBe("off");
  });
  it("treats a bare -word equal to a known tag as that tag's exclude state", () => {
    const known = new Set(["ntr"]);
    expect(chipState("-ntr", "tag", "ntr", known)).toBe("exclude");
    expect(chipState("-ntr", "tag", "ntr")).toBe("off");
    expect(chipState("-foo", "tag", "ntr", known)).toBe("off");
    expect(cycleChip("x -ntr", "tag", "ntr", known)).toBe("x");
    expect(cycleChip("x -netorare", "tag", "ntr", known)).toBe("x");
  });
  it("recognises aliases for tags", () => {
    expect(chipState("tag:Netorare", "tag", "ntr")).toBe("include");
  });
  it("recognises existing Dutch status tokens", () => {
    expect(chipState("status:nieuw", "status", "new")).toBe("include");
    expect(chipState("-status:new", "status", "new")).toBe("exclude");
    expect(cycleChip("status:nieuw", "status", "new")).toBe("-status:nieuw");
    expect(cycleChip("", "status", "noF95")).toBe("status:geenf95");
  });
  it("engine and source chips", () => {
    expect(cycleChip("", "engine", "renPy")).toBe("engine:renPy");
    expect(chipState("engine:renPy", "engine", "renPy")).toBe("include");
    expect(cycleChip("x", "source", "dlsite")).toBe("x source:dlsite");
    expect(chipState("bron:dlsite", "source", "dlsite")).toBe("include");
  });
  it("keeps other tokens verbatim and removes duplicates", () => {
    expect(cycleChip('a  tag:x "b c" tag:x', "tag", "x")).toBe('a "b c" -tag:x');
  });
  it("removeToken", () => {
    expect(removeToken("a tag:x b", 1)).toBe("a b");
    expect(removeToken("a tag:x b", 5)).toBe("a tag:x b");
  });
  it("activeChips lists operator tokens only", () => {
    const c = activeChips('foo tag:x -dev:"Big Co"');
    expect(c).toHaveLength(2);
    expect(c[0]).toMatchObject({ index: 1, label: "x", neg: false, op: "tag" });
    expect(c[1]).toMatchObject({ index: 2, label: "Big Co", neg: true, op: "dev" });
  });
});
