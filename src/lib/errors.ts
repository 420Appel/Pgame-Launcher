/** Backend errors can start with a language-independent code (`[CODE] text`); show only the text. */
export const errorText = (e: unknown): string => String(e).replace(/^\[[A-Z_]+\]\s*/, "");
