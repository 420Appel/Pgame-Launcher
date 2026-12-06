import { describe, expect, it } from "vitest";
import { nl } from "./i18n/nl";
import {
  confidenceClass, confidenceKey, createThumbLoader, descriptionParagraphs, isLinkable, isUserEdited, lightboxStep, siteErrorLine,
  parseTags, siteName, stateKey, tagsToText, updateLabel, versionLabel,
} from "./meta";

describe("labels", () => {
  it("maps confidence and state to existing keys", () => {
    for (const c of ["sure", "likely", "unlikely"] as const) expect(nl).toHaveProperty([confidenceKey(c)]);
    for (const s of [null, "linked", "needsChoice", "notFound", "error"] as const) expect(nl).toHaveProperty([stateKey(s)]);
    expect(confidenceKey("sure")).toBe("meta.conf.sure");
    expect(confidenceClass("likely")).toBe("likely");
  });
  it("names sites", () => {
    expect(siteName("f95")).toBe("F95Zone");
    expect(siteName("nieuw")).toBe("nieuw");
  });
});

describe("descriptionParagraphs", () => {
  it("splits on blank lines and keeps single line breaks", () => {
    expect(descriptionParagraphs("Een\nTwee\n\n  Drie  \r\n\r\n\n\nVier")).toEqual(["Een\nTwee", "Drie", "Vier"]);
  });
  it("handles empty input", () => {
    expect(descriptionParagraphs(null)).toEqual([]);
    expect(descriptionParagraphs("  \n\n ")).toEqual([]);
  });
  it("leaves markup as plain text", () => {
    expect(descriptionParagraphs("<b>x</b>")).toEqual(["<b>x</b>"]);
  });
});

describe("tags", () => {
  it("parses, trims and dedupes", () => {
    expect(parseTags("RPG, Fantasy;  rpg\n  Big   Boobs ,,")).toEqual(["RPG", "Fantasy", "Big Boobs"]);
    expect(parseTags("")).toEqual([]);
  });
  it("round-trips", () => {
    expect(parseTags(tagsToText(["a b", "c"]))).toEqual(["a b", "c"]);
  });
});

describe("misc helpers", () => {
  it("userEdited is case-insensitive", () => {
    expect(isUserEdited(["Description"], "description")).toBe(true);
    expect(isUserEdited(["tags"], "developer")).toBe(false);
  });
  it("accepts only https links", () => {
    expect(isLinkable(" https://otomi-games.com/x ")).toBe(true);
    expect(isLinkable("http://a.test/x")).toBe(false);
    expect(isLinkable("javascript:alert(1)")).toBe(false);
    expect(isLinkable("file:///c:/x")).toBe(false);
    expect(isLinkable("otomi-games.com")).toBe(false);
  });
  it("formats a per-site search error without the code prefix", () => {
    expect(siteErrorLine({ site: "f95", message: "[LOGIN_REQUIRED] Log in" })).toBe("F95Zone: Log in");
    expect(siteErrorLine({ site: "x", message: "Fout" })).toBe("x: Fout");
  });
  it("steps through the lightbox with wrap-around", () => {
    expect(lightboxStep(0, 3, "ArrowLeft")).toBe(2);
    expect(lightboxStep(2, 3, "ArrowRight")).toBe(0);
    expect(lightboxStep(1, 3, "Home")).toBe(0);
    expect(lightboxStep(1, 3, "End")).toBe(2);
    expect(lightboxStep(1, 3, "x")).toBe(1);
    expect(lightboxStep(1, 0, "ArrowRight")).toBe(0);
  });
  it("formats versions", () => {
    expect(versionLabel("1.2")).toBe("v1.2");
    expect(versionLabel("v1.2")).toBe("v1.2");
  });
});

describe("createThumbLoader cancel", () => {
  it("stops fetching queued urls once cancelled", async () => {
    let stop = false;
    const seen: string[] = [];
    const load = createThumbLoader(async (u) => { seen.push(u); stop = true; return u; }, () => stop);
    const r = await Promise.all([load("a"), load("b"), load("c")]);
    expect(seen).toEqual(["a"]);
    expect(r).toEqual(["a", null, null]);
  });
});

describe("createThumbLoader", () => {
  it("fetches sequentially, caches and turns failures into null", async () => {
    const order: string[] = [];
    let active = 0;
    let maxActive = 0;
    const load = createThumbLoader(async (u) => {
      active++;
      maxActive = Math.max(maxActive, active);
      order.push(u);
      await Promise.resolve();
      active--;
      if (u === "bad") throw new Error("x");
      return `data:${u}`;
    });
    const r = await Promise.all([load("a"), load("bad"), load("b"), load("a")]);
    expect(r).toEqual(["data:a", null, "data:b", "data:a"]);
    expect(order).toEqual(["a", "bad", "b"]);
    expect(maxActive).toBe(1);
    expect(await load("bad")).toBeNull();
    expect(order).toHaveLength(3);
  });
});

describe("updateLabel", () => {
  const t = (key: "update.newer" | "update.newerNoLocal" | "update.different", params: Record<string, string>) =>
    key === "update.newer"
      ? `Update beschikbaar: ${params.version} (jij: ${params.local})`
      : key === "update.newerNoLocal"
        ? `Update beschikbaar: ${params.version}`
        : `Andere versie op ${params.site}: ${params.version}`;
  it("newer", () => {
    expect(updateLabel({ kind: "newer", version: "0.6", local: "v0.5", site: "f95" }, t)).toBe("Update beschikbaar: v0.6 (jij: v0.5)");
  });
  it("newer without a local version has no '(jij: ?)'", () => {
    expect(updateLabel({ kind: "newer", version: "0.6", local: null, site: "f95" }, t)).toBe("Update beschikbaar: v0.6");
  });
  it("different", () => {
    expect(updateLabel({ kind: "different", version: "Ep.2 P3", local: null, site: "f95" }, t)).toBe("Andere versie op F95Zone: Ep.2 P3");
  });
});
