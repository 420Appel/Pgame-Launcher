// Multilingual support for the interface (NL/EN). Dutch (nl.ts) is the source.
//
// Usage:   t("settings.title")   t("settings.scanReport", { added: 3, ... })
// - Keys are dot-separated; placeholders are {name}; every language uses the same
//   placeholders per key (the parity test in i18n.test.ts guards that).
// - Lookup order: chosen language, then English, then the key itself. Never an error for a missing key.
// - Plurals: keys `<base>_one` and `<base>_other`; use tn("games.count", n, params).
//   `{n}` is filled in automatically. The category comes from the language's Intl.PluralRules
//   (nl/en: 1 = one, rest other).
// - Adding new text: key + Dutch text in nl.ts, the same key in en.ts
//   ; TypeScript enforces that via `Record<Key, string>`.
// - t() is reactive: it reads `i18n.lang` ($state), so components re-render after setLang().
// - Adding a language: create a dictionary (same type as en.ts), add it to `Lang`, `LANGUAGES`, `LOCALES`,
//   `dictionaries` and `isLang`; also in src-tauri/src/i18n.rs.

import { en } from "./en";
import { nl, type Key } from "./nl";

export type { Key };
export type Lang = "nl" | "en";
export type Params = Record<string, string | number>;

/** Language choice list: names in their own language. */
export const LANGUAGES: { code: Lang; label: string }[] = [
  { code: "nl", label: "Nederlands" },
  { code: "en", label: "English" },
];

const LOCALES: Record<Lang, string> = { nl: "nl-NL", en: "en-GB" };

/** A complete table per language. */
export const dictionaries: Record<Lang, Record<Key, string>> = { nl, en };

export const i18n = $state<{ lang: Lang }>({ lang: "nl" });

export function isLang(v: unknown): v is Lang {
  return v === "nl" || v === "en";
}

export function setLang(l: Lang): void {
  i18n.lang = l;
  if (typeof document !== "undefined") document.documentElement.lang = l;
}

/** Locale for dates and numbers of the current language. */
export function locale(): string {
  return LOCALES[i18n.lang];
}

function fill(text: string, params?: Params): string {
  if (!params) return text;
  // Single pass: substituted values are never scanned for placeholders again.
  return text.replace(/\{(\w+)\}/g, (m, name: string) => (Object.hasOwn(params, name) ? String(params[name]) : m));
}

function lookup(lang: Lang, key: string): string | undefined {
  return (dictionaries[lang] as Record<string, string> | undefined)?.[key];
}

export function t(key: Key, params?: Params): string {
  const text = lookup(i18n.lang, key) ?? lookup("en", key) ?? key;
  return fill(text, params);
}

type PluralBase = Key extends infer K ? (K extends `${infer B}_one` ? B : never) : never;

/** Plural: picks `<base>_one` or `<base>_other` according to the language and fills in `{n}`. */
export function tn(base: PluralBase, n: number, params?: Params): string {
  const category = new Intl.PluralRules(locale()).select(n) === "one" ? "one" : "other";
  return t(`${base}_${category}` as Key, { n, ...params });
}
