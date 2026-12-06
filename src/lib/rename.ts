import type { RenameItem, RenamePlan } from "./api";

/** The confirmed items (game + target name) of the checked rows, in the order of the proposal. */
export function selectedRequests(plan: RenamePlan | null, included: Record<number, boolean>): { gameId: number; to: string }[] {
  if (!plan) return [];
  return plan.items.filter((i) => included[i.gameId] !== false).map((i) => ({ gameId: i.gameId, to: i.to }));
}

/** May the proposal be executed? No blockers, at least one row checked, not busy, not read-only. */
export function canRunRename(plan: RenamePlan | null, included: Record<number, boolean>, busy: boolean, readOnly: boolean): boolean {
  return !!plan && !busy && !readOnly && plan.problems.length === 0 && selectedRequests(plan, included).length > 0;
}

/** Number of checked rows. */
export const includedCount = (plan: RenamePlan | null, included: Record<number, boolean>) => selectedRequests(plan, included).length;

/** Short display "old → new". */
export const renameLine = (i: RenameItem) => `${i.from} → ${i.to}`;
