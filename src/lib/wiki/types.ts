// Data shape of the wiki (English reference in the launcher). Texts use the inline markup
// from markup.ts: **bold**, `path`, {{Button}}, [[article-id]] / [[article-id#section-id|text]].

export type Block =
  /** Plain paragraph. */
  | { p: string }
  /** Button table: [label as on screen, what it does]. */
  | { buttons: [string, string][] }
  /** Numbered steps. */
  | { steps: string[] }
  /** Bullet list. */
  | { list: string[] }
  /** Tip (blue box). */
  | { tip: string }
  /** Warning (yellow box). */
  | { warn: string }
  /** Preformatted block, e.g. a folder structure (no inline markup). */
  | { tree: string }
  /** Table with header. */
  | { table: { head: string[]; rows: string[][] } };

export type Section = {
  /** Unique within the article; kebab-case. */
  id: string;
  heading: string;
  blocks: Block[];
};

export type Article = {
  /** Unique; kebab-case. */
  id: string;
  /** One emoji. */
  icon: string;
  title: string;
  /** One sentence under the title and in the table of contents. */
  summary: string;
  /** Group in the sidebar; articles of the same group are contiguous. */
  group: string;
  sections: Section[];
};
