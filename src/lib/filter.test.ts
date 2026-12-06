import { describe, it, expect } from "vitest";
import { filterGames } from "./filter";
import type { GameSummary, VersionInfo } from "./api";

function v(id: number, addedAt: number): VersionInfo {
  return { id, version: null, label: null, path: "p", engine: "unknown", target: null,
    candidates: [], confident: false, userOverride: false, addedAt, lastPlayed: null, playtimeSecs: 0 };
}
function g(id: number, title: string, lastPlayed: number | null, added: number[]): GameSummary {
  return { id, title, versions: added.map((a, i) => v(id * 10 + i, a)), defaultVersionId: id * 10,
    lastPlayed, needsAttention: false, defaultPinned: false, playtimeSecs: 0, cover: null, hasF95: false,
    tags: [], developer: null, altTitles: [], released: null, rating: null, sources: [], logo: null, hero: null, update: null };
}
const games = [
  g(1, "zebra Quest", 100, [5]),
  g(2, "Love and Ledger - Weimar", null, [50, 10]),
  g(3, "Apple", 300, [20]),
  g(4, "banana", null, [1]),
];
const ids = (r: GameSummary[]) => r.map((x) => x.id);

describe("filterGames", () => {
  it("finds words separately, case-insensitive", () => {
    expect(ids(filterGames(games, "love ledger", "name"))).toEqual([2]);
    expect(ids(filterGames(games, "LEDGER weimar", "name"))).toEqual([2]);
  });
  it("empty query returns all", () => {
    expect(filterGames(games, "", "name")).toHaveLength(4);
    expect(filterGames(games, "   ", "name")).toHaveLength(4);
  });
  it("sorts by name case-insensitively", () => {
    expect(ids(filterGames(games, "", "name"))).toEqual([3, 4, 2, 1]);
  });
  it("sorts lastPlayed newest first, never played last", () => {
    expect(ids(filterGames(games, "", "lastPlayed"))).toEqual([3, 1, 2, 4]);
  });
  it("sorts added by highest addedAt, newest first", () => {
    expect(ids(filterGames(games, "", "added"))).toEqual([2, 3, 1, 4]);
  });
  it("does not mutate input", () => {
    const copy = [...games];
    filterGames(games, "", "name");
    expect(games).toEqual(copy);
  });
  it("sorts released newest first, null last", () => {
    const rs = [
      { ...g(1, "a", null, [1]), released: "2021" },
      { ...g(2, "b", null, [1]), released: "2024-03-01" },
      { ...g(3, "c", null, [1]), released: null },
    ];
    expect(ids(filterGames(rs, "", "released"))).toEqual([2, 1, 3]);
  });
  it("sorts rating high first, null last, ties by name", () => {
    const rs = [
      { ...g(1, "b", null, [1]), rating: 80 },
      { ...g(2, "a", null, [1]), rating: 80 },
      { ...g(3, "c", null, [1]), rating: null },
      { ...g(4, "d", null, [1]), rating: 90 },
    ];
    expect(ids(filterGames(rs, "", "rating"))).toEqual([4, 2, 1, 3]);
  });
  it("query operators flow through filterGames", () => {
    const rs = [{ ...g(1, "a", null, [1]), tags: ["ntr"] }, g(2, "b", null, [1])];
    expect(ids(filterGames(rs, "tag:ntr", "name"))).toEqual([1]);
  });
});
