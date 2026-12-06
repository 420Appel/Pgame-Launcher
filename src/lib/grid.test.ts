import { describe, it, expect } from "vitest";
import { gridColumns, visibleRange, moveFocus, homeRows, featuredGame, heroArt, nextArt, rowTileWidth } from "./grid";
import type { GameSummary, VersionInfo } from "./api";

function v(id: number, addedAt: number): VersionInfo {
  return { id, version: null, label: null, path: "p", engine: "unknown", target: null,
    candidates: [], confident: false, userOverride: false, addedAt, lastPlayed: null, playtimeSecs: 0 };
}
function g(id: number, title: string, o: Partial<GameSummary> & { added?: number | null } = {}): GameSummary {
  const { added, ...rest } = o;
  return { id, title, versions: added === null ? [] : [v(id * 10, added ?? 1)], defaultVersionId: id * 10,
    lastPlayed: null, needsAttention: false, defaultPinned: false, playtimeSecs: 0, cover: null, hasF95: false,
    tags: [], developer: null, altTitles: [], released: null, rating: null, sources: [], logo: null, hero: null,
    update: null, ...rest };
}
const upd = { kind: "newer" as const, version: "2", local: "1", site: "f95", url: "u" };

describe("gridColumns", () => {
  it("is at least 1 and fits tiles with gaps", () => {
    expect(gridColumns(100, 160, 16)).toBe(1);
    expect(gridColumns(0, 160, 16)).toBe(1);
    expect(gridColumns(1000, 160, 16)).toBe(5);
    expect(gridColumns(-5, 160, 16)).toBe(1);
  });
});

describe("visibleRange", () => {
  it("returns zeros for empty list", () => {
    const r = visibleRange(0, 500, 200, 4, 0);
    expect(r.start).toBe(0);
    expect(r.end).toBe(0);
  });
  it("applies overscan on both sides", () => {
    // 100 items, 4 cols = 25 rows; scrollTop 2000 -> row 10; viewport 500 -> row 12
    const r = visibleRange(2000, 500, 200, 4, 100);
    expect(r.firstRow).toBe(8);
    expect(r.lastRow).toBe(14);
    expect(r.start).toBe(32);
    expect(r.end).toBe(60);
  });
  it("clamps at both ends", () => {
    const a = visibleRange(0, 500, 200, 4, 100);
    expect(a.firstRow).toBe(0);
    expect(a.start).toBe(0);
    const b = visibleRange(99999, 500, 200, 4, 10);
    expect(b.lastRow).toBe(2);
    expect(b.end).toBe(10);
  });
  it("guards bad rowH and cols", () => {
    const r = visibleRange(0, 100, 0, 0, 5);
    expect(r.end).toBeLessThanOrEqual(5);
    expect(r.start).toBe(0);
  });
});

describe("moveFocus", () => {
  it("moves horizontally and vertically", () => {
    expect(moveFocus(0, "ArrowRight", 4, 10)).toBe(1);
    expect(moveFocus(3, "ArrowRight", 4, 10)).toBe(4);
    expect(moveFocus(4, "ArrowLeft", 4, 10)).toBe(3);
    expect(moveFocus(0, "ArrowLeft", 4, 10)).toBe(0);
    expect(moveFocus(9, "ArrowRight", 4, 10)).toBe(9);
    expect(moveFocus(1, "ArrowDown", 4, 10)).toBe(5);
    expect(moveFocus(5, "ArrowUp", 4, 10)).toBe(1);
    expect(moveFocus(1, "ArrowUp", 4, 10)).toBe(1);
  });
  it("clamps down from the last row to the last item", () => {
    expect(moveFocus(8, "ArrowDown", 4, 10)).toBe(9);
    expect(moveFocus(9, "ArrowDown", 4, 10)).toBe(9);
  });
  it("handles Home, End and paging", () => {
    expect(moveFocus(5, "Home", 4, 10)).toBe(0);
    expect(moveFocus(5, "End", 4, 10)).toBe(9);
    expect(moveFocus(1, "PageDown", 2, 100)).toBe(7);
    expect(moveFocus(1, "PageDown", 2, 5)).toBe(4);
    expect(moveFocus(9, "PageUp", 2, 100, 3)).toBe(3);
    expect(moveFocus(1, "PageUp", 2, 100)).toBe(1);
  });
  it("returns -1 when empty and behaves as list with 1 column", () => {
    expect(moveFocus(0, "ArrowDown", 4, 0)).toBe(-1);
    expect(moveFocus(-1, "Home", 4, 0)).toBe(-1);
    expect(moveFocus(2, "ArrowDown", 1, 5)).toBe(3);
    expect(moveFocus(2, "ArrowUp", 1, 5)).toBe(1);
  });
});

describe("homeRows", () => {
  const games = [
    g(1, "B", { lastPlayed: 100, added: 5 }),
    g(2, "A", { lastPlayed: 300, added: 50, update: upd }),
    g(3, "C", { lastPlayed: null, added: 70 }),
    g(4, "D", { lastPlayed: 200, added: null, update: upd }),
  ];
  it("orders rows and filters", () => {
    const r = homeRows(games);
    expect(r.recentPlayed.map((x) => x.id)).toEqual([2, 4, 1]);
    expect(r.recentAdded.map((x) => x.id)).toEqual([3, 2, 1, 4]);
    expect(r.updates.map((x) => x.id)).toEqual([2, 4]);
  });
  it("applies the limit", () => {
    const r = homeRows(games, 2);
    expect(r.recentPlayed).toHaveLength(2);
    expect(r.recentAdded).toHaveLength(2);
    expect(r.updates).toHaveLength(2);
  });
  it("breaks ties by title", () => {
    const t = [g(1, "Z", { added: 5 }), g(2, "A", { added: 5 })];
    expect(homeRows(t).recentAdded.map((x) => x.id)).toEqual([2, 1]);
  });
});

describe("featuredGame", () => {
  const a = g(1, "A", { lastPlayed: 10, added: 5 });
  const b = g(2, "B", { lastPlayed: 20, added: 6 });
  const c = g(3, "C", { added: 9 });
  it("prefers selected, then played, then added, else null", () => {
    expect(featuredGame([a, b, c], 3)?.id).toBe(3);
    expect(featuredGame([a, b, c], 99)?.id).toBe(2);
    expect(featuredGame([a, b, c], null)?.id).toBe(2);
    expect(featuredGame([c, g(4, "D", { added: 3 })], null)?.id).toBe(3);
    expect(featuredGame([], null)).toBeNull();
    expect(featuredGame([], 1)).toBeNull();
  });
});

describe("heroArt", () => {
  it("order: hero, screenshot, poster, null", () => {
    expect(heroArt(g(1, "A", { hero: "h", cover: "c" }), "s")).toEqual({ path: "h", kind: "hero" });
    expect(heroArt(g(1, "A", { cover: "c" }), "s")).toEqual({ path: "s", kind: "screenshot" });
    expect(heroArt(g(1, "A", { cover: "c" }), null)).toEqual({ path: "c", kind: "poster" });
    expect(heroArt(g(1, "A"), null)).toBeNull();
  });
});

describe("homeRows.neverPlayed", () => {
  it("lastPlayed null, newest added first, capped", () => {
    const games = [
      ...Array.from({ length: 25 }, (_, i) => g(i + 1, `G${i}`, { added: i + 1 })),
      g(100, "Played", { lastPlayed: 5, added: 999 }),
    ];
    const r = homeRows(games).neverPlayed;
    expect(r).toHaveLength(20);
    expect(r[0].id).toBe(25);
    expect(r.some((x) => x.id === 100)).toBe(false);
  });
});

describe("rowTileWidth", () => {
  it("about 8 per row, clamped", () => {
    expect(rowTileWidth(1600)).toBeCloseTo((1600 - 56 - 7 * 12) / 8, 0);
    expect(rowTileWidth(600)).toBe(150);
    expect(rowTileWidth(5000)).toBe(320);
  });
});

describe("nextArt", () => {
  const game = g(1, "A", { hero: "h", cover: "c" });
  it("falls back hero, screenshot, poster, none", () => {
    expect(nextArt(game, "s", [])).toEqual({ path: "h", kind: "hero" });
    expect(nextArt(game, "s", ["h"])).toEqual({ path: "s", kind: "screenshot" });
    expect(nextArt(game, "s", ["h", "s"])).toEqual({ path: "c", kind: "poster" });
    expect(nextArt(game, "s", ["h", "s", "c"])).toBeNull();
  });
  it("skips missing steps", () => {
    expect(nextArt(game, null, ["h"])).toEqual({ path: "c", kind: "poster" });
  });
});
