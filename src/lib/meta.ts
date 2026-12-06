import type { MetaConfidence, MetaStateName } from "./api";
import type { Key } from "./i18n/nl";

/** i18n key of a candidate's confidence label. */
export function confidenceKey(c: MetaConfidence): Key {
  switch (c) {
    case "sure": return "meta.conf.sure";
    case "likely": return "meta.conf.likely";
    default: return "meta.conf.unlikely";
  }
}

/** Color class for the confidence (styling only). */
export const confidenceClass = (c: MetaConfidence): string => (c === "sure" || c === "likely" ? c : "unlikely");

/** i18n key of the status line; `null` = never searched. */
export function stateKey(s: MetaStateName | null): Key {
  switch (s) {
    case "linked": return "meta.status.linked";
    case "needsChoice": return "meta.status.needsChoice";
    case "notFound": return "meta.status.notFound";
    case "error": return "meta.status.error";
    default: return "meta.status.none";
  }
}

const SITE_NAMES: Record<string, string> = { otomi: "Otomi Games", kimochi: "Kimochi", ryuu: "RyuuGames", f95: "F95Zone", dlsite: "DLsite",
  vndb: "VNDB", egs: "ErogameScape", fanza: "FANZA", bangumi: "Bangumi", sgdb: "SteamGridDB" };
/** Display name of a source; unknown sites show their id. */
export const siteName = (site: string): string => SITE_NAMES[site] ?? site;

/** Splits a description into paragraphs (empty lines as separator); plain text, no HTML. */
export function descriptionParagraphs(text: string | null | undefined): string[] {
  if (!text) return [];
  return text
    .replace(/\r\n?/g, "\n")
    .split(/\n[ \t]*\n+/)
    .map((p) => p.trim())
    .filter((p) => p.length > 0);
}

/** Tags from an input field: separated by comma, semicolon or line break; deduplicated (case-insensitive). */
export function parseTags(input: string): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const raw of input.split(/[,;\n]/)) {
    const tag = raw.replace(/\s+/g, " ").trim();
    const k = tag.toLowerCase();
    if (!tag || seen.has(k)) continue;
    seen.add(k);
    out.push(tag);
  }
  return out;
}

export const tagsToText = (tags: string[]): string => tags.join(", ");

/** Was this field edited by the user? (case-insensitive, like the backend) */
export const isUserEdited = (edited: string[], field: string): boolean =>
  edited.some((f) => f.toLowerCase() === field.toLowerCase());

/** Valid link to attach: https with a host (the backend also refuses http). */
export function isLinkable(u: string): boolean {
  try {
    const url = new URL(u.trim());
    return url.protocol === "https:" && url.hostname.length > 0;
  } catch {
    return false;
  }
}

/** Short line for a site where the search failed: "F95Zone: Log in to F95Zone in Settings". */
export function siteErrorLine(e: { site: string; message: string }): string {
  return `${siteName(e.site)}: ${e.message.replace(/^\[[A-Z_]+\]\s*/, "")}`;
}

/** Next index in the lightbox (Esc is up to the caller); wraps around. */
export function lightboxStep(index: number, total: number, key: string): number {
  if (total <= 0) return 0;
  if (key === "ArrowRight") return (index + 1) % total;
  if (key === "ArrowLeft") return (index - 1 + total) % total;
  if (key === "Home") return 0;
  if (key === "End") return total - 1;
  return index;
}

/** Version for the badge: exactly one `v` in front. */
export const versionLabel = (v: string): string => `v${v.replace(/^[vV]\s*/, "")}`;

/**
 * Fetches thumbnails one by one (the backend waits 3 s between requests per host anyway) and
 * remembers the outcome, including a failure, so a URL is only fetched once.
 * As soon as `cancelled()` is true, waiting URLs are no longer fetched.
 */
export function createThumbLoader(fetchThumb: (url: string) => Promise<string>, cancelled: () => boolean = () => false) {
  const cache = new Map<string, Promise<string | null>>();
  let chain: Promise<unknown> = Promise.resolve();
  return (url: string): Promise<string | null> => {
    const hit = cache.get(url);
    if (hit) return hit;
    const p = chain.then(() => (cancelled() ? null : fetchThumb(url))).then((d) => d, () => null);
    chain = p;
    cache.set(url, p);
    return p;
  };
}

/** Text of the update label; `t` is the translation function. */
export function updateLabel(
  update: { kind: "newer" | "different"; version: string; local: string | null; site: string },
  t: (key: "update.newer" | "update.newerNoLocal" | "update.different", params: Record<string, string>) => string,
): string {
  if (update.kind === "newer") {
    return update.local
      ? t("update.newer", { version: versionLabel(update.version), local: versionLabel(update.local) })
      : t("update.newerNoLocal", { version: versionLabel(update.version) });
  }
  return t("update.different", { site: siteName(update.site), version: update.version });
}
