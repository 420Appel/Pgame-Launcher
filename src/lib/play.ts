import type { PlaySessionView, SaveCandidate, SaveInfo } from "./api";
import { locale, t, tn } from "./i18n/index.svelte";

/** 0 → "Not played yet"; <60 s → "< 1 min"; <1 h → minutes; <10 h → 1 decimal (truncated); then whole hours. */
export function formatPlaytime(secs: number): string {
  if (!(secs > 0)) return t("play.notPlayed");
  if (secs < 60) return t("play.lessThanMin");
  if (secs < 3600) return t("play.min", { n: Math.floor(secs / 60) });
  if (secs < 36000) {
    const tenths = Math.floor(secs / 360) / 10;
    if (Number.isInteger(tenths)) return tn("play.hours", tenths);
    return t("play.hoursFrac", { n: tenths.toLocaleString(locale(), { minimumFractionDigits: 0, maximumFractionDigits: 1 }) });
  }
  return tn("play.hours", Math.floor(secs / 3600));
}

/** Only running (running/grace) or waiting (MTool) sessions of this version. */
export function sessionFor(sessions: PlaySessionView[], versionId: number): PlaySessionView | null {
  return sessions.find((s) => s.versionId === versionId && (s.state === "running" || s.state === "grace" || s.state === "waiting")) ?? null;
}

export function sessionLabel(s: PlaySessionView): string {
  switch (s.state) {
    case "running": {
      const time = s.secs < 60 ? t("play.lessThanMin") : t("play.min", { n: Math.floor(s.secs / 60) });
      return t("play.running", { time });
    }
    case "grace": return t("play.grace");
    case "waiting": return t("play.waiting");
    case "pending": return t("play.pending", { note: s.note ?? t("common.unknownReason") });
  }
}

/** override (not missing) > existing userData > existing inGame > null */
export function bestSaveDir(info: SaveInfo): string | null {
  if (info.overridePath && !info.overrideMissing) return info.overridePath;
  const ex = info.found.filter((c) => c.exists);
  return (ex.find((c) => c.location === "userData") ?? ex.find((c) => c.location === "inGame"))?.path ?? null;
}

export function saveSourceText(c: SaveCandidate): string {
  const where = c.location === "inGame" ? t("play.inGame") : t("play.userData");
  return `${c.source} · ${where}${c.exists ? "" : ` · ${t("play.notCreated")}`}`;
}
