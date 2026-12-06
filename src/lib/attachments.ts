import type { AddReport, AttachmentKind } from "./api";
import { t, tn } from "./i18n/index.svelte";

export const ATTACHMENT_EXTS = ["pdf", "txt", "md", "rtf", "log", "nfo", "png", "jpg", "jpeg", "gif", "webp", "bmp"];

const baseName = (p: string) => p.split(/[\\/]/).pop() ?? p;

export function isArchiveName(name: string): boolean {
  return /\.(zip|rar|7z|001|r00|z01)$/i.test(name) || /\.part\d+\.rar$/i.test(name);
}

function isAttachmentName(name: string): boolean {
  const i = name.lastIndexOf(".");
  return i > 0 && ATTACHMENT_EXTS.includes(name.slice(i + 1).toLowerCase());
}

/** Whitelisted extensions become attachments; everything else goes to the import (which reports "skipped"). */
export function splitDrop(paths: string[]): { archives: string[]; attachments: string[] } {
  const archives: string[] = [];
  const attachments: string[] = [];
  for (const p of paths) {
    const n = baseName(p);
    (isAttachmentName(n) && !isArchiveName(n) ? attachments : archives).push(p);
  }
  return { archives, attachments };
}

const ICONS: Record<AttachmentKind, string> = { pdf: "📕", text: "📝", image: "🖼", other: "📎" };
export const kindIcon = (k: AttachmentKind): string => ICONS[k] ?? "📎";

export function addReportText(r: AddReport, titleOf: (id: number) => string): string {
  const parts: string[] = [];
  const byGame = new Map<number, { n: number; copied: number }>();
  let loose = 0;
  for (const a of r.added) {
    if (a.gameId === null) loose++;
    else {
      const e = byGame.get(a.gameId) ?? { n: 0, copied: 0 };
      e.n++;
      if (a.copied) e.copied++;
      byGame.set(a.gameId, e);
    }
  }
  for (const [id, e] of byGame) {
    const what = tn("att.linked", e.n);
    const how = e.copied === 0 ? "" : e.copied === e.n ? t("att.copiedAll")
      : t("att.copiedSome", { copied: e.copied, moved: e.n - e.copied });
    parts.push(t("att.linkedTo", { what, title: titleOf(id), how }));
  }
  if (loose > 0) parts.push(tn("att.looseAdded", loose));
  if (r.skipped.length > 0) {
    parts.push(t("att.skipped", { n: r.skipped.length, list: r.skipped.map(([n, why]) => `${n} (${why})`).join(", ") }));
  }
  return parts.length ? parts.join(". ") : t("att.nothing");
}

/** Game id of the element (or an ancestor) with `data-game-id`. */
export function gameIdAt(el: Element | null): number | null {
  const v = el?.closest("[data-game-id]")?.getAttribute("data-game-id");
  if (v == null) return null;
  const n = Number(v);
  return Number.isFinite(n) ? n : null;
}

/** Is `child` inside (or equal to) `folder`? Compares whole path segments, so `Game` does not match `Game 2`. */
export function insideFolder(child: string, folder: string): boolean {
  const norm = (p: string) => p.replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
  const c = norm(child);
  const f = norm(folder);
  return c === f || c.startsWith(f + "\\");
}

/** No button held down during a drag any more: the pointerup was missed (released outside the window). */
export const dragLost = (buttons: number): boolean => buttons === 0;

/** Only https URLs may be opened (the opener capability only allows `https://*`). */
export const isWebUrl = (u: string): boolean => /^https:\/\//i.test(u);

/** Language-independent error code the backend puts at the start of an error message: `[CODE] text`. */
export const NOT_ORGANIZED_CODE = "[NOT_ORGANIZED]";

/** The backend refuses attachments in a non-organized (legacy) library: not a real error. */
export const isNotOrganizedError = (e: unknown): boolean => String(e).startsWith(NOT_ORGANIZED_CODE);

/** Only from 5 px of movement does a pointerdown count as dragging (otherwise it is a click). */
export function pastDragThreshold(start: { x: number; y: number }, cur: { x: number; y: number }, px = 5): boolean {
  return Math.hypot(cur.x - start.x, cur.y - start.y) >= px;
}
