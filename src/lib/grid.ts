// Pure grid, focus and home helper functions for the Ubiquity layout.
import type { GameSummary } from "./api";
import { newestAdded } from "./search";

/** Number of columns that fit in `width` (at least 1). */
export function gridColumns(width: number, minTile: number, gap: number): number {
  const tile = Math.max(1, minTile);
  const n = Math.floor((width + gap) / (tile + gap));
  return Number.isFinite(n) ? Math.max(1, n) : 1;
}

export interface Range { firstRow: number; lastRow: number; start: number; end: number }

/** Visible rows and item range (end exclusive) of a virtual grid. */
export function visibleRange(
  scrollTop: number, viewportH: number, rowH: number, cols: number, total: number, overscan = 2,
): Range {
  const c = cols > 0 ? Math.floor(cols) : 1;
  const h = rowH > 0 ? rowH : 1;
  if (total <= 0) return { firstRow: 0, lastRow: -1, start: 0, end: 0 };
  const totalRows = Math.ceil(total / c);
  const top = Math.max(0, scrollTop);
  const firstRow = Math.min(totalRows - 1, Math.max(0, Math.floor(top / h) - overscan));
  const lastRow = Math.min(totalRows - 1, Math.floor((top + viewportH) / h) + overscan);
  return { firstRow, lastRow, start: firstRow * c, end: Math.min(total, (lastRow + 1) * c) };
}

export type NavKey =
  "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End" | "PageUp" | "PageDown";

/** New focus index after a key press; clamped, -1 for an empty list. */
export function moveFocus(index: number, key: NavKey, cols: number, total: number, pageRows = 3): number {
  if (total <= 0) return -1;
  const c = cols > 0 ? Math.floor(cols) : 1;
  const last = total - 1;
  const i = Math.min(last, Math.max(0, index));
  const clamp = (n: number) => Math.min(last, Math.max(0, n));
  switch (key) {
    case "ArrowLeft": return clamp(i - 1);
    case "ArrowRight": return clamp(i + 1);
    case "ArrowUp": return i - c >= 0 ? i - c : i;
    case "ArrowDown": return clamp(i + c);
    case "Home": return 0;
    case "End": return last;
    case "PageUp": return i - c * pageRows >= 0 ? i - c * pageRows : i % c;
    case "PageDown": return clamp(i + c * pageRows);
  }
}

export interface HomeRows { recentPlayed: GameSummary[]; recentAdded: GameSummary[]; updates: GameSummary[]; neverPlayed: GameSummary[] }

const byTitle = (a: GameSummary, b: GameSummary) => a.title.localeCompare(b.title);

export function homeRows(games: GameSummary[], limit = 20): HomeRows {
  const recentPlayed = games
    .filter((g) => g.lastPlayed !== null)
    .sort((a, b) => (b.lastPlayed as number) - (a.lastPlayed as number) || byTitle(a, b))
    .slice(0, limit);
  const recentAdded = [...games]
    .sort((a, b) => newestAdded(b) - newestAdded(a) || byTitle(a, b))
    .slice(0, limit);
  const updates = games.filter((g) => g.update !== null).sort(byTitle).slice(0, limit);
  const neverPlayed = games
    .filter((g) => g.lastPlayed === null)
    .sort((a, b) => newestAdded(b) - newestAdded(a) || byTitle(a, b))
    .slice(0, limit);
  return { recentPlayed, recentAdded, updates, neverPlayed };
}

/** Selected, otherwise last played, otherwise last added, otherwise null. */
export function featuredGame(games: GameSummary[], selectedId: number | null): GameSummary | null {
  if (games.length === 0) return null;
  if (selectedId !== null) {
    const s = games.find((g) => g.id === selectedId);
    if (s) return s;
  }
  const { recentPlayed, recentAdded } = homeRows(games, 1);
  return recentPlayed[0] ?? recentAdded[0] ?? null;
}

export interface HeroArt { path: string; kind: "hero" | "screenshot" | "poster" }

/** hero, then first screenshot, then cover (poster), otherwise null. */
export function heroArt(g: GameSummary, firstScreenshot: string | null): HeroArt | null {
  if (g.hero) return { path: g.hero, kind: "hero" };
  if (firstScreenshot) return { path: firstScreenshot, kind: "screenshot" };
  if (g.cover) return { path: g.cover, kind: "poster" };
  return null;
}

/** heroArt after image load failures: every failed path is skipped, so the chain is hero, screenshot, poster, none. */
export function nextArt(g: GameSummary, firstScreenshot: string | null, failed: readonly string[]): HeroArt | null {
  const ok = (p: string | null) => (p && !failed.includes(p) ? p : null);
  return heroArt({ ...g, hero: ok(g.hero), cover: ok(g.cover) }, ok(firstScreenshot));
}

/** Tile width for a horizontal row showing about `perRow` tiles (28 px side padding, 12 px gap), clamped. */
export function rowTileWidth(
  viewportWidth: number,
  opts: { perRow?: number; min?: number; max?: number } = {},
): number {
  const { perRow = 8, min = 150, max = 320 } = opts;
  const w = (viewportWidth - 2 * 28 - (perRow - 1) * 12) / perRow;
  return Math.min(max, Math.max(min, w));
}
