import type { GameSummary } from "./api";
import { engineName } from "./format";
import { t } from "./i18n/index.svelte";
import { siteName } from "./meta";
import {
  canonicalTag, gameEngines, hasStatus, norm, quoteValue, statusOf, tokenize, type Op, type Status, type Token,
} from "./search";

export type ChipState = "include" | "exclude" | "off";
export interface Count { key: string; label: string; count: number }

const byCountThenLabel = (a: Count, b: Count) => b.count - a.count || a.label.localeCompare(b.label);

export function tagCounts(games: GameSummary[]): Count[] {
  const map = new Map<string, { count: number; spellings: Map<string, number> }>();
  for (const g of games) {
    const seen = new Set<string>();
    for (const raw of g.tags) {
      const label = raw.replace(/\s+/g, " ").trim();
      if (label === "") continue;
      const key = canonicalTag(label);
      let e = map.get(key);
      if (!e) { e = { count: 0, spellings: new Map() }; map.set(key, e); }
      e.spellings.set(label, (e.spellings.get(label) ?? 0) + 1);
      if (!seen.has(key)) { seen.add(key); e.count++; }
    }
  }
  const out: Count[] = [];
  for (const [key, e] of map) {
    let label = key, best = -1;
    for (const [s, n] of e.spellings) {
      if (n > best || (n === best && s.localeCompare(label) < 0)) { label = s; best = n; }
    }
    out.push({ key, label, count: e.count });
  }
  return out.sort(byCountThenLabel);
}

function simpleCounts(games: GameSummary[], keys: (g: GameSummary) => string[], label: (k: string) => string): Count[] {
  const map = new Map<string, number>();
  for (const g of games) for (const k of new Set(keys(g))) map.set(k, (map.get(k) ?? 0) + 1);
  return [...map].map(([key, count]) => ({ key, label: label(key), count })).sort(byCountThenLabel);
}

export function engineCounts(games: GameSummary[]): Count[] {
  return simpleCounts(games, (g) => gameEngines(g).filter((e) => e !== "unknown"), (k) => engineName(k as never));
}

export function sourceCounts(games: GameSummary[]): Count[] {
  return simpleCounts(games, (g) => g.sources, siteName);
}

const STATUS_ORDER: Status[] = ["new", "played", "never", "update", "attention", "noF95"];
const STATUS_LABEL: Record<Status, Parameters<typeof t>[0]> = {
  new: "filter.status.new", played: "filter.status.played", never: "filter.status.never",
  update: "filter.status.update", attention: "filter.status.attention", noF95: "filter.status.noF95",
};
/** Dutch value written into the search query (Dutch is the source language). */
const STATUS_WRITE: Record<Status, string> = {
  new: "nieuw", played: "gespeeld", never: "nooit", update: "update", attention: "aandacht", noF95: "geenf95",
};

export function statusLabel(s: Status): string {
  return t(STATUS_LABEL[s]);
}

/** All statuses in a fixed order, also with count 0. */
export function statusCounts(games: GameSummary[], nowSecs: number): Count[] {
  return STATUS_ORDER.map((s) => ({
    key: s, label: statusLabel(s), count: games.reduce((n, g) => n + (hasStatus(g, s, nowSecs) ? 1 : 0), 0),
  }));
}

function sameTarget(tok: Token, op: Op, key: string, knownTags?: Set<string>): boolean {
  // A bare `-ntr` is a tag exclusion if ntr is a known tag (see parseQuery).
  if (tok.op === null) {
    return op === "tag" && tok.neg && !!knownTags && knownTags.has(canonicalTag(tok.value))
      && canonicalTag(tok.value) === canonicalTag(key);
  }
  if (tok.op !== op) return false;
  switch (op) {
    case "tag": return canonicalTag(tok.value) === canonicalTag(key);
    case "status": return statusOf(tok.value) === key;
    case "dev": return norm(tok.value) === norm(key);
    case "engine": return norm(tok.value) === norm(key) || norm(tok.value) === norm(engineName(key as never));
    case "source": return norm(tok.value) === norm(key) || norm(tok.value) === norm(siteName(key));
  }
}

export function chipState(query: string, op: Op, key: string, knownTags?: Set<string>): ChipState {
  let state: ChipState = "off";
  for (const tok of tokenize(query)) {
    if (!sameTarget(tok, op, key, knownTags)) continue;
    if (tok.neg) return "exclude";
    state = "include";
  }
  return state;
}

export function cycleChip(query: string, op: Op, key: string, knownTags?: Set<string>): string {
  const cur = chipState(query, op, key, knownTags);
  const kept = tokenize(query).filter((tok) => !sameTarget(tok, op, key, knownTags)).map((tok) => tok.raw);
  if (cur === "exclude") return kept.join(" ");
  const value = quoteValue(op === "status" ? STATUS_WRITE[key as Status] ?? key : key);
  kept.push(`${cur === "include" ? "-" : ""}${op}:${value}`);
  return kept.join(" ");
}

export function removeToken(query: string, index: number): string {
  const toks = tokenize(query);
  if (index < 0 || index >= toks.length) return query;
  return toks.filter((_, i) => i !== index).map((tok) => tok.raw).join(" ");
}

export interface Chip { index: number; label: string; neg: boolean; op: Op | null }

export function activeChips(query: string): Chip[] {
  const out: Chip[] = [];
  tokenize(query).forEach((tok, index) => {
    if (tok.op === null) return;
    const label = tok.op === "status" ? statusLabel(statusOf(tok.value) as Status) : tok.value;
    out.push({ index, label, neg: tok.neg, op: tok.op });
  });
  return out;
}
