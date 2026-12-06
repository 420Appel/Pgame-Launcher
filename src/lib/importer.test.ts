import { afterEach, describe, it, expect } from "vitest";
import { setLang } from "./i18n/index.svelte";
import type { ActionKind, ArchiveEntry, AttentionReason, FolderImportReport, GameSummary, JobState, JobView } from "./api";
import { knownPasswordLabel, parsePasswordLines, actionLabel, archiveAgeText, attentionText, dropOutcome, fileName, folderReportText, incompleteText, formatBytes, gameFolderName, heldText, sortJobs, stateLabel, titleFromArchive } from "./importer";

const states: JobState[] = ["waiting", "checking", "extracting", "placing", "done", "attention", "skipped"];
const kinds: ActionKind[] = ["retry", "skip", "asNewGame", "linkToGame", "password", "extractAnyway", "replace", "asSeparateVersion", "asOneGame"];

describe("importer texts (en)", () => {
  afterEach(() => setLang("nl"));
  it("uses en-GB number format and English labels", () => {
    setLang("en");
    expect(formatBytes(1703090189)).toBe("1.6 GB");
    expect(formatBytes(512)).toBe("512 B");
    expect(stateLabel("attention")).toBe("Needs attention");
    expect(actionLabel("linkToGame")).toBe("Link to game…");
  });
});

describe("heldText", () => {
  it("is null without held groups", () => {
    expect(heldText([])).toBeNull();
  });
  it("lists names with the reason", () => {
    expect(heldText([{ name: "a", reason: "downloading" }, { name: "b", reason: "missingVolume" }])).toBe(
      "Wacht op download/ontbrekend deel: a (wordt nog gedownload), b (deel ontbreekt)",
    );
  });
});

const rep = (o: Partial<FolderImportReport> = {}): FolderImportReport => ({
  queued: 0, already: 0, incomplete: [], skipped: [], importDisabled: false, isInbox: false, mtoolPackages: [], lePackages: [], ...o,
});

describe("folderReportText / dropOutcome", () => {
  it("does not navigate when nothing was found", () => {
    expect(dropOutcome(rep())).toEqual({ toast: "Geen archieven gevonden", navigate: false });
  });
  it("counts queued archives", () => {
    expect(dropOutcome(rep({ queued: 1 }))).toEqual({ toast: "1 archief in de wachtrij gezet", navigate: true });
    expect(dropOutcome(rep({ queued: 3 })).toast).toBe("3 archieven in de wachtrij gezet");
  });
  it("mentions known and incomplete sets", () => {
    expect(folderReportText(rep({ queued: 2, already: 3, incomplete: ["a", "b", "c", "d"] }))).toBe(
      "2 archieven in de wachtrij gezet, 3 stonden er al in, 4 onvolledig",
    );
    expect(folderReportText(rep({ queued: 0, already: 1 }))).toBe("0 archieven in de wachtrij gezet, 1 stond er al in");
    expect(dropOutcome(rep({ incomplete: ["x"] })).navigate).toBe(false);
  });
  it("says when importing is off", () => {
    expect(folderReportText(rep({ queued: 1, importDisabled: true }))).toBe(
      "1 archief in de wachtrij gezet (importeren staat uit voor deze bibliotheek)",
    );
    expect(folderReportText(rep({ importDisabled: true }))).toBe("Geen archieven gevonden");
  });
  it("explains the inbox", () => {
    expect(folderReportText(rep({ isInbox: true }))).toContain("inbox");
  });
  it("lists incomplete names", () => {
    expect(incompleteText(rep())).toBeNull();
    expect(incompleteText(rep({ incomplete: ["a", "b"] }))).toContain("a, b");
    const t = incompleteText(rep({ incomplete: ["a"], skipped: ["niet leesbaar: x.zip"] }));
    expect(t).toContain("Overgeslagen: niet leesbaar: x.zip");
    expect(incompleteText(rep({ skipped: ["online-only/link: y.rar"] }))).toBe("Overgeslagen: online-only/link: y.rar");
  });
});

describe("labels", () => {
  it("has non-empty text for every state and action", () => {
    for (const s of states) expect(stateLabel(s).length).toBeGreaterThan(0);
    for (const k of kinds) expect(actionLabel(k).length).toBeGreaterThan(0);
    expect(stateLabel("attention")).toBe("Aandacht nodig");
    expect(actionLabel("linkToGame")).toBe("Koppel aan game…");
  });
});

describe("attentionText", () => {
  const all: AttentionReason[] = [
    { type: "noSpace", needed: 1, free: 0 }, { type: "passwordRequired" }, { type: "wrongPassword" },
    { type: "corrupt", detail: "d" }, { type: "missingVolume", detail: "d" }, { type: "notAnArchive" },
    { type: "notAGame", detail: "d", extracted: true }, { type: "unclear", items: ["a"] },
    { type: "ambiguousGame", candidates: ["a"] }, { type: "sameVersion", game: "G", folder: "1" },
    { type: "unknownVersion", game: "G", folder: "1" }, { type: "corruptManifest", game: "G" },
    { type: "sourceChanged" }, { type: "placeFailed", detail: "d" }, { type: "archiveMoveFailed", detail: "d" },
    { type: "sevenZip", detail: "d" }, { type: "failed", detail: "d" },
  ];
  it("is non-empty for every type", () => {
    for (const r of all) expect(attentionText(r).length).toBeGreaterThan(0);
  });
  it("formats noSpace", () => {
    const t = attentionText({ type: "noSpace", needed: 13314398617, free: 3328599654 });
    expect(t).toContain("12,4 GB");
    expect(t).toContain("3,1 GB");
  });
  it("names game and version", () => {
    expect(attentionText({ type: "sameVersion", game: "TameIt2", folder: "0.13.0.239" })).toBe("Versie 0.13.0.239 van TameIt2 staat al in je bibliotheek");
    expect(attentionText({ type: "unknownVersion", game: "TameIt2", folder: "x" })).toBe("Versienummer onbekend; TameIt2 heeft al een versie zonder nummer");
    expect(attentionText({ type: "notAGame", detail: "x", extracted: false })).toContain("Lijkt geen game");
  });
});

describe("sortJobs", () => {
  const j = (id: string, state: JobState, addedAt: number, updatedAt = addedAt): JobView => ({
    id, archive: id, parts: [], external: false, totalBytes: 0, state, progress: null, attention: null,
    decision: null, stagingKept: false, result: null, addedAt, updatedAt, actions: [],
  });
  it("splits and orders", () => {
    const r = sortJobs([j("w2", "waiting", 5), j("d1", "done", 1, 10), j("x", "extracting", 3), j("w1", "waiting", 2),
      j("a", "attention", 4), j("d2", "done", 1, 20), j("s", "skipped", 1)]);
    expect(r.active?.id).toBe("x");
    expect(r.waiting.map((x) => x.id)).toEqual(["w1", "w2"]);
    expect(r.attention.map((x) => x.id)).toEqual(["a"]);
    expect(r.finished.map((x) => x.id)).toEqual(["d2", "d1"]);
    expect(r.skipped.map((x) => x.id)).toEqual(["s"]);
  });
  it("has no active job when idle", () => {
    expect(sortJobs([]).active).toBeNull();
  });
});

describe("formatBytes", () => {
  it("formats", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(846451)).toBe("827 KB");
    expect(formatBytes(1703090189)).toBe("1,6 GB");
    expect(formatBytes(512)).toBe("512 B");
  });
});

describe("archiveAgeText", () => {
  const e = (p: Partial<ArchiveEntry>): ArchiveEntry => ({
    id: "i", parts: [], date: "2026-11-30", ageDays: 1, sizeBytes: 1, replacedVersion: false,
    link: { type: "version", game: "G", folder: "1", complete: true, reason: null }, keepUntil: null, daysLeft: 5, ...p,
  });
  it("covers the cases", () => {
    expect(archiveAgeText(e({}), false)).toBe("Blijft staan tot je het wist");
    expect(archiveAgeText(e({ daysLeft: 0 }), true)).toBe("Wordt bij de volgende opruiming gewist");
    expect(archiveAgeText(e({ daysLeft: 12 }), true)).toBe("Nog 12 dagen");
    expect(archiveAgeText(e({ link: { type: "notFound" } }), true)).toBe("Wordt niet automatisch gewist (geen bijbehorende versie)");
    expect(archiveAgeText(e({ link: { type: "version", game: "G", folder: "1", complete: false, reason: "mist x" } }), true)).toBe("Wordt niet automatisch gewist: mist x");
    expect(archiveAgeText(e({ keepUntil: "2027-01-01", daysLeft: 3 }), true)).toBe("Bewaard tot 2027-01-01");
  });
});

describe("gameFolderName / titleFromArchive", () => {
  it("takes the game folder above the version folder", () => {
    const g = { title: "T", versions: [{ path: "D:\\Pgames\\common\\TameIt2\\0.13\\" }] } as unknown as GameSummary;
    expect(gameFolderName(g)).toBe("TameIt2");
  });
  it("guesses a title from an archive name", () => {
    expect(titleFromArchive("D:\\in\\TameIt2-v0.13.0.239.7z")).toBe("TameIt2");
    expect(titleFromArchive("D:\\in\\Some_Game.zip")).toBe("Some Game");
  });
});

describe("fileName", () => {
  it("takes the last component", () => {
    expect(fileName("D:\\a\\b\\Game [x].7z")).toBe("Game [x].7z");
    expect(fileName("a/b/c.zip")).toBe("c.zip");
    expect(fileName("plain")).toBe("plain");
  });
});

describe("archive password helpers", () => {
  it("parses one password per line", () => {
    expect(parsePasswordLines(" a \r\n\nb\na\n  \nc d")).toEqual(["a", "b", "c d"]);
    expect(parsePasswordLines("")).toEqual([]);
  });
  it("labels known passwords with their site", () => {
    expect(knownPasswordLabel({ password: "kimochi.info", site: "kimochi" })).toBe("kimochi.info (kimochi)");
    expect(knownPasswordLabel({ password: "eigen", site: null })).toBe("eigen");
  });
});
