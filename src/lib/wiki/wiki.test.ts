import { describe, expect, it } from "vitest";
import { parseInline, plainText } from "./markup";
import { brokenLinks, searchWiki } from "./search";
import { ARTICLES } from "./content";
import type { Article } from "./types";

describe("parseInline", () => {
  it("splits bold, code, buttons and links", () => {
    const segs = parseInline("Click {{▶ Play}} in **bold** at `C:\\x [y]` see [[import#queue|the queue]] or [[faq]].", (id) =>
      id === "faq" ? "FAQ" : undefined);
    expect(segs).toEqual([
      { kind: "text", text: "Click " },
      { kind: "button", text: "▶ Play" },
      { kind: "text", text: " in " },
      { kind: "bold", text: "bold" },
      { kind: "text", text: " at " },
      { kind: "code", text: "C:\\x [y]" },
      { kind: "text", text: " see " },
      { kind: "link", text: "the queue", article: "import", section: "queue" },
      { kind: "text", text: " or " },
      { kind: "link", text: "FAQ", article: "faq", section: null },
      { kind: "text", text: "." },
    ]);
  });

  it("plain text without markup", () => {
    expect(plainText("a **b** {{c}} [[x|d]]")).toBe("a b c d");
  });
});

const sample: Article[] = [
  { id: "a", icon: "1", title: "Import", summary: "Add games", group: "g",
    sections: [{ id: "s1", heading: "Passwords", blocks: [{ p: "Enter the archive password and press {{Unlock}}." }] }] },
  { id: "b", icon: "2", title: "Other", summary: "Link to [[a#s1]] and [[nope]]", group: "g",
    sections: [{ id: "s2", heading: "X", blocks: [{ buttons: [["Unlock", "see [[a#missing|here]]"]] }] }] },
];

describe("searchWiki", () => {
  it("finds sections where all words occur", () => {
    const hits = searchWiki(sample, "archive password");
    expect(hits.map((h) => h.section?.id)).toEqual(["s1"]);
    expect(hits[0].snippet).toContain("password");
  });
  it("empty query gives nothing", () => expect(searchWiki(sample, "  ")).toEqual([]));
  it("title hits come first", () => expect(searchWiki(sample, "import")[0].section).toBeNull());
});

describe("brokenLinks", () => {
  it("reports missing articles and sections", () => {
    expect(brokenLinks(sample)).toEqual(["b: [[nope]]", "b#s2: [[a#missing|here]]"]);
  });
});

describe("wiki content", () => {
  it("has articles", () => expect(ARTICLES.length).toBeGreaterThan(5));
  it("has unique article ids and section ids", () => {
    const ids = ARTICLES.map((a) => a.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const a of ARTICLES) {
      const s = a.sections.map((x) => x.id);
      expect(new Set(s).size, a.id).toBe(s.length);
    }
  });
  it("has no broken links", () => expect(brokenLinks(ARTICLES)).toEqual([]));
  it("keeps groups contiguous", () => {
    const seen: string[] = [];
    for (const a of ARTICLES) if (seen.at(-1) !== a.group) seen.push(a.group);
    expect(new Set(seen).size).toBe(seen.length);
  });
});
