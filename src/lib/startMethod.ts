import type { PlayWith, VersionDetails } from "./api";
import { t } from "./i18n/index.svelte";

export type Method = PlayWith | "normal";

export interface MethodOption {
  available: boolean;
  /** i18n key of the reason why the option is not available; `null` if it is available. */
  reason: string | null;
}

export interface AvailableMethods {
  normal: MethodOption;
  mtool: MethodOption;
  jpLocale: MethodOption;
}

const ok: MethodOption = { available: true, reason: null };
const no = (reason: string): MethodOption => ({ available: false, reason });

/** Which start methods are possible now for this version, with a short reason for the others. */
export function availableMethods(
  details: VersionDetails | null | undefined,
  mtoolValid: boolean,
  leValid: boolean,
  hasExe = true,
): AvailableMethods {
  let mtool = ok;
  if (!details?.mtoolSupported) mtool = no("startMethod.mtoolUnsupported");
  else if (!mtoolValid) mtool = no("startMethod.mtoolNotSet");
  else if (!hasExe) mtool = no("startMethod.needsExe");
  let jp = ok;
  if (!leValid) jp = no("startMethod.leNotSet");
  else if (details?.exe64bit) jp = no("startMethod.le64bit");
  else if (!details?.jpLocaleAvailable) jp = no("startMethod.needsExe");
  return { normal: ok, mtool, jpLocale: jp };
}

/** The method shown at Play: the saved choice, but only if it is available now. */
export function effectiveMethod(stored: PlayWith | null | undefined, avail: AvailableMethods): PlayWith | null {
  return stored && avail[stored].available ? stored : null;
}

/** Play label with the active method: "▶ Play · MTool", "▶ Play · JP" or bare for Normal. */
export function playLabel(method: Method | null | undefined): string {
  if (method === "mtool") return t("play.playMtool");
  if (method === "jpLocale") return t("play.playJp");
  return t("play.play");
}

/**
 * Suggestion banner for a Japanese locale: the game looks Japanese, the method is Normal,
 * the engine is not supported by MTool (where MTool comes first) and the user has not
 * dismissed it.
 */
export function showJpSuggestion(
  details: VersionDetails | null | undefined,
  method: Method | null | undefined,
  dismissed: boolean,
): boolean {
  if (!details || dismissed) return false;
  if (method && method !== "normal") return false;
  return details.looksJapanese && !details.mtoolSupported && !details.exe64bit;
}

/** Which method the banner suggests: MTool takes precedence (it handles the locale itself), otherwise Japanese locale. */
export function suggestedMethod(
  details: VersionDetails | null | undefined,
  method: Method | null | undefined,
  dismissed: boolean | HintDismissals,
): PlayWith | null {
  if (!details || dismissed === true || !details.looksJapanese) return null;
  if (method && method !== "normal") return null;
  const hint: PlayWith = details.mtoolSupported ? "mtool" : "jpLocale";
  // Locale Emulator only works with 32-bit games.
  if (hint === "jpLocale" && details.exe64bit) return null;
  if (dismissed && dismissed[hint]) return null;
  return hint;
}

/** Dismissed per hint? The value comes from `game.json` (`hints.<hint>Dismissed`). */
export type HintDismissals = Partial<Record<PlayWith, boolean>>;

/** Merge of the saved value and the localStorage fallback (read-only library). */
export function mergeDismissals(stored: HintDismissals | null | undefined, local: HintDismissals): Record<PlayWith, boolean> {
  return {
    jpLocale: !!stored?.jpLocale || !!local.jpLocale,
    mtool: !!stored?.mtool || !!local.mtool,
  };
}

const dismissKey = (gameId: number, hint: PlayWith) =>
  hint === "jpLocale" ? `pgl.jpHintDismissed.${gameId}` : `pgl.mtoolHintDismissed.${gameId}`;

/** Fallback for a read-only library (`game.json` cannot be written there). */
export function localHintDismissed(gameId: number, hint: PlayWith): boolean {
  try {
    return localStorage.getItem(dismissKey(gameId, hint)) === "1";
  } catch {
    return false;
  }
}

export function dismissHintLocal(gameId: number, hint: PlayWith): void {
  try {
    localStorage.setItem(dismissKey(gameId, hint), "1");
  } catch {
    /* no storage available: the banner will come back */
  }
}
