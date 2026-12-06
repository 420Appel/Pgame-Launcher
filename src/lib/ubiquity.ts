// Pure helper functions for the Ubiquity hero.

/** First plausible year (1970–2099) in `released`, or null. */
export function releaseYear(released: string | null): string | null {
  if (!released) return null;
  const m = /(?<!\d)(19[7-9]\d|20\d\d)(?!\d)/.exec(released);
  return m ? m[1] : null;
}

/** Rating 0–100 → stars (0–5) in half steps; null for a missing or invalid rating. */
export function starRating(rating: number | null): number | null {
  if (rating === null || !Number.isFinite(rating)) return null;
  const clamped = Math.min(100, Math.max(0, rating));
  return Math.round((clamped / 20) * 2) / 2;
}

/** "★ 4.5" with a dot as decimal separator. */
export function starText(stars: number): string {
  return `★ ${Number.isInteger(stars) ? stars : stars.toFixed(1)}`;
}

/** Meta line: developer • year • stars • engine; empty parts are dropped. */
export function heroMeta(parts: { developer: string | null; released: string | null; rating: number | null; engine: string | null }): string[] {
  const stars = starRating(parts.rating);
  return [
    parts.developer?.trim() || null,
    releaseYear(parts.released),
    stars !== null && stars > 0 ? starText(stars) : null,
    parts.engine?.trim() || null,
  ].filter((p): p is string => !!p);
}

/**
 * Strips scraped metadata header lines ("Language : Japanese ...") and bare URL lines
 * from a description. Prose such as "Warning: x" (no space before the colon) is kept.
 */
export function cleanDescription(text: string | null): string | null {
  if (!text) return null;
  const kept = text
    .split(/\r?\n/)
    .filter((l) => !/^\s*[A-Z][A-Za-z ]{1,30}\s:\s/.test(l) && !/^\s*https?:\/\/\S+\s*$/.test(l));
  const out = kept.join("\n").replace(/\n{3,}/g, "\n\n").trim();
  return out === "" ? null : out;
}

/** Debounces hover/focus ids: only the last `set` within `delayMs` is applied; re-setting the applied id is a no-op. `cancel` drops a pending id and forgets the applied one. */
export function createRest(delayMs: number, apply: (id: number | null) => void): { set(id: number | null): void; cancel(): void } {
  let timer: ReturnType<typeof setTimeout> | null = null;
  let applied: number | null = null;
  const clear = () => {
    if (timer !== null) { clearTimeout(timer); timer = null; }
  };
  const cancel = () => { clear(); applied = null; };
  return {
    set(id) {
      clear();
      if (id === applied) return;
      timer = setTimeout(() => { timer = null; applied = id; apply(id); }, delayMs);
    },
    cancel,
  };
}

/**
 * Waits up to `waitMs` for `fetched`: calls `onShow(shot)` when it arrives in time, otherwise `onShow(null)`
 * at the deadline and then `onLate(shot)` once when it arrives later. The returned cancel silences everything.
 */
export function awaitShot(
  fetched: Promise<string | null>,
  waitMs: number,
  onShow: (shot: string | null) => void,
  onLate: (shot: string | null) => void,
): () => void {
  let cancelled = false;
  let shown = false;
  const timer = setTimeout(() => { if (!cancelled && !shown) { shown = true; onShow(null); } }, waitMs);
  fetched.then((shot) => {
    if (cancelled) return;
    clearTimeout(timer);
    if (!shown) { shown = true; onShow(shot); } else onLate(shot);
  });
  return () => { cancelled = true; clearTimeout(timer); };
}

/** Row index after moving `dir` steps; `null` when that would leave 0..count-1 (no wrap). */
export function stepRow(current: number, dir: -1 | 1, count: number): number | null {
  const to = current + dir;
  return to >= 0 && to < count ? to : null;
}

/** Clamps a row index into 0..count-1 (0 when there are no rows). */
export function clampRow(index: number, count: number): number {
  return count <= 0 ? 0 : Math.min(count - 1, Math.max(0, index));
}

/** Wheel event → row direction; null for horizontal or empty deltas. */
export function wheelDir(deltaX: number, deltaY: number): -1 | 1 | null {
  if (deltaY === 0 || Math.abs(deltaY) < Math.abs(deltaX)) return null;
  return deltaY < 0 ? -1 : 1;
}

/**
 * One flick, one switch: `pass()` is true for the first event and again only after `quietMs`
 * without any wheel event (continuous spinning or trackpad inertia keeps the gate closed).
 */
export function createWheelGate(quietMs: number, now: () => number = () => performance.now()): { pass(): boolean } {
  let last = -Infinity;
  return {
    pass() {
      const t = now();
      const open = t - last >= quietMs;
      last = t;
      return open;
    },
  };
}
