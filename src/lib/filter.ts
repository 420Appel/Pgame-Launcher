import type { GameSummary } from "./api";
import { knownTagSet, matches, newestAdded, parseQuery } from "./search";

export type SortKey = "name" | "lastPlayed" | "added" | "released" | "rating";

const knownCache = new WeakMap<GameSummary[], Set<string>>();

const byName = (a: GameSummary, b: GameSummary) => a.title.toLowerCase().localeCompare(b.title.toLowerCase());

export function filterGames(
  games: GameSummary[], query: string, sort: SortKey, nowSecs = Math.floor(Date.now() / 1000),
): GameSummary[] {
  let known = knownCache.get(games);
  if (!known) { known = knownTagSet(games); knownCache.set(games, known); }
  const q = parseQuery(query, known);
  const out = games.filter((g) => matches(g, q, nowSecs));
  switch (sort) {
    case "name":
      out.sort(byName);
      break;
    case "lastPlayed":
      out.sort((a, b) => {
        if (a.lastPlayed === null && b.lastPlayed === null) return 0;
        if (a.lastPlayed === null) return 1;
        if (b.lastPlayed === null) return -1;
        return b.lastPlayed - a.lastPlayed;
      });
      break;
    case "added":
      out.sort((a, b) => newestAdded(b) - newestAdded(a));
      break;
    case "released":
      out.sort((a, b) => {
        if (a.released === b.released) return byName(a, b);
        if (a.released === null) return 1;
        if (b.released === null) return -1;
        return a.released < b.released ? 1 : -1;
      });
      break;
    case "rating":
      out.sort((a, b) => {
        if (a.rating === b.rating) return byName(a, b);
        if (a.rating === null) return 1;
        if (b.rating === null) return -1;
        return b.rating - a.rating;
      });
      break;
  }
  return out;
}
