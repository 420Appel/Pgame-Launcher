import { describe, expect, it } from "vitest";
import type { RenamePlan } from "./api";
import { canRunRename, includedCount, selectedRequests } from "./rename";

const plan: RenamePlan = {
  items: [
    { gameId: 1, title: "A", from: "[K] RJ01", to: "A" },
    { gameId: 2, title: "B", from: "[K] RJ02", to: "B" },
  ],
  skipped: [],
  problems: [],
};

describe("rename helpers", () => {
  it("selects every row unless unchecked", () => {
    expect(selectedRequests(plan, {})).toEqual([{ gameId: 1, to: "A" }, { gameId: 2, to: "B" }]);
    expect(selectedRequests(plan, { 2: false })).toEqual([{ gameId: 1, to: "A" }]);
    expect(includedCount(plan, { 1: false, 2: false })).toBe(0);
    expect(selectedRequests(null, {})).toEqual([]);
  });

  it("only runs without problems, with a selection, and when writable and idle", () => {
    expect(canRunRename(plan, {}, false, false)).toBe(true);
    expect(canRunRename(plan, {}, true, false)).toBe(false);
    expect(canRunRename(plan, {}, false, true)).toBe(false);
    expect(canRunRename(plan, { 1: false, 2: false }, false, false)).toBe(false);
    expect(canRunRename({ ...plan, problems: ["busy"] }, {}, false, false)).toBe(false);
    expect(canRunRename(null, {}, false, false)).toBe(false);
  });
});
