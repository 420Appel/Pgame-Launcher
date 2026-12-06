import type { RepairMove, RepairPlan } from "./api";
import { t, type Key } from "./i18n/index.svelte";

/** Only the file/folder name of a path (last segment). */
export function baseName(path: string): string {
  const parts = path.split(/[\\/]+/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export interface RepairGroups { game: RepairMove[]; attachments: RepairMove[] }

/** Splits the moves into what goes to the version folder and what goes to `_attachments`. */
export function groupMoves(plan: RepairPlan): RepairGroups {
  return {
    game: plan.moves.filter((m) => m.kind === "game"),
    attachments: plan.moves.filter((m) => m.kind === "attachment"),
  };
}

/** May the proposal be executed? No blockers, something to move, not busy, not read-only. */
export function canRunRepair(plan: RepairPlan | null, busy: boolean, readOnly: boolean): boolean {
  return !!plan && !busy && !readOnly && plan.problems.length === 0 && plan.moves.length > 0;
}

/** Show the banner for a game folder with loose files? */
export function showLooseBanner(game: { looseFiles?: boolean }): boolean {
  return game.looseFiles === true;
}

/** Soft notice: loose game files next to real version folders (versions are left untouched). */
export function showTidyNote(game: { looseFiles?: boolean; looseBesideVersions?: boolean }): boolean {
  return game.looseBesideVersions === true && game.looseFiles !== true;
}

/** Loose game folder without any version folder: not playable until "Repair". */
export function needsRepairFirst(game: { looseFiles?: boolean; versions: unknown[] }): boolean {
  return game.looseFiles === true && game.versions.length === 0;
}

/** Where the automatic version name comes from, as a short NL/EN text. */
export function versionSourceText(source: RepairPlan["versionSource"]): string {
  return t(`repair.source.${source}` as Key);
}
