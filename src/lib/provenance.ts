// Origin of metadata: which source set a field, which sources contributed a tag.
import type { MetaExtra } from "./api";
import type { Key } from "./i18n/nl";

/** One read-only line of the additional fields in the Info tab. */
export interface ExtraRow {
  /** Origin key in `fieldSources` and `userEdited` (`externalIds.<key>` for ids). */
  field: string;
  labelKey: Key;
  /** Only for `info.externalId`: the id key in the label. */
  labelArgs?: Record<string, string>;
  value: string;
}

/**
 * The additional fields that have a value, in a fixed order. Logo and hero only show whether they
 * exist (`value` = `present`); the origin comes from `fieldSources["logo"|"hero"]`.
 */
export function extraRows(extra: MetaExtra | null | undefined, present: string): ExtraRow[] {
  if (!extra) return [];
  const rows: ExtraRow[] = [];
  const text = (field: string, labelKey: Key, v: string | null) => {
    if (v && v.trim()) rows.push({ field, labelKey, value: v.trim() });
  };
  text("publisher", "info.publisher", extra.publisher);
  text("released", "info.released", extra.released);
  if (extra.rating !== null && extra.rating !== undefined) rows.push({ field: "rating", labelKey: "info.rating", value: `${extra.rating}/100` });
  text("ageRating", "info.ageRating", extra.ageRating);
  if (extra.altTitles.length) rows.push({ field: "altTitles", labelKey: "info.altTitles", value: extra.altTitles.join(" · ") });
  for (const k of Object.keys(extra.externalIds).sort()) {
    rows.push({ field: `externalIds.${k}`, labelKey: "info.externalId", labelArgs: { key: k }, value: extra.externalIds[k] });
  }
  if (extra.hasLogo) rows.push({ field: "logo", labelKey: "info.logo", value: present });
  if (extra.hasHero) rows.push({ field: "hero", labelKey: "info.hero", value: present });
  return rows;
}

/** Site id that set the field (`externalIds.<key>` for external ids), or `null` if unknown. */
export function fieldSourceLabel(field: string, fieldSources: Record<string, string>): string | null {
  return Object.prototype.hasOwnProperty.call(fieldSources, field) ? fieldSources[field] : null;
}

/** Site ids that contributed this tag (case-insensitive). */
export function sourcesOfTag(tag: string, tagSources: Record<string, string[]>): string[] {
  const k = tag.trim().toLowerCase();
  return Object.keys(tagSources).filter((site) => tagSources[site].some((x) => x.trim().toLowerCase() === k));
}
