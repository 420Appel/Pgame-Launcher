import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Engine =
  | "renPy" | "unity" | "rpgMakerVxAce" | "rpgMakerMv" | "rpgMakerMz" | "godot"
  | "html" | "nwJs" | "wolfRpg" | "kiriKiri" | "tyranoScript" | "aliceSoft" | "unknown";

export type LaunchTarget = { kind: "exe" | "html"; path: string };

export interface VersionInfo {
  id: number;
  version: string | null;
  label: string | null;
  path: string;
  engine: Engine;
  target: LaunchTarget | null;
  candidates: string[];
  confident: boolean;
  userOverride: boolean;
  addedAt: number;
  lastPlayed: number | null;
  playtimeSecs: number;
}

export interface GameSummary {
  id: number;
  title: string;
  versions: VersionInfo[];
  defaultVersionId: number;
  lastPlayed: number | null;
  needsAttention: boolean;
  /** The game files sit loose in the game folder (no version folder): "Repair" is possible. */
  looseFiles?: boolean;
  /** Loose game files next to real version folders: soft notice with "Clean up". */
  looseBesideVersions?: boolean;
  defaultPinned: boolean;
  playtimeSecs: number;
  /** Absolute path of the cover, or null. */
  cover: string | null;
  /** The game has an F95Zone link. */
  hasF95: boolean;
  tags: string[];
  developer: string | null;
  altTitles: string[];
  released: string | null;
  /** 0-100. */
  rating: number | null;
  /** Site ids of the linked sources. */
  sources: string[];
  /** Absolute path of the logo, or null. */
  logo: string | null;
  /** Absolute path of the hero image, or null. */
  hero: string | null;
  /** Update label of the main source, or null. */
  update: { kind: "newer" | "different"; version: string; local: string | null; site: string; url: string } | null;
}

export interface ScanReport {
  added: number;
  removed: number;
  unchanged: number;
  rescanned: number;
}

export type Layout = "steam" | "ubiquity";
export type TileShape = "portrait" | "square";
export interface SavedFilter { name: string; query: string; icon: string }

export interface Settings {
  libraryPath: string | null;
  organizerTarget: string | null;
  /** Resolved interface language: nl | en. */
  language: string | null;
  /** Search metadata automatically after an import. */
  autoMetadata: boolean;
  /** Use F95Zone for metadata. */
  f95Enabled: boolean;
  /** Per-source on/off (f95 follows `f95Enabled`). */
  sources: Record<string, boolean>;
  /** The key and token themselves never reach the frontend; set them with `setSourceSecret`. */
  hasSgdbKey: boolean;
  hasBangumiToken: boolean;
  /** VNDB: include tags from the ero category. */
  vndbEroTags: boolean;
  /** Custom archive passwords, tried after the built-in site passwords. */
  archivePasswords: string[];
  /** Layout: Steam (default) or Ubiquity. */
  layout: Layout;
  /** Tile shape of the Ubiquity layout. */
  tileShape: TileShape;
  /** Saved filters (per PC, max. 14). */
  savedFilters: SavedFilter[];
  mtoolPath: string | null;
  /** Portable mode: data in `data\` next to the exe. */
  portable: boolean;
  /** The `data` folder next to the exe (in portable mode or after a failed fallback). */
  portableDir: string | null;
  /** A `portable` file exists but `data` is not usable: AppData is used. */
  portableFallback: boolean;
}

export const getSettings = () => invoke<Settings>("get_settings");
export const setLanguage = (code: string) => invoke<void>("set_language", { code });
export const setLibraryPath = (path: string) => invoke<ScanReport>("set_library_path", { path });
export const rescan = () => invoke<ScanReport>("rescan");
export const listGames = () => invoke<GameSummary[]>("list_games");
export const isReadOnly = () => invoke<boolean>("is_read_only");
export interface LaunchResult { tracked: boolean; note: string | null }
export const launchVersion = (versionId: number) => invoke<LaunchResult>("launch_version", { versionId });
/** Opens the version with MTool (supported engines only); then waits for the game process. */
export const launchWithMtool = (versionId: number) => invoke<LaunchResult>("launch_with_mtool", { versionId });
/** Default start method of a game: `"mtool"` or `"normal"`/`null`. */
/** Remembers in `game.json` that a hint was dismissed (refused on a read-only library). */
export const dismissHint = (gameId: number, hint: PlayWith) => invoke<void>("dismiss_hint", { gameId, hint });
export const setPlayWith = (gameId: number, mode: PlayWith | "normal" | null) => invoke<void>("set_play_with", { gameId, mode });
/** Start method of a game (absent/`null` = start normally). */
export type PlayWith = "mtool" | "jpLocale";
/** Opens the version once with the chosen start method; then waits for the game process. */
/** Starts normally once, without the saved start method (which stays unchanged). */
export const launchNormal = (versionId: number) => invoke<LaunchResult>("launch_normal", { versionId });
export const launchWithMethod = (versionId: number, method: PlayWith) => invoke<LaunchResult>("launch_with_method", { versionId, method });
export const openVersionFolder = (versionId: number) => invoke<void>("open_version_folder", { versionId });
export const setLaunchTarget = (versionId: number, path: string) =>
  invoke<void>("set_launch_target", { versionId, path });
export const takeOverLock = () => invoke<void>("take_over_lock");

export type ImportReason = "noCounterpart" | "otherVersion";
export type MoveKind = { type: "version" } | { type: "archive" } | { type: "import"; reason: ImportReason };
export interface PlannedMove {
  kind: MoveKind; from: string; to: string; title: string; version: string | null;
  label: string | null; engine: Engine | null; duplicate: boolean; skipped: boolean; extraParts: string[];
}
export interface NonGame { path: string; isDir: boolean }
export type PlanProblem =
  | { type: "sameFolder" } | { type: "targetInsideSource" } | { type: "sourceInsideTarget" }
  | { type: "differentVolume" } | { type: "targetLocked"; detail: string } | { type: "unreadable"; detail: string }
  | { type: "onlyArchives" } | { type: "noGames" } | { type: "unfinishedRun" };
export interface ReorgPlan { id: string; source: string; target: string; moves: PlannedMove[]; nonGames: NonGame[]; problems: PlanProblem[] }
export interface PlanOverrides { skip: string[]; titles: Record<string, string> }
export interface FailedAction { description: string; error: string; from?: string | null; to?: string | null }
export interface ExecReport { runId: string; done: number; failed: FailedAction[]; warnings: string[] }
export type RunStatus = "complete" | "incomplete" | "undone" | "undoIncomplete" | "undoneWithErrors" | "abandoned";
export interface RunSummary { runId: string; source: string; target: string; startedAt: number; status: RunStatus; total: number; done: number; failed: number;
  corrupt?: boolean; corruptLines?: number; orphanRecords?: number; conflictingIntents?: number;
  /** Merge run (Add folder): moved or copied; absent for a regular reorganization. */
  merge?: "move" | "copy" | "repair" | "rename" | "unknown" | null }
export interface Progress { done: number; total: number; current: string }

export const organizerPlan = (target: string, overrides: PlanOverrides) => invoke<ReorgPlan>("organizer_plan", { target, overrides });
export type MergeKind =
  | { type: "newGame" } | { type: "newVersion"; gameFolder: string } | { type: "alreadyPresent"; gameFolder: string }
  | { type: "ambiguous"; candidates: string[] } | { type: "notGame" };
export interface MergeItem { source: string; title: string; version: string | null; kind: MergeKind; target: string | null; include: boolean }
export interface MergePlan { id: string; source: string; target: string; copy: boolean; skippedLinks: string[]; items: MergeItem[]; problems: PlanProblem[] }
export interface MergeItemOverride { title?: string; gameFolder?: string; include?: boolean }
export interface MergeOverrides { items: Record<string, MergeItemOverride> }
export const mergePlan = (source: string, overrides: MergeOverrides) => invoke<MergePlan>("merge_plan", { source, overrides });
export const organizerCheck = (planId: string) => invoke<FailedAction[]>("organizer_check", { planId });
export const organizerExecute = (planId: string) => invoke<ExecReport>("organizer_execute", { planId });
export const organizerRuns = () => invoke<RunSummary[]>("organizer_runs");
export const organizerResume = (runId: string) => invoke<ExecReport>("organizer_resume", { runId });
export const organizerUndo = (runId: string) => invoke<ExecReport>("organizer_undo", { runId });
/** Closes an unrecoverable merge run (only a journal line, nothing is restored). */
export const organizerAbandon = (runId: string) => invoke<void>("organizer_abandon", { runId });
export const rescanFull = () => invoke<ScanReport>("rescan_full");
export const setDefaultVersion = (gameId: number, versionId: number | null) => invoke<void>("set_default_version", { gameId, versionId });
export const onOrganizerProgress = (cb: (p: Progress) => void) => listen<Progress>("organizer-progress", (e) => cb(e.payload));

// ---- Add folder (organizer merge mode) ----
/** Per source folder: different title, a chosen existing game (folder name) or include on/off. */
export type MergeOverride = MergeItemOverride;
export const mergeCheck = (planId: string) => invoke<FailedAction[]>("merge_check", { planId });
export const mergeExecute = (planId: string) => invoke<ExecReport>("merge_execute", { planId });
/** Stops a running execution after the current item; the run stays unfinished (resume or undo). */
export const mergeCancel = () => invoke<void>("merge_cancel");
export type DropKind = "unpackedGames" | "archives" | "mixed";
/** Read-only: are the dragged paths folders with extracted games (then Add folder, not import)? */
export const mergeClassifyDrop = (paths: string[]) => invoke<{ kind: DropKind }>("merge_classify_drop", { paths });

// ---- Repair a loose game folder (organizer, repair mode) ----
export interface RepairMove { name: string; from: string; to: string; kind: "game" | "attachment"; isDir: boolean }
export interface RepairPlan {
  gameId: number; title: string; gameDir: string; versionName: string;
  versionSource: "versionTxt" | "folderName" | "exeName" | "default" | "user";
  versionDir: string; moves: RepairMove[]; renameLegacyAttachments: boolean;
  /** Already translated reasons why execution is not possible. */
  problems: string[];
  /** Points of attention that do not block execution. */
  warnings?: string[];
}
/** Read-only proposal; `versionName` empty or omitted = determine automatically. */
export const repairPlan = (gameId: number, versionName?: string | null) => invoke<RepairPlan>("repair_plan", { gameId, versionName: versionName ?? null });
/** Clean up loose files next to real version folders (only into `_attachments`). */
export const tidyPlan = (gameId: number) => invoke<RepairPlan>("tidy_plan", { gameId });
export const tidyExecute = (gameId: number) => invoke<ExecReport>("tidy_execute", { gameId });
export const repairExecute = (gameId: number, versionName?: string | null) => invoke<ExecReport>("repair_execute", { gameId, versionName: versionName ?? null });

// ---- Rename game folders to their title (organizer, rename mode) ----
export interface RenameItem { gameId: number; title: string; from: string; to: string }
export interface RenameSkip { gameId: number; title: string; from: string; reason: string }
export interface RenamePlan { items: RenameItem[]; skipped: RenameSkip[]; problems: string[] }
/** Read-only proposal for the given games, or (`allRj`) all games with an RJ placeholder as folder name. */
export const renamePlan = (gameIds: number[] | null, allRj: boolean) => invoke<RenamePlan>("rename_plan", { gameIds, allRj });
/** Executes the confirmed items (game + target name from the proposal); the backend plans again and refuses on a mismatch. */
export const renameExecute = (items: { gameId: number; to: string }[]) => invoke<ExecReport>("rename_execute", { items });

// ---- Phase 3: import ----
export type JobState = "waiting" | "checking" | "extracting" | "placing" | "done" | "attention" | "skipped";
export type AttentionReason =
  | { type: "noSpace"; needed: number; free: number } | { type: "passwordRequired" } | { type: "wrongPassword" }
  | { type: "corrupt"; detail: string } | { type: "missingVolume"; detail: string } | { type: "notAnArchive" }
  | { type: "notAGame"; detail: string; extracted: boolean } | { type: "unclear"; items: string[] }
  | { type: "ambiguousGame"; candidates: string[] } | { type: "sameVersion"; game: string; folder: string }
  | { type: "unknownVersion"; game: string; folder: string } | { type: "corruptManifest"; game: string }
  | { type: "sourceChanged" } | { type: "placeFailed"; detail: string } | { type: "archiveMoveFailed"; detail: string }
  | { type: "sevenZip"; detail: string } | { type: "failed"; detail: string };
export type UserAction =
  | { type: "retry" } | { type: "skip" } | { type: "asNewGame"; title: string } | { type: "linkToGame"; game: string }
  | { type: "password"; password: string } | { type: "extractAnyway" } | { type: "replace" }
  | { type: "asSeparateVersion" } | { type: "asOneGame" };
export type ActionKind = UserAction["type"];
export interface PartStamp { path: string; size: number; mtime: number }
export interface PlacedGame { title: string; gameFolder: string; versionFolder: string; newGame: boolean; previousVersion: string | null;
  savesCopied: number; savesSkipped: number; savesNote: string | null; extras: number }
export interface ImportResult { placed: PlacedGame[]; archivedTo: string | null; warnings: string[] }
export interface JobView { id: string; archive: string; parts: PartStamp[]; external: boolean; totalBytes: number;
  state: JobState; progress: number | null; attention: AttentionReason | null; decision: UserAction | null;
  stagingKept: boolean; result: ImportResult | null; addedAt: number; updatedAt: number; actions: ActionKind[] }
export interface SevenZipInfo { exe: string; version: string; source: "setting" | "bundled" | "installed" }
export interface HeldGroup { name: string; reason: "downloading" | "missingVolume" }
export interface ImportStatus { pausedReason: string | null; enabled: boolean; sevenZip: SevenZipInfo | null; sevenZipError: string | null;
  inbox: string | null; busy: boolean; held: HeldGroup[]; warning: string | null }
export interface ImportSettings { autoDeleteArchives: boolean; archiveDays: number; moveDroppedArchives: boolean; autostart: boolean; sevenZipPath: string | null }
export type ArchiveLink = { type: "version"; game: string; folder: string; complete: boolean; reason: string | null } | { type: "notFound" };
export interface ArchiveEntry { id: string; parts: string[]; date: string; ageDays: number; sizeBytes: number;
  replacedVersion: boolean; link: ArchiveLink; keepUntil: string | null; daysLeft: number | null }
export interface CleanReport { deleted: string[]; kept: [string, string][]; errors: [string, string][]; freedBytes: number }
export interface ImportProgress { jobId: string; state: JobState; percent: number | null }

export const importStatus = () => invoke<ImportStatus>("import_status");
export const importQueue = () => invoke<JobView[]>("import_queue");
export const importSetEnabled = (enabled: boolean) => invoke<ImportStatus>("import_set_enabled", { enabled });
export const importAction = (jobId: string, action: UserAction) => invoke<void>("import_action", { jobId, action });
export interface FolderImportReport { queued: number; already: number; incomplete: string[]; skipped: string[]; importDisabled: boolean; isInbox: boolean; mtoolPackages: string[]; lePackages: string[] }
export const importAddPaths = (paths: string[]) => invoke<FolderImportReport>("import_add_paths", { paths });
export const importAddFolder = (path: string) => invoke<FolderImportReport>("import_add_folder", { path });
export const importOpenInbox = () => invoke<void>("import_open_inbox");
export const importCancelCurrent = () => invoke<void>("import_cancel_current");
export const archiveList = () => invoke<ArchiveEntry[]>("archive_list");
export const archiveDelete = (ids: string[], force: boolean) => invoke<CleanReport>("archive_delete", { ids, force });
export const archiveKeep = (id: string, days: number) => invoke<string>("archive_keep", { id, days });
export const getImportSettings = () => invoke<ImportSettings>("get_import_settings");
export const setImportSettings = (settings: ImportSettings) => invoke<ImportStatus>("set_import_settings", { settings });
export const onImportQueue = (cb: (q: JobView[]) => void) => listen<JobView[]>("import-queue", (e) => cb(e.payload));
export const onImportProgress = (cb: (p: ImportProgress) => void) => listen<ImportProgress>("import-progress", (e) => cb(e.payload));
export const onLibraryChanged = (cb: () => void) => listen("library-changed", () => cb());

// ---- Phase 4: saves, attachments, play time ----
export type SessionState = "running" | "grace" | "pending" | "waiting";
export interface PlaySessionView { id: string; library: string; gameFolder: string; versionFolder: string; startedAt: number;
  secs: number; state: SessionState; note: string | null; gameId: number | null; versionId: number | null }
export type SaveLocation = "inGame" | "userData";
export interface SaveCandidate { path: string; location: SaveLocation; source: string; exists: boolean; newest: number | null; filePattern: string | null }
export interface RegistryInfo { key: string; exists: boolean; values: number }
export interface ChangedDir { path: string; created: boolean; modified: number; location: SaveLocation; score: number }
export interface SaveProposals { gameFolder: string; sessionStarted: number; foundAt: number; dirs: ChangedDir[]; truncated: boolean }
export interface SaveInfo { overridePath: string | null; overrideRaw: string | null; overrideMissing: boolean; found: SaveCandidate[];
  registry: RegistryInfo | null; proposals: SaveProposals | null; hint: string | null }
export interface SourceLink { site: string; url: string }
export interface VersionDetails { versionId: number; folder: string; sizeBytes: number | null; playtimeSecs: number; addedAt: number; sourceArchive: string | null; mtoolSupported: boolean;
  /** Locale Emulator is validly configured and the version has an exe. */
  jpLocaleAvailable: boolean;
  /** The exe is a 64-bit program (Locale Emulator only works with 32-bit). */
  exe64bit: boolean;
  /** The game looks Japanese (kana/CJK, RJ/VJ code, KiriKiri/AliceSoft or a .le.config). */
  looksJapanese: boolean }
export interface GameDetails { title: string; description: string | null; tags: string[]; developer: string | null; sources: SourceLink[];
  playtimeSecs: number; gameFolder: string | null; manifestError: boolean; playWith: PlayWith | null;
  /** Dismissed hints (`game.json` `hints`). */
  hintsDismissed?: { jpLocale: boolean; mtool: boolean }; versions: VersionDetails[] }
export type AttachmentKind = "pdf" | "text" | "image" | "other";
export interface Attachment { name: string; rel: string; path: string; kind: AttachmentKind; size: number; modified: number }
export interface GameAttachments { files: Attachment[]; inGame: Attachment[]; folder: string | null }
export interface LinkSuggestion { gameId: number; title: string; score: number; sure: boolean }
export interface LooseAttachment extends Attachment { suggestions: LinkSuggestion[] }
export interface AddedFile { name: string; gameId: number | null; copied: boolean; auto: boolean }
export interface AddReport { added: AddedFile[]; skipped: [string, string][] }

export const playSessions = () => invoke<PlaySessionView[]>("play_sessions");
/** Stops waiting for a session started with MTool (memory only). */
export const cancelWaitingSession = (sessionId: string) => invoke<void>("cancel_waiting_session", { sessionId });
export const discardSession = (sessionId: string) => invoke<void>("discard_session", { sessionId });
export const saveInfo = (versionId: number) => invoke<SaveInfo>("save_info", { versionId });
export const openSaveDir = (versionId: number, path: string) => invoke<void>("open_save_dir", { versionId, path });
export const setSaveOverride = (versionId: number, path: string | null) => invoke<SaveInfo>("set_save_override", { versionId, path });
export const dismissSaveProposals = (versionId: number) => invoke<void>("dismiss_save_proposals", { versionId });
export const gameDetails = (gameId: number) => invoke<GameDetails>("game_details", { gameId });
export const setGameTitle = (gameId: number, title: string) => invoke<void>("set_game_title", { gameId, title });
export const listAttachments = (gameId: number) => invoke<GameAttachments>("list_attachments", { gameId });
export const looseAttachments = () => invoke<LooseAttachment[]>("loose_attachments");
export const addAttachments = (paths: string[], gameId: number | null) => invoke<AddReport>("add_attachments", { paths, gameId });
export const addAttachmentsFromFolder = (path: string) => invoke<AddReport>("add_attachments_from_folder", { path });
export const linkAttachment = (rel: string, gameId: number) => invoke<void>("link_attachment", { rel, gameId });
export const unlinkAttachment = (gameId: number, rel: string) => invoke<void>("unlink_attachment", { gameId, rel });
export const openAttachment = (path: string) => invoke<void>("open_attachment", { path });
export const openAttachmentsFolder = (gameId: number | null) => invoke<void>("open_attachments_folder", { gameId });
export const onPlaySessions = (cb: (s: PlaySessionView[]) => void) => listen<PlaySessionView[]>("play-sessions", (e) => cb(e.payload));
export const onAttachmentsChanged = (cb: () => void) => listen("attachments-changed", () => cb());
export interface SaveProposalsEvent { gameFolder: string; gameId: number }
export const onSaveProposals = (cb: (p: SaveProposalsEvent) => void) => listen<SaveProposalsEvent>("save-proposals", (e) => cb(e.payload));

// --- Metadata (scrapers) ---
export type MetaStateName = "linked" | "needsChoice" | "notFound" | "error";
export type MetaConfidence = "sure" | "likely" | "unlikely";
/** Fields of the site candidate have snake_case names (`rj_code`, `raw_title`). */
export interface MetaCandidate { site: string; title: string; url: string; thumb: string | null; developer: string | null;
  version: string | null; rj_code: string | null; raw_title: string | null }
export interface RankedCandidate { candidate: MetaCandidate; score: number; confidence: MetaConfidence }
export interface MetaSourceLink { site: string; url: string; fetchedAt?: number; version?: string }
/** A site where the manual search failed; `message` may start with `[CODE]`. */
export interface SiteError { site: string; message: string }
export interface SearchResult { candidates: RankedCandidate[]; errors: SiteError[] }
/** Additional fields (phase 6), read-only; the origin is in `fieldSources`. */
export interface MetaExtra { publisher: string | null; released: string | null; rating: number | null; ageRating: string | null;
  altTitles: string[]; externalIds: Record<string, string>; hasLogo: boolean; hasHero: boolean }
export interface MetaInfo { state: MetaStateName | null; checkedAt: number | null; message: string | null; sources: MetaSourceLink[];
  candidates: RankedCandidate[]; latestVersion: string | null; latestVersionSite: string | null; updateAvailable: boolean; userEdited: string[];
  /** Origin per field (`externalIds.<key>` for external ids) and, per source, the tags that source contributed. */
  fieldSources: Record<string, string>; tagSources: Record<string, string[]>; queued: boolean; running: boolean; unlinked: boolean; readOnly: boolean; extra: MetaExtra }
export interface ApplyReport { coverSaved: boolean; screenshotsSaved: number; imagesFailed: number; imagesSkipped: number;
  fieldsSet: string[]; keptUserEdited: string[]; latestVersion: string | null; updateAvailable: boolean }
export type MetaField = "description" | "tags" | "developer";
/** Error messages can start with [READ_ONLY], [BLOCKED], [LOGIN_REQUIRED] or [META_URL_UNKNOWN]. */
export const metaStatus = (gameId: number) => invoke<MetaInfo>("meta_status", { gameId });
export const metaSearch = (gameId: number, query: string | null = null) => invoke<SearchResult>("meta_search", { gameId, query });
export const metaLink = (gameId: number, url: string) => invoke<ApplyReport>("meta_link", { gameId, url });
export const metaUnlink = (gameId: number, site: string) => invoke<void>("meta_unlink", { gameId, site });
export const metaRefresh = (gameId: number) => invoke<void>("meta_refresh", { gameId });
/** Clears the game's own images, unedited texts, version and links. */
export const metaClear = (gameId: number) => invoke<void>("meta_clear", { gameId });
/** Number of newly scheduled games. */
export const metaScanAll = () => invoke<number>("meta_scan_all");
/** Empties the "Fetch all" queue. */
export const metaScanStop = () => invoke<void>("meta_scan_stop");
/** "Fill in for all games": number of newly scheduled games (additional sources). */
export const metaEnrichAll = () => invoke<number>("meta_enrich_all");
export const metaEnrichPause = () => invoke<void>("meta_enrich_pause");
export const metaEnrichResume = () => invoke<void>("meta_enrich_resume");
export interface QueueStatus { queued: number; done: number; total: number; paused: boolean; blockedSources: string[] }
export const metaQueueStatus = () => invoke<QueueStatus>("meta_queue_status");
/** Metadata state of several games in one call; unknown games are missing. */
export interface MetaBrief { gameId: number; state: MetaStateName | null; queued: boolean; running: boolean }
export const metaStates = (gameIds: number[]) => invoke<MetaBrief[]>("meta_states", { gameIds });
/** Manual search at a single source (even if it is off). */
export const metaSearchSite = (gameId: number, site: string, query?: string) =>
  invoke<SearchResult>("meta_search_site", { gameId, site, query: query ?? null });
/** One cheap request to the source; fails with an error message if the source is unusable. */
/** F95 candidates of a game with a different main source (for the "not yet linked to F95" notice). */
export const metaF95Candidates = (gameId: number) => invoke<RankedCandidate[]>("meta_f95_candidates", { gameId });
export const sourceTest = (site: string) => invoke<void>("source_test", { site });
export const metaSetField =(gameId: number, field: MetaField, value: string | string[]) =>
  invoke<void>("meta_set_field", { gameId, field, value });
export const metaResetField = (gameId: number, field: MetaField) => invoke<void>("meta_reset_field", { gameId, field });
export const setAutoMetadata = (enabled: boolean) => invoke<void>("set_auto_metadata", { enabled });
/** A known archive password; `site` only for the built-in ones. */
export interface KnownPassword { password: string; site: string | null }
/** Built-in site passwords followed by the custom list, in the order they are tried. */
export const knownArchivePasswords = () => invoke<KnownPassword[]>("known_archive_passwords");
export const setArchivePasswords = (passwords: string[]) => invoke<void>("set_archive_passwords", { passwords });
/** F95Zone: only logged in or not, never the username. */
export interface F95Status { loggedIn: boolean; enabled: boolean }
export const f95LoginOpen = () => invoke<void>("f95_login_open");
/** `enable`: turn F95 on immediately if the session turns out to be logged in (after logging in). */
export const f95Status = (enable = false) => invoke<F95Status>("f95_status", { enable });
export const f95SetEnabled = (enabled: boolean) => invoke<void>("f95_set_enabled", { enabled });
/** Update check: time of the last run (unix seconds) and how many games now have a label. */
export interface UpdateCheckStatus { lastRun: number | null; running: boolean; lastUpdates: number; lastErrors: string[] }
export interface CheckReport { checked: number; updates: number; errors: string[] }
export interface UpdateCheckProgress { done: number; total: number }
export const updateCheckStatus = () => invoke<UpdateCheckStatus>("update_check_status");
/** "Check now"; returns `[BUSY]` if a check is already running. */
export const updateCheckNow = () => invoke<CheckReport>("update_check_now");
export const onUpdateCheckProgress = (cb: (p: UpdateCheckProgress) => void) =>
  listen<UpdateCheckProgress>("update-check-progress", (e) => cb(e.payload));
export interface MetaChanged { gameId: number }
export interface MetaProgress { done: number; total: number }
export const onMetaChanged = (cb: (e: MetaChanged) => void) => listen<MetaChanged>("meta-changed", (e) => cb(e.payload));
export const onMetaProgress = (cb: (p: MetaProgress) => void) => listen<MetaProgress>("meta-progress", (e) => cb(e.payload));
/** Absolute paths in `_media\`; only files that exist. */
export interface MetaMedia { cover: string | null; screenshots: string[] }
export const metaMedia = (gameId: number) => invoke<MetaMedia>("meta_media", { gameId });
/** Thumbnail of a search result as a data URL (the webview does not load external URLs itself). */
export const metaThumb = (url: string) => invoke<string>("meta_thumb", { url });
/** Stores the SteamGridDB key (`sgdb`) or Bangumi token (`bangumi`); empty clears the value. */
export const setSourceSecret = (site: "sgdb" | "bangumi", value: string) =>
  invoke<void>("set_source_secret", { site, value });
export interface MtoolStatus { path: string | null; valid: boolean }
export const mtoolStatus = () => invoke<MtoolStatus>("mtool_status");
/** Stores the MTool folder (must contain `Tool\MTool.exe`); `null` clears. */
export const mtoolSetPath = (path: string | null) => invoke<void>("mtool_set_path", { path });
/** Looks for MTool in the known locations; changes nothing. */
export const mtoolDetect = () => invoke<string | null>("mtool_detect");
/** Installs or updates MTool from the official zip; returns the new MTool folder. */
/** `targetDir` is the parent folder (MTool goes in `<folder>\MTool`); `null` is the managed folder. */
export const mtoolInstall = (zipPath: string, targetDir: string | null = null) => invoke<string>("mtool_install", { zipPath, targetDir });
/** Default parent folder for MTool. */
export const mtoolDefaultInstallDir = () => invoke<string>("mtool_default_install_dir");
export interface LocaleEmuStatus { path: string | null; valid: boolean;
  /** Only LECommonLibrary.dll is missing (only the 2.5.0.1 update zip was extracted). */
  missingCommon: boolean }
export const localeEmuStatus = () => invoke<LocaleEmuStatus>("locale_emu_status");
/** Stores the Locale Emulator folder (must contain LEProc.exe, LoaderDll.dll, LocaleEmulator.dll and LECommonLibrary.dll); `null` clears. */
export const localeEmuSetPath = (path: string | null) => invoke<void>("locale_emu_set_path", { path });
/** Looks for Locale Emulator in the known locations; changes nothing. */
export const localeEmuDetect = () => invoke<string | null>("locale_emu_detect");
/** Opens the configured LE folder in Explorer (to run LEInstaller.exe there yourself). */
export const localeEmuOpenFolder = () => invoke<void>("locale_emu_open_folder");
/** Installs or updates Locale Emulator from the official zip; returns the folder with LEProc.exe. */
/** `targetDir` is the parent folder (LE goes in `<folder>\LocaleEmulator`); `null` is the managed folder. */
export const localeEmuInstall = (zipPath: string, targetDir: string | null = null) => invoke<string>("locale_emu_install", { zipPath, targetDir });
/** Default parent folder for Locale Emulator. */
export const localeEmuDefaultInstallDir = () => invoke<string>("locale_emu_default_install_dir");
export const setVndbEroTags = (enabled: boolean) => invoke<void>("set_vndb_ero_tags", { enabled });
/** Turns a metadata source on/off (F95: use `f95SetEnabled`). */
export const setSourceEnabled = (site: string, enabled: boolean) =>
  invoke<void>("set_source_enabled", { site, enabled });
export const setLayout = (layout: Layout) => invoke<void>("set_layout", { layout });
export const setTileShape = (shape: TileShape) => invoke<void>("set_tile_shape", { shape });
/** Stores the filters; returns the cleaned-up list. */
export const setSavedFilters = (filters: SavedFilter[]) =>
  invoke<SavedFilter[]>("set_saved_filters", { filters });


/** Opens the page of a linked source in the browser (the URL comes from game.json). */
export const openSourcePage = (gameId: number, site: string) => invoke<void>("open_source_page", { gameId, site });
/** Game id of the download page opened less than 24 hours ago. */
export const downloadHint = () => invoke<number | null>("download_hint");
