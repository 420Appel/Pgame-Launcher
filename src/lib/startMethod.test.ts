import { describe, expect, it } from "vitest";
import type { VersionDetails } from "./api";
import { availableMethods, effectiveMethod, mergeDismissals, playLabel, showJpSuggestion, suggestedMethod } from "./startMethod";

const d = (o: Partial<VersionDetails> = {}): VersionDetails => ({
  versionId: 1, folder: "v1", sizeBytes: null, playtimeSecs: 0, addedAt: 0, sourceArchive: null,
  mtoolSupported: false, jpLocaleAvailable: false, exe64bit: false, looksJapanese: false, ...o,
});

describe("availableMethods", () => {
  it("always allows normal", () => {
    expect(availableMethods(null, false, false).normal.available).toBe(true);
  });
  it("explains why MTool is unavailable", () => {
    expect(availableMethods(d(), true, true).mtool.reason).toBe("startMethod.mtoolUnsupported");
    expect(availableMethods(d({ mtoolSupported: true }), false, true).mtool.reason).toBe("startMethod.mtoolNotSet");
    expect(availableMethods(d({ mtoolSupported: true }), true, true).mtool).toEqual({ available: true, reason: null });
    expect(availableMethods(d({ mtoolSupported: true }), true, true, false).mtool.available).toBe(false);
  });
  it("explains why Japanese locale is unavailable", () => {
    expect(availableMethods(d(), false, false).jpLocale.reason).toBe("startMethod.leNotSet");
    expect(availableMethods(d(), false, true).jpLocale.reason).toBe("startMethod.needsExe");
    expect(availableMethods(d({ jpLocaleAvailable: true }), false, true).jpLocale.available).toBe(true);
    expect(availableMethods(d({ exe64bit: true }), false, true).jpLocale.reason).toBe("startMethod.le64bit");
  });
  it("ignores an unavailable stored method", () => {
    const a = availableMethods(d(), false, false);
    expect(effectiveMethod("mtool", a)).toBeNull();
    expect(effectiveMethod(null, a)).toBeNull();
    expect(effectiveMethod("jpLocale", availableMethods(d({ jpLocaleAvailable: true }), false, true))).toBe("jpLocale");
  });
});

describe("playLabel", () => {
  it("shows the active method", () => {
    expect(playLabel("mtool")).toBe("▶ Spelen · MTool");
    expect(playLabel("jpLocale")).toBe("▶ Spelen · JP");
    expect(playLabel("normal")).toBe("▶ Spelen");
    expect(playLabel(null)).toBe("▶ Spelen");
  });
});

describe("showJpSuggestion", () => {
  it("shows for Japanese, non-MTool, normal, not dismissed", () => {
    expect(showJpSuggestion(d({ looksJapanese: true }), null, false)).toBe(true);
    expect(showJpSuggestion(d({ looksJapanese: true }), "normal", false)).toBe(true);
  });
  it("hides otherwise", () => {
    expect(showJpSuggestion(d({ looksJapanese: true }), null, true)).toBe(false);
    expect(showJpSuggestion(d({ looksJapanese: true }), "jpLocale", false)).toBe(false);
    expect(showJpSuggestion(d({ looksJapanese: true, mtoolSupported: true }), null, false)).toBe(false);
    expect(showJpSuggestion(d(), null, false)).toBe(false);
    expect(showJpSuggestion(d({ looksJapanese: true, exe64bit: true }), null, false)).toBe(false);
    expect(showJpSuggestion(null, null, false)).toBe(false);
  });
});

describe("suggestedMethod", () => {
  it("prefers MTool for supported engines, else Japanese locale", () => {
    expect(suggestedMethod(d({ looksJapanese: true, mtoolSupported: true }), null, false)).toBe("mtool");
    expect(suggestedMethod(d({ looksJapanese: true }), null, false)).toBe("jpLocale");
    expect(suggestedMethod(d({ looksJapanese: true }), "mtool", false)).toBeNull();
    expect(suggestedMethod(d({ looksJapanese: true }), null, true)).toBeNull();
    expect(suggestedMethod(d(), null, false)).toBeNull();
    // 64-bit: Locale Emulator does not work, so no JP hint (MTool stays).
    expect(suggestedMethod(d({ looksJapanese: true, exe64bit: true }), null, false)).toBeNull();
    expect(suggestedMethod(d({ looksJapanese: true, exe64bit: true, mtoolSupported: true }), null, false)).toBe("mtool");
    // Dismissed per hint: only that hint disappears.
    expect(suggestedMethod(d({ looksJapanese: true }), null, { jpLocale: true })).toBeNull();
    expect(suggestedMethod(d({ looksJapanese: true }), null, { mtool: true })).toBe("jpLocale");
    expect(suggestedMethod(d({ looksJapanese: true, mtoolSupported: true }), null, { jpLocale: true })).toBe("mtool");
    expect(suggestedMethod(d({ looksJapanese: true, mtoolSupported: true }), null, { mtool: true })).toBeNull();
  });

  it("merges the stored flags with the read-only localStorage fallback", () => {
    expect(mergeDismissals(undefined, {})).toEqual({ jpLocale: false, mtool: false });
    expect(mergeDismissals({ jpLocale: true, mtool: false }, {})).toEqual({ jpLocale: true, mtool: false });
    expect(mergeDismissals(null, { mtool: true })).toEqual({ jpLocale: false, mtool: true });
  });
});
