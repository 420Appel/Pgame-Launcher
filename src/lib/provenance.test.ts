import { describe, expect, it } from "vitest";
import { extraRows, fieldSourceLabel, sourcesOfTag } from "./provenance";
import type { MetaExtra } from "./api";
import { en } from "./i18n/en";
import { nl } from "./i18n/nl";

const empty: MetaExtra = { publisher: null, released: null, rating: null, ageRating: null, altTitles: [], externalIds: {}, hasLogo: false, hasHero: false };

describe("extraRows", () => {
  it("toont niets zonder waarden", () => {
    expect(extraRows(empty, "aanwezig")).toEqual([]);
    expect(extraRows(null, "aanwezig")).toEqual([]);
  });
  it("geeft elk gevuld veld een regel met de herkomstsleutel", () => {
    const rows = extraRows(
      { publisher: " Uitgever ", released: "2020-01-02", rating: 0, ageRating: "R18", altTitles: ["A", "B"],
        externalIds: { vndb: "v1", egs: "22" }, hasLogo: true, hasHero: true },
      "aanwezig",
    );
    expect(rows.map((r) => r.field)).toEqual([
      "publisher", "released", "rating", "ageRating", "altTitles", "externalIds.egs", "externalIds.vndb", "logo", "hero",
    ]);
    expect(rows[0].value).toBe("Uitgever");
    expect(rows[2].value).toBe("0/100");
    expect(rows[4].value).toBe("A · B");
    expect(rows[5].labelArgs).toEqual({ key: "egs" });
    expect(rows[7].value).toBe("aanwezig");
  });
  it("heeft vertalingen in nl en en", () => {
    for (const k of ["info.publisher", "info.released", "info.rating", "info.ageRating", "info.altTitles", "info.externalId", "info.logo", "info.hero", "info.present"] as const) {
      expect(nl).toHaveProperty(k);
      expect(en).toHaveProperty(k);
    }
  });
});

describe("fieldSourceLabel", () => {
  it("geeft de site van het veld", () => {
    expect(fieldSourceLabel("description", { description: "vndb" })).toBe("vndb");
  });
  it("geeft null zonder herkomst", () => {
    expect(fieldSourceLabel("developer", { description: "vndb" })).toBeNull();
    expect(fieldSourceLabel("developer", {})).toBeNull();
  });
  it("kent externe id's als externalIds.<sleutel>", () => {
    expect(fieldSourceLabel("externalIds.egs", { "externalIds.egs": "egs" })).toBe("egs");
  });
});

describe("sourcesOfTag", () => {
  const ts = { vndb: ["Romance", "Fantasy"], otomi: ["romance"], dlsite: ["Comedy"] };
  it("zoekt hoofdletterongevoelig, in de volgorde van de map", () => {
    expect(sourcesOfTag("ROMANCE", ts)).toEqual(["vndb", "otomi"]);
  });
  it("geeft leeg voor een onbekende tag", () => {
    expect(sourcesOfTag("Horror", ts)).toEqual([]);
    expect(sourcesOfTag("x", {})).toEqual([]);
  });
});
