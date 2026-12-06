import { describe, expect, it } from "vitest";
import { addReportText, dragLost, gameIdAt, insideFolder, isArchiveName, isNotOrganizedError, isWebUrl, kindIcon, pastDragThreshold, splitDrop } from "./attachments";

describe("splitDrop", () => {
  it("scheidt archieven en bijlagen", () => {
    const r = splitDrop(["C:\\d\\a.zip", "b.part1.rar", "D:\\Guide love and ledger.pdf", "cover.PNG", "notes.docx"]);
    expect(r.archives).toEqual(["C:\\d\\a.zip", "b.part1.rar", "notes.docx"]);
    expect(r.attachments).toEqual(["D:\\Guide love and ledger.pdf", "cover.PNG"]);
  });
});

describe("isArchiveName", () => {
  it.each(["a.zip", "a.RAR", "a.7z", "a.001", "a.r00", "a.z01", "a.part2.rar"])("%s", (n) => expect(isArchiveName(n)).toBe(true));
  it("pdf niet", () => expect(isArchiveName("a.pdf")).toBe(false));
});

describe("kindIcon", () => {
  it("iconen", () => {
    expect(kindIcon("pdf")).toBe("📕");
    expect(kindIcon("other")).toBe("📎");
  });
});

describe("addReportText", () => {
  const title = (id: number) => (id === 3 ? "Love and Ledger - Weimar" : "?");
  it("auto + gekopieerd", () => {
    const t = addReportText({ added: [{ name: "Guide love and ledger.pdf", gameId: 3, copied: true, auto: true }], skipped: [] }, title);
    expect(t).toBe("1 bijlage gekoppeld aan Love and Ledger - Weimar (gekopieerd; het origineel blijft staan)");
  });
  it("pool", () => {
    const t = addReportText({ added: [{ name: "a.txt", gameId: null, copied: false, auto: false }, { name: "b.txt", gameId: null, copied: false, auto: false }], skipped: [] }, title);
    expect(t).toBe("2 losse bijlagen toegevoegd");
  });
  it("overgeslagen", () => {
    const t = addReportText({ added: [], skipped: [["x.docx", "geen bijlage"]] }, title);
    expect(t).toContain("x.docx");
    expect(t).toContain("geen bijlage");
  });
});

describe("gameIdAt", () => {
  const el = (v: string | null) => ({ closest: () => (v === null ? null : { getAttribute: () => v }) }) as unknown as Element;
  it("leest data-game-id", () => expect(gameIdAt(el("7"))).toBe(7));
  it("geen treffer / null", () => {
    expect(gameIdAt(el(null))).toBeNull();
    expect(gameIdAt(null)).toBeNull();
  });
});

describe("insideFolder / dragLost / isWebUrl", () => {
  it("hele segmenten", () => {
    expect(insideFolder("D:\\L\\common\\Game\\v1", "D:\\L\\common\\Game")).toBe(true);
    expect(insideFolder("D:\\L\\common\\Game", "d:/l/common/game/")).toBe(true);
    expect(insideFolder("D:\\L\\common\\Game 2\\v1", "D:\\L\\common\\Game")).toBe(false);
  });
  it("dragLost", () => {
    expect(dragLost(0)).toBe(true);
    expect(dragLost(1)).toBe(false);
  });
  it("isWebUrl", () => {
    expect(isWebUrl("https://f95zone.to/x")).toBe(true);
    expect(isWebUrl("http://f95zone.to/x")).toBe(false);
    expect(isWebUrl("file:///C:/x.exe")).toBe(false);
    expect(isWebUrl("javascript:alert(1)")).toBe(false);
  });
  it("isNotOrganizedError", () => {
    expect(isNotOrganizedError("[NOT_ORGANIZED] Organiseer eerst de bibliotheek")).toBe(true);
    expect(isNotOrganizedError("[NOT_ORGANIZED] Organize the library first")).toBe(true);
    expect(isNotOrganizedError("Organiseer eerst de bibliotheek")).toBe(false);
    expect(isNotOrganizedError("Game niet gevonden")).toBe(false);
  });
  it("gemengd gekopieerd/verplaatst", () => {
    const t = addReportText({ added: [
      { name: "a.pdf", gameId: 3, copied: true, auto: false }, { name: "b.pdf", gameId: 3, copied: false, auto: false }], skipped: [] }, () => "G");
    expect(t).toBe("2 bijlagen gekoppeld aan G (1 gekopieerd, 1 verplaatst)");
  });
});

describe("pastDragThreshold", () => {
  it("drempel", () => {
    expect(pastDragThreshold({ x: 0, y: 0 }, { x: 2, y: 2 })).toBe(false);
    expect(pastDragThreshold({ x: 0, y: 0 }, { x: 6, y: 0 })).toBe(true);
  });
});
