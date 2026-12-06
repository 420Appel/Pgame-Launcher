import { describe, expect, it } from "vitest";
import { installParent, trimLocation } from "./mtoolInstall";

const DEF = "C:\\Users\\x\\AppData\\Local\\PgameLauncher\\tools";

describe("installParent", () => {
  it("uses the parent of a valid MTool folder", () => {
    expect(installParent("D:\\Tools\\MTool", true, DEF)).toBe("D:\\Tools");
    expect(installParent("D:\\Tools\\MTool\\", true, DEF)).toBe("D:\\Tools");
    expect(installParent("D:\\MTool", true, DEF)).toBe("D:\\");
  });
  it("falls back to the default", () => {
    expect(installParent(null, false, DEF)).toBe(DEF);
    expect(installParent("D:\\Tools\\MTool", false, DEF)).toBe(DEF);
    expect(installParent("D:\\Tools\\Other", true, DEF)).toBe(DEF);
  });
});

describe("installParent for Locale Emulator", () => {
  it("uses the parent of a valid LocaleEmulator folder", () => {
    expect(installParent("D:\\Tools\\LocaleEmulator", true, DEF, "localeemulator")).toBe("D:\\Tools");
    expect(installParent("D:\\Tools\\MTool", true, DEF, "localeemulator")).toBe(DEF);
  });
});

describe("trimLocation", () => {
  it("drops trailing separators", () => {
    expect(trimLocation(" D:\\Tools\\ ")).toBe("D:\\Tools");
    expect(trimLocation("D:\\")).toBe("D:");
  });
});
