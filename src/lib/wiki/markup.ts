// Small inline markup for the wiki texts, without HTML (no {@html}).
//   **bold**   `code/path`   {{Button}}   [[article-id]]   [[article-id|link text]]   [[article-id#section|link text]]

export type Segment =
  | { kind: "text"; text: string }
  | { kind: "bold"; text: string }
  | { kind: "code"; text: string }
  | { kind: "button"; text: string }
  | { kind: "link"; text: string; article: string; section: string | null };

const RE = /\*\*(.+?)\*\*|`([^`]+)`|\{\{([^}]+)\}\}|\[\[([\w-]+)(?:#([\w-]+))?(?:\|([^\]]+))?\]\]/g;

export function parseInline(src: string, titleOf: (id: string) => string | undefined = () => undefined): Segment[] {
  const out: Segment[] = [];
  let last = 0;
  for (const m of src.matchAll(RE)) {
    const at = m.index ?? 0;
    if (at > last) out.push({ kind: "text", text: src.slice(last, at) });
    if (m[1] !== undefined) out.push({ kind: "bold", text: m[1] });
    else if (m[2] !== undefined) out.push({ kind: "code", text: m[2] });
    else if (m[3] !== undefined) out.push({ kind: "button", text: m[3] });
    else {
      const article = m[4];
      out.push({ kind: "link", article, section: m[5] ?? null, text: m[6] ?? titleOf(article) ?? article });
    }
    last = at + m[0].length;
  }
  if (last < src.length) out.push({ kind: "text", text: src.slice(last) });
  return out;
}

/** Plain text (for searching): markup characters removed, link text stays. */
export function plainText(src: string): string {
  return parseInline(src).map((s) => s.text).join("");
}
