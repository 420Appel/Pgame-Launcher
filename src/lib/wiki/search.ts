import { plainText } from "./markup";
import type { Article, Block, Section } from "./types";

export type Hit = { article: Article; section: Section | null; snippet: string };

/** All readable text of a block, without markup. */
export function blockText(b: Block): string[] {
  if ("p" in b) return [plainText(b.p)];
  if ("tip" in b) return [plainText(b.tip)];
  if ("warn" in b) return [plainText(b.warn)];
  if ("tree" in b) return [b.tree];
  if ("steps" in b) return b.steps.map(plainText);
  if ("list" in b) return b.list.map(plainText);
  if ("buttons" in b) return b.buttons.map(([l, d]) => `${plainText(l)}: ${plainText(d)}`);
  return [b.table.head.join(" "), ...b.table.rows.map((r) => r.map(plainText).join(" "))];
}

function words(q: string): string[] {
  return q.toLowerCase().split(/\s+/).filter(Boolean);
}

function snippetFor(lines: string[], ws: string[]): string {
  const line = lines.find((l) => ws.some((w) => l.toLowerCase().includes(w))) ?? lines[0] ?? "";
  const at = Math.max(0, line.toLowerCase().indexOf(ws.find((w) => line.toLowerCase().includes(w)) ?? ""));
  const start = Math.max(0, at - 50);
  const cut = line.slice(start, start + 160);
  return (start > 0 ? "…" : "") + cut + (start + 160 < line.length ? "…" : "");
}

/**
 * Searches per section: all words must occur in the article's title/summary plus the
 * section. Title hits first. Empty query = no hits.
 */
export function searchWiki(articles: Article[], query: string, max = 40): Hit[] {
  const ws = words(query);
  if (ws.length === 0) return [];
  const scored: { hit: Hit; score: number }[] = [];
  for (const a of articles) {
    const head = `${a.title} ${a.summary}`.toLowerCase();
    if (ws.every((w) => head.includes(w))) {
      scored.push({ hit: { article: a, section: null, snippet: a.summary }, score: 3 });
    }
    for (const s of a.sections) {
      const lines = [s.heading, ...s.blocks.flatMap(blockText)];
      const hay = `${head} ${lines.join(" ")}`.toLowerCase();
      if (!ws.every((w) => hay.includes(w))) continue;
      const inHeading = ws.some((w) => s.heading.toLowerCase().includes(w));
      scored.push({ hit: { article: a, section: s, snippet: snippetFor(lines.slice(1), ws) }, score: inHeading ? 2 : 1 });
    }
  }
  return scored
    .sort((x, y) => y.score - x.score)
    .slice(0, max)
    .map((x) => x.hit);
}

/** All [[link]] targets that do not exist (for the content test). */
export function brokenLinks(articles: Article[]): string[] {
  const ids = new Map(articles.map((a) => [a.id, new Set(a.sections.map((s) => s.id))]));
  const bad: string[] = [];
  const check = (text: string, where: string) => {
    for (const m of text.matchAll(/\[\[([\w-]+)(?:#([\w-]+))?(?:\|[^\]]+)?\]\]/g)) {
      const secs = ids.get(m[1]);
      if (!secs || (m[2] && !secs.has(m[2]))) bad.push(`${where}: ${m[0]}`);
    }
  };
  for (const a of articles) {
    check(a.summary, a.id);
    for (const s of a.sections) {
      for (const b of s.blocks) {
        const raw =
          "p" in b ? [b.p] : "tip" in b ? [b.tip] : "warn" in b ? [b.warn] : "tree" in b ? [] :
          "steps" in b ? b.steps : "list" in b ? b.list : "buttons" in b ? b.buttons.flat() : b.table.rows.flat();
        raw.forEach((r) => check(r, `${a.id}#${s.id}`));
      }
    }
  }
  return bad;
}
