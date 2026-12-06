import { describe, expect, it } from "vitest";

// Safety net: visible text belongs in nl.ts/en.ts and goes through t(), not hardcoded in .svelte files.
const DUTCH = [
  "Spelen", "Versie", "Versies", "Bijlagen", "Bijlage", "Instellingen", "Opslaan", "Annuleren", "Sluiten",
  "Herscannen", "Bibliotheek", "Wissen", "Laden", "Zoeken", "Openen", "Gamemap", "Savemap", "Ongedaan",
  "Bezig", "Klaar", "Overgeslagen", "Titel", "Naam", "Doorgaan", "Alleen-lezen", "Stoppen", "Koppelen",
  "Nog", "Geen", "Kies", "Sleep", "Alle", "Bestanden", "Opnieuw",
];
const wordRe = new RegExp(`\\b(${DUTCH.join("|")})\\b`);

const sources = import.meta.glob(["/src/lib/components/**/*.svelte", "/src/routes/**/*.svelte", "/src/lib/*.ts", "!/src/lib/*.test.ts"], {
  query: "?raw",
  import: "default",
  eager: true,
}) as Record<string, string>;

/** Remove `{ ... }` with nested braces. */
function stripBraces(s: string): string {
  let out = "";
  let depth = 0;
  for (const ch of s) {
    if (ch === "{") depth++;
    else if (ch === "}") depth = Math.max(0, depth - 1);
    else if (depth === 0) out += ch;
  }
  return out;
}

const files = Object.keys(sources);

describe("no hardcoded Dutch in .svelte files", () => {
  it("finds the files", () => expect(files.length).toBeGreaterThan(10));

  for (const file of files) {
    it(file.replace(/\\/g, "/"), () => {
      const src = sources[file].replace(/\r\n/g, "\n");
      const noComments = src.replace(/<!--[\s\S]*?-->/g, "").replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|\s)\/\/.*$/gm, "$1");
      const noStyle = noComments.replace(/<style[\s\S]*?<\/style>/g, "");
      const markup = file.endsWith(".ts") ? "" : stripBraces(noStyle.replace(/<script[\s\S]*?<\/script>/g, ""));
      const hits: string[] = [];
      for (const line of markup.split("\n")) if (wordRe.test(line)) hits.push(line.trim());
      // Strings inside scripts and {...} expressions.
      for (const m of noStyle.matchAll(/"([^"\n]*)"|(?<!\w)'([^'\n]*)'|`([^`]*)`/g)) {
        const text = m[1] ?? m[2] ?? m[3] ?? "";
        if (wordRe.test(text)) hits.push(text);
      }
      expect(hits, `hardcoded Dutch text in ${file}`).toEqual([]);
    });
  }
});
