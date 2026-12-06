import type { Engine, VersionInfo } from "./api";
import { t, tn } from "./i18n/index.svelte";

export function hashTitle(title: string): number {
  let h = 0;
  for (let i = 0; i < title.length; i++) h = (h * 31 + title.charCodeAt(i)) | 0;
  return Math.abs(h);
}

export function gradientFor(title: string): string {
  const h = hashTitle(title) % 360;
  return `linear-gradient(135deg, hsl(${h} 45% 32%), hsl(${(h + 50) % 360} 50% 18%))`;
}

export function initial(title: string): string {
  return (title.trim()[0] ?? "?").toUpperCase();
}

export const ENGINE_NAMES: Record<Engine, string> = {
  renPy: "Ren'Py", unity: "Unity", rpgMakerVxAce: "RPG Maker VX Ace", rpgMakerMv: "RPG Maker MV",
  rpgMakerMz: "RPG Maker MZ", godot: "Godot", html: "HTML", nwJs: "NW.js", wolfRpg: "Wolf RPG",
  kiriKiri: "KiriKiri", tyranoScript: "TyranoScript", aliceSoft: "AliceSoft", unknown: "",
};
export const engineName = (e: Engine) => (e === "unknown" ? t("engine.unknown") : (ENGINE_NAMES[e] ?? e));

export function versionName(v: VersionInfo): string {
  return [v.version, v.label].filter(Boolean).join(" · ") || t("format.default");
}

export function relativeTime(unixSeconds: number | null, nowMs = Date.now()): string {
  if (unixSeconds === null) return t("time.never");
  const diff = Math.max(0, Math.floor(nowMs / 1000 - unixSeconds));
  if (diff < 60) return t("time.justNow");
  const min = Math.floor(diff / 60);
  if (min < 60) return t("time.minutesAgo", { n: min });
  const hr = Math.floor(min / 60);
  if (hr < 24) return tn("time.hoursAgo", hr);
  const d = Math.floor(hr / 24);
  if (d === 1) return t("time.yesterday");
  if (d < 30) return t("time.daysAgo", { n: d });
  const mo = Math.floor(d / 30);
  if (mo < 12) return tn("time.monthsAgo", mo);
  return tn("time.yearsAgo", Math.floor(d / 365));
}
