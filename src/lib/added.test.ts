import { describe, it, expect } from "vitest";
import type { GameSummary, JobView, MetaBrief } from "./api";
import { briefLabelKey, orderCandidates, recentAdded, versionChangeText } from "./added";
import { setLang } from "./i18n/index.svelte";

const cand = (value: string, gameId: number | null) => ({ value, gameId });

describe("orderCandidates", () => {
  const list = [cand("A", 1), cand("B", 2), cand("C", 3)];
  it("puts the hinted game first and marks it", () => {
    const out = orderCandidates(list, 3);
    expect(out.map((c) => c.value)).toEqual(["C", "A", "B"]);
    expect(out.map((c) => c.hinted)).toEqual([true, false, false]);
  });
  it("keeps the order without a hint", () => {
    expect(orderCandidates(list, null).map((c) => c.value)).toEqual(["A", "B", "C"]);
    expect(orderCandidates(list, null).every((c) => !c.hinted)).toBe(true);
  });
  it("keeps the order when the hint is not among the candidates", () => {
    const out = orderCandidates(list, 99);
    expect(out.map((c) => c.value)).toEqual(["A", "B", "C"]);
    expect(out.every((c) => !c.hinted)).toBe(true);
  });
  it("ignores candidates without a game id", () => {
    expect(orderCandidates([cand("A", null), cand("B", 2)], 2).map((c) => c.value)).toEqual(["B", "A"]);
  });
});

const game = (id: number, title: string, folder: string): GameSummary =>
  ({ id, title, versions: [{ path: `D:\\lib\\common\\${folder}\\1.0\\` }] }) as unknown as GameSummary;
const job = (id: string, updatedAt: number, folders: string[], state = "done"): JobView =>
  ({
    id, state, updatedAt, archive: id,
    result: { placed: folders.map((f) => ({ title: f, gameFolder: `D:\\lib\\common\\${f}`, versionFolder: "1.0", newGame: true, previousVersion: null })), archivedTo: null, warnings: [] },
  }) as unknown as JobView;

describe("recentAdded", () => {
  const games = [game(1, "Alpha", "Alpha"), game(2, "Beta", "Beta")];
  it("is newest first and links known games", () => {
    const out = recentAdded([job("a", 1, ["Alpha"]), job("b", 5, ["Beta"])], games);
    expect(out.map((r) => r.title)).toEqual(["Beta", "Alpha"]);
    expect(out.map((r) => r.gameId)).toEqual([2, 1]);
  });
  it("skips jobs that are not done and unknown games get a null id", () => {
    const out = recentAdded([job("a", 1, ["Alpha"], "attention"), job("b", 2, ["Gone"])], games);
    expect(out).toHaveLength(1);
    expect(out[0].gameId).toBeNull();
  });
  it("takes at most 20", () => {
    const jobs = Array.from({ length: 30 }, (_, i) => job(`j${i}`, i, [`G${i}`]));
    const out = recentAdded(jobs, games);
    expect(out).toHaveLength(20);
    expect(out[0].title).toBe("G29");
  });
  it("lists a game once", () => {
    const out = recentAdded([job("a", 1, ["Alpha"]), job("b", 2, ["Alpha"])], games);
    expect(out).toHaveLength(1);
  });
});

describe("briefLabelKey", () => {
  const b = (o: Partial<MetaBrief>): MetaBrief => ({ gameId: 1, state: null, queued: false, running: false, ...o });
  it("busy wins over the stored state", () => {
    expect(briefLabelKey(b({ queued: true, state: "notFound" }))).toBe("import.meta.busy");
    expect(briefLabelKey(b({ running: true }))).toBe("import.meta.busy");
  });
  it("maps the state", () => {
    expect(briefLabelKey(b({ state: "linked" }))).toBe("meta.status.linked");
    expect(briefLabelKey(b({ state: "needsChoice" }))).toBe("meta.status.needsChoice");
    expect(briefLabelKey(b({ state: "notFound" }))).toBe("meta.status.notFound");
    expect(briefLabelKey(undefined)).toBe("meta.status.none");
  });
});

describe("versionChangeText", () => {
  it("is null for new games or without previous version", () => {
    expect(versionChangeText({ title: "X", versionFolder: "0.6", newGame: true, previousVersion: null })).toBeNull();
    expect(versionChangeText({ title: "X", versionFolder: "0.6", newGame: false, previousVersion: null })).toBeNull();
  });
  it("names old and new version", () => {
    setLang("nl");
    expect(versionChangeText({ title: "X", versionFolder: "0.6", newGame: false, previousVersion: "0.5" })).toBe("Nieuwe versie van X: 0.5 → 0.6");
  });
});
