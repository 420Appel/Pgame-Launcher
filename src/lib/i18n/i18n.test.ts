import { afterEach, describe, expect, it } from "vitest";
import { dictionaries, i18n, isLang, locale, setLang, t, tn } from "./index.svelte";
import { nl } from "./nl";

afterEach(() => setLang("nl"));

const placeholders = (s: string) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();

describe("t", () => {
  it("gives Dutch by default and English after setLang", () => {
    expect(i18n.lang).toBe("nl");
    expect(t("settings.title")).toBe("Instellingen");
    setLang("en");
    expect(t("settings.title")).toBe("Settings");
  });

  it("substitutes params", () => {
    expect(t("settings.scanReport", { added: 1, removed: 2, unchanged: 3, rescanned: 4 })).toBe(
      "Scan: 1 toegevoegd, 2 verwijderd, 3 ongewijzigd, 4 opnieuw gescand.",
    );
  });

  it("falls back to the key for unknown keys", () => {
    expect(t("bestaat.niet" as never)).toBe("bestaat.niet");
  });

  it("falls back to English when the key is missing in the current language", () => {
    const saved = dictionaries.nl;
    dictionaries.nl = { ...nl } as never;
    delete (dictionaries.nl as Record<string, string>)["settings.close"];
    expect(t("settings.close")).toBe("Close");
    dictionaries.nl = saved;
  });
});

describe("locale / lang", () => {
  it("maps languages to locales", () => {
    const map = { nl: "nl-NL", en: "en-GB" } as const;
    for (const [l, loc] of Object.entries(map)) {
      setLang(l as keyof typeof map);
      expect(locale()).toBe(loc);
    }
  });

  it("validates codes", () => {
    expect(isLang("en")).toBe(true);
    expect(isLang("fr")).toBe(false);
    expect(isLang("de")).toBe(false);
    expect(isLang(null)).toBe(false);
  });
});

describe("tn", () => {
  it("picks one/other per language rules", () => {
    // No real plural key in task 1: test via a temporary dictionary.
    const saved = { nl: dictionaries.nl, en: dictionaries.en };
    dictionaries.nl = { ...nl, "x_one": "{n} versie", "x_other": "{n} versies" } as never;
    dictionaries.en = { ...(saved.en as object), "x_one": "{n} version", "x_other": "{n} versions" } as never;
    expect(tn("x" as never, 1)).toBe("1 versie");
    expect(tn("x" as never, 2)).toBe("2 versies");
    setLang("en");
    expect(tn("x" as never, 1)).toBe("1 version");
    expect(tn("x" as never, 0)).toBe("0 versions");
    dictionaries.nl = saved.nl;
    dictionaries.en = saved.en;
  });
});

describe("placeholder substitution", () => {
  it("is single-pass: values are never re-scanned", () => {
    const saved = dictionaries.en;
    dictionaries.en = { ...(saved as object), "x.sub": "{a} and {b} {c}" } as never;
    setLang("en");
    expect(t("x.sub" as never, { a: "{b}", b: 2 })).toBe("{b} and 2 {c}");
    dictionaries.en = saved;
  });
});

describe("dictionary parity", () => {
  const base = Object.keys(nl).sort();
  for (const [lang, dict] of Object.entries(dictionaries)) {
    it(`${lang} has exactly the keys and placeholders of nl`, () => {
      const d = dict as Record<string, string>;
      expect(Object.keys(d).sort()).toEqual(base);
      for (const k of base) {
        expect(placeholders(d[k]), `${lang}:${k}`).toEqual(placeholders((nl as Record<string, string>)[k]));
      }
    });
  }
});
