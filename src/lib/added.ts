import type { GameSummary, JobView, MetaBrief, PlacedGame } from "./api";
import type { Key } from "./i18n/nl";
import { t } from "./i18n/index.svelte";
import { fileName, gameFolderName } from "./importer";

export interface Candidate { value: string; gameId: number | null }

/** The game whose download page the user just opened (< 24 h ago) comes first. */
export function orderCandidates<T extends { gameId: number | null }>(
  candidates: T[],
  hintId: number | null,
): (T & { hinted: boolean })[] {
  const marked = candidates.map((c) => ({ ...c, hinted: hintId !== null && c.gameId === hintId }));
  if (!marked.some((c) => c.hinted)) return marked;
  return [...marked.filter((c) => c.hinted), ...marked.filter((c) => !c.hinted)];
}

export interface RecentGame { title: string; gameFolder: string; gameId: number | null }

const RECENT_MAX = 20;

/** The games from the last 20 finished jobs, newest first, each game once. */
export function recentAdded(jobs: JobView[], games: GameSummary[]): RecentGame[] {
  const done = jobs.filter((j) => j.state === "done").sort((a, b) => b.updatedAt - a.updatedAt).slice(0, RECENT_MAX);
  const out: RecentGame[] = [];
  const seen = new Set<string>();
  for (const j of done) {
    for (const p of j.result?.placed ?? []) {
      const key = fileName(p.gameFolder).toLowerCase();
      if (seen.has(key)) continue;
      seen.add(key);
      const g = games.find((x) => gameFolderName(x).toLowerCase() === key) ?? games.find((x) => x.title.toLowerCase() === p.title.toLowerCase());
      out.push({ title: p.title, gameFolder: p.gameFolder, gameId: g?.id ?? null });
    }
  }
  return out.slice(0, RECENT_MAX);
}

/** i18n key of the metadata state: busy, otherwise the stored status. */
export function briefLabelKey(b: MetaBrief | undefined): Key {
  if (b && (b.queued || b.running)) return "import.meta.busy";
  switch (b?.state) {
    case "linked": return "meta.status.linked";
    case "needsChoice": return "meta.status.needsChoice";
    case "notFound": return "meta.status.notFound";
    case "error": return "meta.status.error";
    default: return "meta.status.none";
  }
}

/** "New version of X: a → b" for a new version of an existing game, otherwise null. */
export function versionChangeText(p: Pick<PlacedGame, "title" | "versionFolder" | "newGame" | "previousVersion">): string | null {
  if (p.newGame || !p.previousVersion) return null;
  return t("import.newVersion", { title: p.title, previous: p.previousVersion, next: p.versionFolder });
}
