import { describe, expect, it } from "vitest";
import type { VersionInfo } from "./api";
import { relativeTime, versionName } from "./format";

const v = (version: string | null, label: string | null) => ({ version, label }) as VersionInfo;

describe("versionName", () => {
  it("versie + label", () => expect(versionName(v("1.2", "uncensored"))).toBe("1.2 · uncensored"));
  it("alleen versie", () => expect(versionName(v("1.2", null))).toBe("1.2"));
  it("standaard", () => expect(versionName(v(null, null))).toBe("Standaard"));
});

describe("relativeTime", () => {
  const now = 1_000_000 * 1000;
  it("nooit / zojuist", () => {
    expect(relativeTime(null, now)).toBe("Nooit");
    expect(relativeTime(1_000_000 - 10, now)).toBe("zojuist");
  });
  it("minuten, uren, gisteren, dagen", () => {
    expect(relativeTime(1_000_000 - 300, now)).toBe("5 min. geleden");
    expect(relativeTime(1_000_000 - 3 * 3600, now)).toBe("3 uur geleden");
    expect(relativeTime(1_000_000 - 30 * 3600, now)).toBe("gisteren");
    expect(relativeTime(1_000_000 - 5 * 86400, now)).toBe("5 dagen geleden");
  });
});
