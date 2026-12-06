import type { Engine, GameSummary } from "./api";
import { ENGINE_NAMES } from "./format";
import { siteName } from "./meta";

export type Status = "new" | "played" | "never" | "update" | "attention" | "noF95";
export type Op = "tag" | "dev" | "engine" | "source" | "status";
export interface Token { neg: boolean; op: Op | null; value: string; raw: string }
export interface Query {
  words: string[]; notWords: string[]; tags: string[]; notTags: string[];
  devs: string[]; notDevs: string[]; engines: string[]; notEngines: string[];
  sources: string[]; notSources: string[]; statuses: Status[]; notStatuses: Status[];
}

/** A game counts as new if its newest version was added within this number of days. */
export const NEW_DAYS = 14;

/** Search normalization: lowercase, without accents, whitespace and punctuation (' ’ - _ . : · ! ? ,). */
export function norm(s: string): string {
  return s
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "")
    .normalize("NFKC")
    .toLowerCase()
    .replace(/[\s'’\-_.:·!?,]+/g, "");
}

export const TAG_ALIASES: Record<string, string> = {
  "big tits": "big breasts",
  "big boobs": "big breasts",
  "large breasts": "big breasts",
  "netorare": "ntr",
  "cheating": "ntr",
  "futa": "futanari",
  "anal sex": "anal",
  "oral sex": "oral",
};

/** Key of a tag: lowercase, trimmed, aliases resolved. */
export function canonicalTag(tag: string): string {
  const k = tag.toLowerCase().replace(/\s+/g, " ").trim();
  return Object.hasOwn(TAG_ALIASES, k) ? TAG_ALIASES[k] : k;
}

const OPS: Record<string, Op> = {
  tag: "tag", tags: "tag",
  dev: "dev", developer: "dev", ontwikkelaar: "dev",
  engine: "engine",
  source: "source", bron: "source",
  status: "status",
};

const STATUS_ALIASES: Record<string, Status> = {
  new: "new", nieuw: "new",
  played: "played", gespeeld: "played",
  never: "never", nooit: "never", unplayed: "never", ongespeeld: "never",
  update: "update",
  attention: "attention", aandacht: "attention",
  nof95: "noF95", geenf95: "noF95",
};

export function statusOf(v: string): Status | undefined {
  const k = v.trim().toLowerCase();
  return Object.hasOwn(STATUS_ALIASES, k) ? STATUS_ALIASES[k] : undefined;
}

export function tokenize(q: string): Token[] {
  const out: Token[] = [];
  const n = q.length;
  let i = 0;
  while (i < n) {
    if (/\s/.test(q[i])) { i++; continue; }
    const start = i;
    let neg = false;
    if (q[i] === "-") { neg = true; i++; }
    let op: Op | null = null;
    const pm = /^([A-Za-z]+):/.exec(q.slice(i));
    if (pm) {
      const ok = pm[1].toLowerCase();
      const o = Object.hasOwn(OPS, ok) ? OPS[ok] : undefined;
      if (o) { op = o; i += pm[0].length; }
    }
    let value: string;
    if (q[i] === '"') {
      const end = q.indexOf('"', i + 1);
      value = end === -1 ? q.slice(i + 1) : q.slice(i + 1, end);
      i = end === -1 ? n : end + 1;
    } else {
      let j = i;
      while (j < n && !/\s/.test(q[j])) j++;
      value = q.slice(i, j);
      i = j;
    }
    const raw = q.slice(start, i);
    if (op === "status" && !statusOf(value)) {
      // Unknown status: just treat it as a word.
      if (value.trim() === "") continue;
      out.push({ neg, op: null, value: "status:" + value, raw });
      continue;
    }
    value = value.trim();
    if (value === "") continue;
    out.push({ neg, op, value, raw });
  }
  return out;
}

/** Values that are empty after normalization (only punctuation) are ignored. */
function pushNorm(list: string[], v: string): void {
  const n = norm(v);
  if (n !== "") list.push(n);
}

export function parseQuery(q: string, knownTags: Set<string>): Query {
  const r: Query = {
    words: [], notWords: [], tags: [], notTags: [], devs: [], notDevs: [], engines: [], notEngines: [],
    sources: [], notSources: [], statuses: [], notStatuses: [],
  };
  for (const t of tokenize(q)) {
    switch (t.op) {
      case "tag": (t.neg ? r.notTags : r.tags).push(canonicalTag(t.value)); break;
      case "dev": pushNorm(t.neg ? r.notDevs : r.devs, t.value); break;
      case "engine": pushNorm(t.neg ? r.notEngines : r.engines, t.value); break;
      case "source": pushNorm(t.neg ? r.notSources : r.sources, t.value); break;
      case "status": (t.neg ? r.notStatuses : r.statuses).push(statusOf(t.value) as Status); break;
      default: {
        if (t.neg) {
          const c = canonicalTag(t.value);
          if (knownTags.has(c)) r.notTags.push(c);
          else pushNorm(r.notWords, t.value);
        } else {
          pushNorm(r.words, t.value);
        }
      }
    }
  }
  return r;
}

/** Put the value in quotes if it contains whitespace. */
export function quoteValue(v: string): string {
  return /\s/.test(v) ? `"${v.replace(/"/g, "")}"` : v;
}

export function newestAdded(g: GameSummary): number {
  return g.versions.reduce((m, v) => Math.max(m, v.addedAt), 0);
}

export function isNewGame(g: GameSummary, nowSecs: number): boolean {
  if (g.lastPlayed !== null) return false;
  const a = newestAdded(g);
  return a > 0 && nowSecs - a <= NEW_DAYS * 86400;
}

/** Distinct engines of all versions, the default version first. */
export function gameEngines(g: GameSummary): Engine[] {
  const vs = [...g.versions].sort((a, b) => Number(b.id === g.defaultVersionId) - Number(a.id === g.defaultVersionId));
  const out: Engine[] = [];
  for (const v of vs) if (!out.includes(v.engine)) out.push(v.engine);
  return out;
}

export function hasStatus(g: GameSummary, s: Status, nowSecs: number): boolean {
  switch (s) {
    case "new": return isNewGame(g, nowSecs);
    case "played": return g.lastPlayed !== null;
    case "never": return g.lastPlayed === null;
    case "update": return g.update !== null;
    case "attention": return g.needsAttention;
    case "noF95": return !g.hasF95;
  }
}

interface Index { hay: string; tags: Set<string>; dev: string; engines: string[]; sources: string[] }
const indexCache = new WeakMap<GameSummary, Index>();

function indexOf(g: GameSummary): Index {
  let ix = indexCache.get(g);
  if (ix) return ix;
  const engines = gameEngines(g).flatMap((e) => (e === "unknown" ? [] : [norm(e), norm(ENGINE_NAMES[e] ?? e)]));
  const sources = g.sources.flatMap((s) => [norm(s), norm(siteName(s))]);
  const dev = norm(g.developer ?? "");
  const tags = new Set(g.tags.map(canonicalTag));
  const hay = [g.title, ...g.altTitles, g.developer ?? "", ...g.tags].map(norm)
    .concat(engines, sources).join("\u0001");
  ix = { hay, tags, dev, engines, sources };
  indexCache.set(g, ix);
  return ix;
}

export function matches(g: GameSummary, q: Query, nowSecs: number): boolean {
  const ix = indexOf(g);
  const anySub = (list: string[], needle: string) => list.some((x) => x.includes(needle));
  for (const w of q.words) if (!ix.hay.includes(w)) return false;
  for (const w of q.notWords) if (ix.hay.includes(w)) return false;
  for (const t of q.tags) if (!ix.tags.has(t)) return false;
  for (const t of q.notTags) if (ix.tags.has(t)) return false;
  for (const d of q.devs) if (!ix.dev.includes(d)) return false;
  for (const d of q.notDevs) if (ix.dev.includes(d)) return false;
  for (const e of q.engines) if (!anySub(ix.engines, e)) return false;
  for (const e of q.notEngines) if (anySub(ix.engines, e)) return false;
  for (const s of q.sources) if (!anySub(ix.sources, s)) return false;
  for (const s of q.notSources) if (anySub(ix.sources, s)) return false;
  for (const s of q.statuses) if (!hasStatus(g, s, nowSecs)) return false;
  for (const s of q.notStatuses) if (hasStatus(g, s, nowSecs)) return false;
  return true;
}

/** Canonical tag keys of all games (for the distinction between `-tag` and `-word`). */
export function knownTagSet(games: GameSummary[]): Set<string> {
  const s = new Set<string>();
  for (const g of games) for (const t of g.tags) s.add(canonicalTag(t));
  return s;
}
