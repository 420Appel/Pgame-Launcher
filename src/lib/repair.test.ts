import { describe, it, expect } from "vitest";
import { baseName, canRunRepair, groupMoves, needsRepairFirst, showLooseBanner, showTidyNote, versionSourceText } from "./repair";
import type { RepairPlan } from "./api";

const plan = (p: Partial<RepairPlan> = {}): RepairPlan => ({
  gameId: 1, title: "Heartful Maman", gameDir: "D:\\Pgames\\common\\Heartful Maman", versionName: "1.00",
  versionSource: "versionTxt", versionDir: "D:\\Pgames\\common\\Heartful Maman\\1.00",
  moves: [
    { name: "Maman.exe", from: "a", to: "b", kind: "game", isDir: false },
    { name: "Data", from: "c", to: "d", kind: "game", isDir: true },
    { name: "x.rar", from: "e", to: "D:\\g\\_attachments\\x (2).rar", kind: "attachment", isDir: false },
  ],
  renameLegacyAttachments: false, problems: [], ...p,
});

describe("repair helpers", () => {
  it("groups moves by destination", () => {
    const g = groupMoves(plan());
    expect(g.game.map((m) => m.name)).toEqual(["Maman.exe", "Data"]);
    expect(g.attachments.map((m) => m.name)).toEqual(["x.rar"]);
  });
  it("baseName takes the last segment", () => {
    expect(baseName("D:\\g\\_attachments\\x (2).rar")).toBe("x (2).rar");
    expect(baseName("a/b/c.txt")).toBe("c.txt");
  });
  it("canRunRepair needs a clean plan and no busy/readOnly", () => {
    expect(canRunRepair(plan(), false, false)).toBe(true);
    expect(canRunRepair(null, false, false)).toBe(false);
    expect(canRunRepair(plan(), true, false)).toBe(false);
    expect(canRunRepair(plan(), false, true)).toBe(false);
    expect(canRunRepair(plan({ problems: ["x"] }), false, false)).toBe(false);
    expect(canRunRepair(plan({ moves: [] }), false, false)).toBe(false);
  });
  it("showLooseBanner only for looseFiles === true", () => {
    expect(showLooseBanner({ looseFiles: true })).toBe(true);
    expect(showLooseBanner({ looseFiles: false })).toBe(false);
    expect(showLooseBanner({})).toBe(false);
  });
  it("showTidyNote is soft and never together with the repair banner", () => {
    expect(showTidyNote({ looseBesideVersions: true })).toBe(true);
    expect(showTidyNote({ looseBesideVersions: true, looseFiles: true })).toBe(false);
    expect(showTidyNote({})).toBe(false);
  });
  it("needsRepairFirst only for a loose folder without versions", () => {
    expect(needsRepairFirst({ looseFiles: true, versions: [] })).toBe(true);
    expect(needsRepairFirst({ looseFiles: true, versions: [{}] })).toBe(false);
    expect(needsRepairFirst({ looseFiles: false, versions: [] })).toBe(false);
    expect(needsRepairFirst({ versions: [] })).toBe(false);
  });
  it("versionSourceText gives a text per source", () => {
    for (const s of ["versionTxt", "folderName", "exeName", "default", "user"] as const) {
      expect(versionSourceText(s)).not.toBe("");
    }
  });
});
