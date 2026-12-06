import { describe, it, expect } from "vitest";
import {
  tokenize, parseQuery, norm, canonicalTag, quoteValue, matches, isNewGame, gameEngines, NEW_DAYS,
} from "./search";
import { filterGames } from "./filter";
import type { Engine, GameSummary, VersionInfo } from "./api";

function v(id: number, addedAt: number, engine: Engine = "unknown"): VersionInfo {
  return { id, version: null, label: null, path: "p", engine, target: null,
    candidates: [], confident: false, userOverride: false, addedAt, lastPlayed: null, playtimeSecs: 0 };
}
function g(id: number, title: string, o: Partial<GameSummary> & { engine?: Engine; added?: number } = {}): GameSummary {
  const { engine, added, ...rest } = o;
  return { id, title, versions: [v(id * 10, added ?? 1, engine)], defaultVersionId: id * 10,
    lastPlayed: null, needsAttention: false, defaultPinned: false, playtimeSecs: 0, cover: null, hasF95: false,
    tags: [], developer: null, altTitles: [], released: null, rating: null, sources: [], logo: null, hero: null,
    update: null, ...rest };
}
const NOW = 1_800_000_000;
const DAY = 86400;
const q = (s: string, tags: string[] = []) => parseQuery(s, new Set(tags.map(canonicalTag)));
const m = (game: GameSummary, s: string) => matches(game, q(s), NOW);

describe("tokenize", () => {
  it("splits operators, negation, quotes and words", () => {
    const src = 'tag:"big breasts" -ntr dev:Kagura foo';
    const t = tokenize(src);
    expect(t).toHaveLength(4);
    expect(t[0]).toMatchObject({ op: "tag", value: "big breasts", neg: false, raw: 'tag:"big breasts"' });
    expect(t[1]).toMatchObject({ op: null, value: "ntr", neg: true, raw: "-ntr" });
    expect(t[2]).toMatchObject({ op: "dev", value: "Kagura", neg: false, raw: "dev:Kagura" });
    expect(t[3]).toMatchObject({ op: null, value: "foo", neg: false, raw: "foo" });
  });
  it("handles half tokens", () => {
    expect(tokenize("tag:")).toEqual([]);
    expect(tokenize("-")).toEqual([]);
    expect(tokenize('tag:"big')[0]).toMatchObject({ op: "tag", value: "big" });
    expect(tokenize("status:foo")[0]).toMatchObject({ op: null, value: "status:foo" });
    expect(tokenize("color:red")[0]).toMatchObject({ op: null, value: "color:red" });
  });
});

describe("parseQuery", () => {
  it("negated known tag vs unknown word", () => {
    expect(q("-ntr", ["ntr"]).notTags).toEqual(["ntr"]);
    expect(q("-ntr").notWords).toEqual(["ntr"]);
  });
  it("aliases for operators and statuses", () => {
    const r = q("bron:dlsite source:vndb status:nieuw status:never STATUS:Never");
    expect(r.sources).toEqual(["dlsite", "vndb"]);
    expect(r.statuses).toEqual(["new", "never", "never"]);
  });
  it("negated operators", () => {
    const r = q("-dev:x -engine:y -source:z -status:update");
    expect([r.notDevs, r.notEngines, r.notSources, r.notStatuses]).toEqual([["x"], ["y"], ["z"], ["update"]]);
  });
});

describe("norm / canonicalTag", () => {
  it("normalizes", () => {
    expect(norm("Ren'Py Café  ")).toBe(norm("renpy cafe"));
    expect(norm("ラブ・ゲーム")).toContain(norm("ゲーム"));
  });
  it("ignores whitespace and punctuation", () => {
    expect(norm("Re:Zero")).toBe(norm("re zero"));
    expect(norm("Spider-Man")).toBe(norm("spiderman"));
    expect(norm("Ren'Py")).toBe(norm("ren py"));
    expect(m(g(1, "Re:Zero"), "rezero")).toBe(true);
    expect(m(g(1, "Café"), "cafe")).toBe(true);
  });
  it("inherited object keys are plain words", () => {
    expect(tokenize("status:constructor")[0]).toMatchObject({ op: null, value: "status:constructor" });
    expect(tokenize("constructor:foo")[0]).toMatchObject({ op: null, value: "constructor:foo" });
    expect(canonicalTag("constructor")).toBe("constructor");
    expect(m(g(1, "A"), "status:constructor")).toBe(false);
    expect(canonicalTag("cheating")).toBe("ntr");
  });
  it("aliases", () => {
    expect(canonicalTag("Big Tits")).toBe(canonicalTag("big breasts"));
  });
  it("round trips quoted tags", () => {
    const tags = ["big breasts", "巨乳", "ntr"];
    const set = new Set(tags.map(canonicalTag));
    for (const t of tags) expect(parseQuery("tag:" + quoteValue(t), set).tags).toEqual([canonicalTag(t)]);
  });
});

describe("matches", () => {
  it("free words hit title, alt titles, developer, tags, engine, sources", () => {
    const game = g(1, "Alpha Story", { altTitles: ["アルファ"], developer: "Kagura Games", tags: ["ntr"],
      engine: "renPy", sources: ["dlsite"] });
    for (const w of ["alpha", "アルファ", "kagura", "ntr", "renpy", "dlsite"]) expect(m(game, w)).toBe(true);
    expect(m(game, "zzz")).toBe(false);
  });
  it("tag is exact, negation excludes", () => {
    const a = g(1, "A", { tags: ["ntr"] });
    const b = g(2, "B", { tags: ["ntr-avoidable"] });
    expect(m(a, "tag:ntr")).toBe(true);
    expect(m(b, "tag:ntr")).toBe(false);
    expect(m(a, "-tag:ntr")).toBe(false);
    expect(m(b, "-tag:ntr")).toBe(true);
  });
  it("dev substring, engine, source", () => {
    const game = g(1, "A", { developer: "Kagura", engine: "renPy", sources: ["dlsite"] });
    expect(m(game, "dev:kag")).toBe(true);
    expect(m(game, "dev:zzz")).toBe(false);
    expect(m(game, "engine:renpy")).toBe(true);
    expect(m(game, "engine:unity")).toBe(false);
    expect(m(game, "source:dlsite")).toBe(true);
    expect(m(game, "-source:dlsite")).toBe(false);
  });
  it("statuses", () => {
    expect(m(g(1, "A", { update: { kind: "newer", version: "2", local: null, site: "f95", url: "u" } }), "status:update")).toBe(true);
    expect(m(g(1, "A"), "status:update")).toBe(false);
    expect(m(g(1, "A", { added: NOW - 13 * DAY }), "status:nieuw")).toBe(true);
    expect(m(g(1, "A", { added: NOW - 15 * DAY }), "status:nieuw")).toBe(false);
    expect(m(g(1, "A", { added: NOW - 1 * DAY, lastPlayed: NOW - 10 }), "status:nieuw")).toBe(false);
    expect(m(g(1, "A", { needsAttention: true }), "status:aandacht")).toBe(true);
    expect(m(g(1, "A"), "status:geenf95")).toBe(true);
    expect(m(g(1, "A", { hasF95: true }), "status:geenf95")).toBe(false);
    expect(m(g(1, "A", { lastPlayed: 5 }), "status:played")).toBe(true);
    expect(m(g(1, "A"), "status:never")).toBe(true);
    expect(NEW_DAYS).toBe(14);
    expect(isNewGame(g(1, "A", { added: NOW - 13 * DAY }), NOW)).toBe(true);
  });
  it("gameEngines lists distinct, default first", () => {
    const game = g(1, "A", { engine: "unity" });
    game.versions.push(v(11, 1, "renPy"), v(12, 1, "unity"));
    expect(gameEngines(game)).toEqual(["unity", "renPy"]);
  });
});

describe("punctuation-only values", () => {
  it("are ignored", () => {
    const gs = [g(1, "Alpha", { developer: "Kag" }), g(2, "Beta")];
    for (const s of ["-.", "-?", "-!", "-:", "-dev:.", "-engine:.", "dev:.", "!!!", "source:."])
      expect(filterGames(gs, s, "name")).toHaveLength(2);
  });
});

describe("performance", () => {
  it("filters 1000 games with 20 queries quickly", () => {
    const games = Array.from({ length: 1000 }, (_, i) =>
      g(i, `Game ${i} ${i % 7 === 0 ? "Dragon" : "Castle"}`, { tags: ["a", "b", "ntr", `t${i % 50}`, "milf"], developer: `Dev${i % 30}` }));
    const queries = ["dragon", "tag:ntr", "-tag:a", "dev:dev1", "castle t3", "tag:t4 -dragon", "status:never", "engine:unity",
      "game 99", "tag:milf tag:b", "-ntr", "dev:dev2 dragon", "zzz", "tag:t1", "status:new", "castle -tag:t2", "1", "dragon dragon",
      "tag:a tag:b tag:ntr", "dev:dev"];
    const t0 = performance.now();
    for (const s of queries) filterGames(games, s, "name");
    expect(performance.now() - t0).toBeLessThan(400);
  });
});
