import { describe, expect, it } from "vitest";
import { needsSettingsOnStart, shouldRefreshOnStart } from "./startup";

describe("startup", () => {
  it("refresht niet zonder bibliotheekpad", () => {
    expect(shouldRefreshOnStart(null)).toBe(false);
    expect(shouldRefreshOnStart("")).toBe(false);
    expect(shouldRefreshOnStart("D:\Pgames")).toBe(true);
  });
  it("opent instellingen zonder pad of bij laadfout", () => {
    expect(needsSettingsOnStart(null, true)).toBe(true);
    expect(needsSettingsOnStart("D:\Pgames", false)).toBe(true);
    expect(needsSettingsOnStart("D:\Pgames", true)).toBe(false);
  });
});
