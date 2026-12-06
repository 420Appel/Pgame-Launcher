# Pgame Launcher: developer guide

Pgame Launcher is a Windows 11 launcher (a Steam-like library) for roughly 400 offline games: one list, a detail page per game with a Play button, info, screenshots, attachments and versions. It also imports archives, reorganises messy folders, tracks playtime and fetches metadata from several sites.

This document explains how the project is built and what each part does. It is written from the code. Where the code and this file disagree, the code wins, except for the safety rules: **[AGENTS.md](AGENTS.md) is authoritative and must be read before you touch any file operation** (see [section 9](#9-safety-rules)). AGENTS.md and the code comments are in English. Dutch is the source language of the UI texts.

Contents: [1 Stack](#1-stack-and-versions) · [2 Getting started](#2-getting-started) · [3 Commands](#3-commands) · [4 Architecture](#4-architecture) · [5 Backend map](#5-backend-module-map) · [6 Frontend map](#6-frontend-map) · [7 Library layout](#7-on-disk-library-layout) · [8 Per-PC data](#8-per-pc-data-and-portable-mode) · [9 Safety rules](#9-safety-rules) · [10 Metadata](#10-metadata-pipeline) · [11 Start methods](#11-start-methods-and-plug-ins) · [12 Testing](#12-testing-conventions) · [13 i18n](#13-i18n) · [14 Release](#14-release-process) · [15 How features are made](#15-how-features-are-made) · [16 Credits & licences](#16-credits--licences)

## 1. Stack and versions

- Tauri 2 (Rust holds all logic) plus Svelte 5 / TypeScript on SvelteKit with `adapter-static` (SPA mode: `ssr = false`, fallback `index.html`) for the UI.
- Windows 11 only. The backend uses the Win32 API directly (`windows-sys`) and WebView2.
- Product name `Pgame Launcher`, identifier `app.pgamelauncher`, window label `main` (the window is created at runtime, see [section 8](#8-per-pc-data-and-portable-mode)).
- Current version `1.0.0` (in `tauri.conf.json`, `Cargo.toml` and `package.json`).

Versions below come from the manifests (`src-tauri/Cargo.toml`, `package.json`); "locked" is what the lockfiles resolve to at the time of writing.

| Area | Manifest | Locked |
|---|---|---|
| Rust edition | 2024 (needs a recent stable Rust; there is no `rust-toolchain` file) | n/a |
| `tauri` (features `tray-icon`, `protocol-asset`) | `~2.12` | 2.12.7 |
| `tauri-build` | `~2.7` | 2.7.6 |
| `wry` (pulled in by Tauri) | n/a | 0.57.4 |
| `webview2-com` | `=0.39.1` (pinned to match `wry`; used for `ExecuteScript` in the hidden F95 window) | 0.39.1 |
| `rusqlite` (feature `bundled`) | 0.43.0 | 0.43.0 |
| `reqwest` (blocking, rustls, no default features) | 0.12 | 0.12.28 |
| `scraper` (HTML parsing) | 0.29.0 | 0.29.0 |
| `windows-sys` | 0.61 | n/a |
| `chrono`, `uuid`, `serde`, `serde_json`, `dirs` | 0.4, 1, 1, 1, 7.0.0 | n/a |
| `tauri-plugin-dialog` | 2.8.4 | 2.8.4 |
| `tauri-plugin-opener` | 2 | 2.7.3 |
| `tauri-plugin-single-instance` | `~2.5` | 2.5.5 |
| `tauri-plugin-autostart` | `~2.7` | 2.7.0 |
| `tauri-plugin-notification` | `~2.8` | 2.8.1 |
| `tempfile` (dev-dependency) | 3.27.0 | n/a |
| `svelte` | `^5.56.3` | 5.59.2 |
| `@sveltejs/kit` | `^2.65.1` | 2.70.4 |
| `vite` | `^8.0.16` | 8.4.0 |
| `vitest` | `^5.1.2` | 5.1.2 |
| `typescript` | `~6.0.3` | 6.0.3 |
| `svelte-check` | `^4.6.0` | 4.7.8 |
| `@tauri-apps/api` | `~2.12.0` | 2.12.5 |
| `@tauri-apps/cli` | `^2` | 2.13.0 |
| `@lucide/svelte` (icons) | `^1.86.0` | 1.86.0 |

Other things that ship with the app: a bundled 7-Zip (`src-tauri/resources/7zip/7z.exe`, `7z.dll`, `License.txt`, listed under `bundle.resources`; provenance in `resources/7zip/SOURCE.md`) and third-party notices in `THIRD_PARTY_LICENSES.md`.

Release profile (`Cargo.toml`): `codegen-units = 1`, `lto = true`, `opt-level = 3`, `panic = "unwind"`, `strip = true`.

## 2. Getting started

Prerequisites:

- **Windows 11.** Nothing else is supported.
- **Rust** through [rustup](https://rustup.rs/) (edition 2024 means a recent stable toolchain) plus the MSVC build tools that rustup asks for.
- **Node.js** with npm (no version is pinned in the repo; use a current LTS that Vite 8 supports).
- **WebView2 runtime** (present on Windows 11).

```powershell
git clone https://github.com/420Appel/Pgame-Launcher.git
cd Pgame-Launcher
npm ci
npm run tauri dev
```

`npm run tauri dev` runs `npm run dev` (Vite on `http://localhost:1420`, strict port, from `build.beforeDevCommand`) and starts the Rust app against it.

If `cargo` is not found in Git Bash (or any fresh shell), rustup installs it in `~/.cargo/bin`, which is not always on `PATH`:

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cargo --version
```


Never point a development run or a test at your real library: AGENTS.md rule 4 allows the real library only after explicit OK from the owner. To get a throw-away library with the messy layout the organizer is built for, use the `fixtures` feature ([section 12](#12-testing-conventions)):

```powershell
cd src-tauri
cargo run --example fake_library --features fixtures -- C:\temp\fake-lib
```

The example refuses a folder that already contains something.

## 3. Commands

| Purpose | Command (folder) |
|---|---|
| Dev app | `npm run tauri dev` (repo root) |
| Rust tests | `cargo test` (`src-tauri`) |
| Rust tests including end-to-end tests | `cargo test --features fixtures` (`src-tauri`) |
| Frontend tests | `npm test` (`vitest run --passWithNoTests`) |
| Type check | `npm run check` (`svelte-kit sync` plus `svelte-check`) |
| Format check | `cargo fmt --check` (`src-tauri`) |
| Lint | `cargo clippy --all-targets -- -D warnings` (`src-tauri`) |
| Frontend build only | `npm run build` (output in `build/`) |

Quality gates before you hand work over (the SDD plans list exactly these five):

```powershell
cd src-tauri
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cd ..
npm test
npm run check
```

Note that AGENTS.md lists `cargo clippy -- -D warnings`; the plans use `--all-targets`, which also lints tests and examples and is the stricter of the two. Use `--all-targets`.

The vitest config (`vite.config.js`) excludes `node_modules`, `.claude/**` (agent worktrees) and `temp Pgames/**` from the test run.

### End-to-end tests and the `fixtures` feature

`src-tauri/Cargo.toml` defines `[features] fixtures = []`. It exists. It compiles `src/fixtures.rs` (fake libraries and fake archives; also compiled for unit tests via `cfg(test)`) and is required by:

- the example `fake_library` (`required-features = ["fixtures"]`);
- the integration tests in `src-tauri/tests/` (`import_e2e.rs`, `organizer_e2e.rs`, `phase4_e2e.rs`, `phase5_e2e.rs`, `phase6_e2e.rs`), each of which starts with `#![cfg(feature = "fixtures")]`. Without the feature they compile to nothing, so a plain `cargo test` does not run them.

So the full Rust run is `cargo test --features fixtures`.

### Builds

```powershell
# Only the exe (no installer). Output: src-tauri\target\release\pgame-launcher.exe
npx tauri build --no-bundle

# Full build including the NSIS installer (bundle target "nsis" in tauri.conf.json)
npx tauri build
```

- `--no-bundle` is a Tauri CLI flag; it builds only the executable.
- The full `tauri build` creates the NSIS installer. Tauri fetches the NSIS tooling the first time it needs it, so the first installer build needs network access and is slower; later builds reuse it. (This is Tauri's behaviour, not something this repo configures.)
- Both run `npm run build` first (`build.beforeBuildCommand`).
- **The build fails while the launcher is running**, because Windows keeps the exe locked and the linker cannot overwrite it. Quit the launcher, including its tray icon (closing the window only hides it to the tray, see `background.rs`), before building.
- To keep a release build from colliding with a running dev build, or to share one build cache between several worktrees, set `CARGO_TARGET_DIR` to a separate directory:

```powershell
$env:CARGO_TARGET_DIR = "C:\build\pgame-target"
npx tauri build --no-bundle
```


Installer details from `tauri.conf.json` and `src-tauri/windows/hooks.nsh`: `installMode` is `currentUser`, languages Dutch and English with a language selector. The uninstall hook removes the autostart registry value, and only when the user ticks "delete application data" also `%APPDATA%\PgameLauncher` and `<install dir>\data`. It never touches a game library or `%LOCALAPPDATA%\PgameLauncher\tools`.

## 4. Architecture

```
Svelte 5 UI (src/)                    Rust backend (src-tauri/src/)
  routes/+page.svelte   <-- invoke -->  *_commands.rs / commands.rs   (thin #[tauri::command] wrappers)
  lib/api.ts (typed)    <-- events --   do_* functions, workers, library, journal, fsops
                                          |
                                          v
                              library root on disk (common\, inbox\, ...) + .launcher\ (SQLite index, journals, caches)
                              per-PC data (settings.json, tools, WebView2 data)
```

- **Rust holds all logic and all file access.** The frontend only renders, collects input and calls commands. There is no Node/server side: SvelteKit runs in SPA mode and `+layout.ts` loads the language from the settings before the first render.
- **IPC commands** are `#[tauri::command]` functions registered in one `tauri::generate_handler![...]` list in `src-tauri/src/lib.rs`. They live in `commands.rs` (settings, library, launch targets, tool paths) and in feature files named `*_commands.rs`: `organizer_commands`, `import_commands`, `play_commands`, `scrape_commands`, `f95_commands`, `update_commands`. The convention (stated in the module headers) is: the real work sits in plain functions (`do_*` and friends) that can be tested without a GUI; the commands are thin wrappers that run blocking work off the UI thread (`commands::blocking`) and emit progress as events.
- **Typed frontend access:** `src/lib/api.ts` wraps every `invoke` call and holds the TypeScript mirrors of the Rust types (`GameSummary`, `VersionInfo`, ...). Add a command in Rust, register it in `lib.rs`, then add the wrapper in `api.ts`.
- **Errors** cross IPC as strings. A backend error can start with a language-independent code like `[NOT_ORGANIZED]` (`src/lib/errors.ts` strips it for display; `play_commands.rs` defines `NOT_ORGANIZED_CODE`).
- **Events** (backend `emit`, frontend `listen`):

| Event | Payload / meaning |
|---|---|
| `library-changed` | the library was rescanned or changed; the UI reloads its list |
| `import-queue` | the import queue (`JobView[]`) changed |
| `import-progress` | progress of the job being extracted/placed |
| `organizer-progress` | `{ done, total, current }` of an organizer run |
| `play-sessions` | list of running or waiting play sessions |
| `save-proposals` | save-folder proposals found after a session |
| `attachments-changed` | attachments of a game or the loose attachments changed |
| `meta-changed` | `{ gameId }`: metadata of a game changed |
| `meta-progress` | `{ done, total }` of the metadata queue |
| `update-check-progress` | `{ done, total }` of the update check |

- **`AppState`** (`commands.rs`) is the shared state, managed by Tauri as `Arc<AppState>` (`SharedState`). Its fields:
  - `settings_dir`, `settings_lock` (read-modify-write of settings goes through `update_settings` under one lock);
  - `library: Mutex<Option<Library>>` plus `open_error` (why the stored library could not be opened);
  - `plan` and `merge_plan`: the last organizer proposal and the last "Add folder" proposal;
  - `import: ImportState` (queue, worker threads), `organizer_busy` and `merge_cancel` (atomic flags), `resource_dir` (for the bundled 7-Zip);
  - `play: PlayState` (the playtime tracker and running starts), `meta: MetaWork` (metadata queue, shared fetcher, the `game.json` edit lock), `updates: UpdateState`, `download_hint`.
- **Lock order** (documented in the module headers; never reverse it): `AppState::library` then `import.queue` then `play.tracker`. The metadata worker has `MetaState::edit` then `library`, and never holds the library lock during network traffic. The tracker never holds its lock while calling the `SessionSink`.
- **Start-up** (`lib.rs::run`): resolve the settings directory (`paths`), load settings, open the library (`Library::open`; failure leaves it `None` with the reason in `open_error`, the frontend then opens the settings), register plugins (single-instance, autostart with `--hidden`, notification, dialog, opener), create the main window from config (so the WebView2 user data folder can be set), set the UI language, relocate 7-Zip, set up the tray, sync autostart, and start the background threads: `import_worker`, the play tracker, the F95 `WebviewFetcher` (as the metadata fetcher), the update schedule and the metadata worker.
- **Capabilities** (`src-tauri/capabilities/default.json`): only the `main` window; `core:default`, `dialog:default` and `opener:allow-open-url` limited to `https://*`. The F95 windows get no capability at all ([section 10](#10-metadata-pipeline)).
- **CSP** (`tauri.conf.json`): `default-src 'self'`; images from `self`, `asset:`, `http://asset.localhost` and `data:`; `connect-src` only `ipc:` and `http://ipc.localhost` (plus the Vite dev server in `devCsp`). The asset protocol is enabled with an empty scope list; the frontend turns a local path into a URL with `convertFileSrc` (`src/lib/media.ts`) for paths the backend returned.

## 5. Backend module map

All under `src-tauri/src/`. Modules in `lib.rs` marked `cfg(test)` or `fixtures` only exist in tests or with that feature.

| Module | What it does |
|---|---|
| `main.rs`, `lib.rs` | Entry point; `run()` wires plugins, state, window, threads and the command list. |
| `commands.rs` | `AppState`, `update_settings`, `blocking`; commands for settings, library path, rescans, launching a version, default version, MTool/LE paths, tile/layout and saved filters. |
| `settings.rs` | `settings.json` (per PC): library path, organizer target, import options, language, source toggles, API keys (never logged; `Debug` masks them), saved filters, MTool/LE paths. `SOURCE_IDS` and the default on/off per source. |
| `paths.rs` | Where per-PC data lives: AppData, or `data\` next to the exe in portable mode. |
| `library.rs` | `Library`: the SQLite index (`<lib>\.launcher\library.db`), the per-PC lock file, scanning `common\`, `game.json` read/write under the edit rules, session commits, version/default logic, read-only mode. |
| `manifest.rs` | The `game.json` types (`GameManifest`, `ManifestVersion`, `Media`, `SourceLink`, `MetaStatus`, `Hints`, `PlayWith`). Unknown fields are kept (`#[serde(flatten)] extra`). |
| `model.rs` | Shared types: `Engine`, `ParsedName`, `LaunchTarget`, `GameSummary`, `VersionInfo`, `ScanReport`. |
| `naming.rs`, `foldernames.rs` | Parse folder/archive names (title, version, site tags), `title_key`, version comparison; sanitise and uniquify folder names (reserved Windows names, etc.). |
| `scan/` | `walk` finds game roots, `engine` detects the engine from characteristic files, `exe` ranks and picks the launch target and skips helper exes. |
| `fsops.rs` | The only safe file primitives: `extended` (`\\?\` paths), `safe_rename`, `copy_new_file`, `write_atomic[_bytes]`, `volume_of`, `same_volume`, `free_space`, `is_within`. |
| `journal.rs` | Append-only JSON Lines journal (`Action`, `Record`), replay into run state, run listing. |
| `organizer/` | `plan` (messy library to `common\`, pure), `exec` (execute, resume, undo with journal), `merge` + `merge_exec` ("Add folder"), `repair` (loose game folder, and "Tidy"), `rename` (folder rename), `archives` (group zip/rar/7z and multi-part archives). |
| `organizer_commands.rs` | Commands for all organizer modes: `organizer_*`, `merge_*`, `repair_*`, `tidy_*`, `rename_*`. |
| `import/` | The import pipeline: `watch` (inbox watcher), `queue` (persistent queue), `pipeline` (extract to staging, analyse), `unpeel` + `folder_scan`, `matching` (link to an existing game, version decision), `place` (commit with journal and crash recovery), `saves` (carry over saves), `staging`, `passwords`, `archive_clean` (archive overview and cleanup). |
| `import_commands.rs`, `import_worker.rs` | Import commands (queue, drop, archive management, import settings, MTool/LE installers); the worker thread (one extraction at a time) and the inbox watcher thread. |
| `sevenzip.rs` | Runs the bundled `7z.exe` (absolute path, no shell, no PATH, no stdin) to list, test and extract; fake extractor for tests. |
| `play/` | Playtime: `clock` (pure session clock), `session` (session files with crash recovery), `proc` (job object without kill-on-close plus a Toolhelp snapshot; the `unsafe` code), `tracker`. |
| `play_commands.rs` | Launch commands (normal, MTool, Locale Emulator), waiting sessions, save-folder info and overrides, game details, titles, attachments commands. |
| `launch.rs` | Builds and starts a launch plan (exe or html), tracked spawn, elevation detection, open folder/document. |
| `saves/` | Read-only save-folder resolution per engine (`resolve`), known user folders (`known`), registry (Unity PlayerPrefs, `registry`), fallback "changed folders" detection (`changed`). |
| `attachments.rs` | Per-game and loose attachments: list, link by name, safe open, move into the library. |
| `mtool.rs`, `locale_emu.rs` | The MTool and Locale Emulator plug-ins ([section 11](#11-start-methods-and-plug-ins)). |
| `scrape/` | Metadata: `Source`/`MetaSource` traits and one file per site (`f95`, `kimochi`, `otomi`, `ryuu`, `dlsite`, `vndb`, `egs`, `fanza`, `bangumi`, `sgdb`), `fetch` (HTTP with rules and cache), `webview_fetch` (hidden F95 window), `matching`, `merge`, `apply`, `normalize`, `worker`, `folder_cache`, `model`, `util`. |
| `scrape_commands.rs`, `f95_commands.rs` | Metadata commands and the queue thread; F95 login window, status and on/off. |
| `updates/` | `run` (update check), `f95check` (`checker.php`), `schedule` (daily), `status` (is a newer version available per game). |
| `update_commands.rs` | Update-check commands and thread, "open source page", download hint. |
| `background.rs` | Tray icon, close-to-tray, autostart sync, notifications, clean shutdown, `--hidden` start. |
| `i18n.rs`, `i18n_msgs.rs` | Backend message tables (NL/EN) and lookup ([section 13](#13-i18n)). |
| `fixtures.rs`, `test_support.rs` | Fake libraries/archives (feature `fixtures` or tests) and small test helpers. |

## 6. Frontend map

There is a single route: `src/routes/+page.svelte` (about 540 lines) is the app shell. It holds the global state (`games`, `view`, `selectedId`, `queue`, `sessions`, ...), loads data through `$lib/api`, listens to the events above, handles drag-and-drop (archives, folders, attachments) and switches views: `library`, `organizer`, `import`, `attachments`, `wiki`. `+layout.ts` sets `ssr = false` and loads the language.

**Layouts.** `Settings.layout` is `steam` (default: `Sidebar` plus `HomeGrid`) or `ubiquity` (`components/ubiquity/`: `UbiquityShell`, `IconRail`, `UbHome`, `UbLibrary`, `UbHero`, `CarouselRow`, `UbTile`; tile shape `portrait` or `square`).

Main components in `src/lib/components/`:

| Component | Role |
|---|---|
| `GameDetail`, `PlayButton`, `InfoTab`, `ScreenshotsTab`, `VersionsTab`, `AttachmentsTab`, `SavePanel`, `ExePicker`, `Cover` | The game detail page: Play with the start method, info and provenance, screenshots, versions, attachments, save folders, choosing the exe. |
| `Sidebar`, `HomeGrid`, `SearchBar`, `FilterPanel`, `SavedFilters` | Library list, search and filters. |
| `OrganizerPage`, `MergePanel`, `RepairDialog`, `RenameDialog`, `TitleDialog` | Organizer (reorganise, "Add folder", repair/tidy, rename) and title editing. |
| `ImportPage`, `ArchivePanel`, `LooseAttachments` | Add games tab: drop box, queue, "needs attention", archive overview, loose attachments. |
| `MetadataDialog`, `SourcesSettings` | Linking a game to sites, per-field editing, source toggles and keys, F95 login. |
| `SettingsDialog`, `ToolInstallDialog`, `ConfirmDialog` | Settings, MTool/Locale Emulator install location, confirmations. |
| `WikiPage` | In-app reference (English); content in `lib/wiki/content.ts`, markup in `markup.ts`, search in `search.ts`. |

`src/lib/` helpers (pure TypeScript, mostly with a `*.test.ts` next to them):

| File | Role |
|---|---|
| `api.ts` | Typed `invoke`/`listen` wrappers and the TypeScript types of the backend. |
| `filter.ts`, `facets.ts`, `search.ts` | Filtering, sorting, facets and search normalisation. |
| `grid.ts`, `ubiquity.ts`, `added.ts`, `icons.ts` | Ubiquity grid/hero helpers, "recently added", filter icons (same ids and order as `FILTER_ICONS` in Rust). |
| `play.ts`, `startMethod.ts` | Playtime formatting, which start methods are available and which is shown on Play. |
| `meta.ts`, `provenance.ts` | Confidence labels of candidates; which source set which field or tag. |
| `organizer.ts`, `merge.ts`, `repair.ts`, `rename.ts`, `importer.ts`, `attachments.ts`, `mtoolInstall.ts` | Logic behind the matching pages and dialogs (validation, row state, drop handling, install location). |
| `runner.ts`, `errors.ts`, `startup.ts`, `format.ts`, `media.ts`, `focus.ts` | Command error handling (`action` clears the error, `quiet` never does), error-code stripping, start-up rules, number/size formatting, `convertFileSrc` wrapper, autofocus action. |
| `i18n/` | `index.svelte.ts` (`t`, `tn`, `setLang`), `nl.ts` (source), `en.ts`, `guard.test.ts`, `i18n.test.ts`. |

Styling is global (`src/app.css`), dark Steam-like theme.

## 7. On-disk library layout

The library path is chosen in the settings and stored per PC. The launcher writes only inside it (plus per-PC data, [section 8](#8-per-pc-data-and-portable-mode)). `Library::open` creates `common`, `inbox` and `archive` when the chosen folder is completely empty (checked before `.launcher` is created, and never on a read-only library); a folder with any content, even only `.launcher`, is left alone and only the Organizer converts it. `Library::layout()` is `Organized` when `<lib>\common` exists, otherwise `Legacy` (the phase-1 layout with game folders anywhere under the root). Several features (for example the play tracker's session files and some write commands) check for the organized layout.

```
<library>\
  common\
    <Game>\
      game.json                 one per game
      <version>\                the game files of one version (whole folder, so saves travel along)
      _media\                   images downloaded by the metadata scraper
      _attachments\             manuals, walkthroughs, ...
  _attachments\                 loose attachments, not yet linked to a game
  inbox\                        drop archives here; the watcher waits until they are complete
  staging\<job-id>\             extraction area of the import (own staging, may be deleted)
  archive\<date>\               imported archives (YYYY-MM-DD)
    _replaced\<Game>\<version>  versions that were replaced by an import
  .launcher\                    launcher data (below)
```

**`game.json`** (`manifest.rs`, `schema` 1, camelCase). Main fields:

| Field | Meaning |
|---|---|
| `schema`, `id` (uuid), `title`, `addedAt` | identity |
| `versions[]` | per version: `folder`, `version`, `label`, `engine`, `launch` (`{kind: exe/html, path}` relative to the version folder), `userOverride`, `addedAt`, `sizeBytes`, `lastPlayed`, `originalName`, `sourceArchive`, `fileCount`, `playtimeSecs` |
| `defaultVersion`, `saveDirOverride` | pinned version; explicit save folder |
| `lastPlayed`, `playtimeSecs`, `recentSessions` | playtime totals; last 20 session ids (makes committing a session idempotent) |
| `sources[]`, `externalIds`, `metaStatus` | links to sites (`site`, `url`, `fetchedAt`, `version`, `baselineVersion`), ids per site (`rj`, `vndb`, `egs`, `fanza`, `bangumi`, `sgdb`), link state |
| `tags`, `description`, `developer`, `publisher`, `released`, `rating`, `ageRating`, `altTitles`, `latestVersion` | metadata |
| `userEdited`, `fieldSources`, `tagSources` | user-edited fields (scrapers never overwrite them) and provenance |
| `media` | files in `_media\` (`cover`, `screenshots`, `logo`, `hero`) with their source URLs |
| `playWith`, `hints` | start method `mtool` or `jpLocale` (absent = normal); dismissed tips |

Unknown fields and unknown `playWith` values are tolerated, so an older launcher does not refuse a newer file.

**`.launcher\`**:

| Path | Content |
|---|---|
| `library.db` | SQLite index (tables `games`, `versions`). Rebuildable from the `game.json` files. |
| `lock` | Name of the PC that owns the index; another PC opens the library read-only until "take over". |
| `journal\` | Organizer journals `<run-id>.jsonl`, `<run-id>.plan.json`, a `<run-id>.merge.json` mode marker (text `move`, `copy`, `repair` or `rename`), `<run-id>.<seq>.game.json.bak` copies, and `<run-id>.reconciled` markers for rename runs. |
| `import\` | `queue.json` (persistent import queue), `archive-keep.json`, `deletions.jsonl` (journal of archive deletions). |
| `sessions\` | `<id>.json` of running play sessions; survive a crash so playtime can still be booked. |
| `save_proposals.json` | Save-folder proposals from the "changed folders" fallback. |
| `update_check.json` | State of the update check. |
| `cache\scrape\` | Scraper cache: pages and search results, `queue.json`, `enriched.json`, `candidates\<folder>.json`, `<folder>.f95.json`, temporary `.dl-*.part` downloads. |

**Legacy names that are still recognised** (never created again; never deleted):

- `_bijlagen\` (old name of `_attachments\`): still read and opened; the next write action renames it to `_attachments\` with `safe_rename` when only the old one exists.
- `archive\<date>\_vervangen\` (old name of `_replaced\`): recognised only.
- The `Legacy` library layout without `common\`.
- Old `game.json` files with missing newer fields (every newer field has a serde default).

## 8. Per-PC data and portable mode

Everything that is not the library is per PC (`paths.rs`, `settings.rs`):

| Data | Normal | Portable |
|---|---|---|
| `settings.json` | `%APPDATA%\PgameLauncher` | `<exe dir>\data` |
| MTool / Locale Emulator (managed folder) | `%LOCALAPPDATA%\PgameLauncher\tools` | `<exe dir>\data\tools` |
| WebView2 user data | default location chosen by WebView2 | `<exe dir>\data\webview` |
| Autostart | registry value `Pgame Launcher` under `HKCU\...\Run` (set by `tauri-plugin-autostart`, starts with `--hidden`) | same |

**Portable mode** is switched on by an empty file named `portable` or `portable.txt` next to the exe. If `data\` cannot be created or written, the launcher falls back to AppData and the settings dialog shows a warning (`DataRoot.fallback`). A directory named `portable` does not count. The library itself always stays at its configured path.

This is why the window is not created from config automatically: `tauri.conf.json` has `"create": false` and `lib.rs::create_main_window` builds it from the same config but with `data_directory` set when portable.

Settings that are explicitly per PC include the library path, MTool and Locale Emulator folders, the language and the API keys. `settings.json` also holds the API keys (SteamGridDB key, Bangumi token); the code never logs them.

## 9. Safety rules

**Read [AGENTS.md](AGENTS.md) before you touch any file operation. It wins over this document and over the spec.** Rule 3 there is long on purpose: it lists, per feature, exactly where it may write and what it may delete. The summary below is not a substitute.

| # | Rule (summary) |
|---|---|
| 1 | Never delete without a journal line and a completeness check. |
| 2 | Always literal paths. |
| 3 | Never write outside the configured library path, with per-PC data as the exception, and only the listed features may write, each only in its own places: organizer (source and chosen target library, same drive; modes `rename`, `merge`/"Add folder", `repair`, `tidy`), import (inbox, staging, common, archive, `.launcher`), play tracker (`.launcher\sessions\`, `save_proposals.json`, `game.json`), attachments (`_attachments\` only), update check (`game.json`, `update_check.json`), metadata scraper (`.launcher\cache\scrape\`, `_media\`, `game.json`), MTool and Locale Emulator installs and starts. |
| 4 | The real library only after explicit OK from the owner. |
| 5 | Literal paths; no glob or wildcard crates or patterns for file names (names with `[ ]`, `~`, Japanese characters and spaces must work). |
| 6 | Automated tests use only a temporary fake library (`tempfile`), never `temp Pgames`. |
| 7 | On conflict with the spec: stop and ask. |

How the rules show up in the code:

- **Primitives (`fsops.rs`).** Use these instead of `std::fs` for anything that moves or writes library data.
  - `safe_rename(from, to)`: `MoveFileExW` without `REPLACE_EXISTING`. It never overwrites (`AlreadyExists`) and never copies; across drives it fails (OS error 17) instead of falling back to copy-and-delete.
  - `copy_new_file(from, to)`: never over an existing file; writes `<to>.pgl-tmp`, `sync_all`, then `safe_rename`; removes only its own tmp file on failure.
  - `write_atomic` / `write_atomic_bytes`: for the launcher's own metadata (`game.json`, JSON state, downloaded images, never game data): own tmp file in the same folder, `sync_all`, then replace.
  - `extended(path)`: adds the `\\?\` prefix so long paths work, without normalising away trailing dots or spaces in folder names.
- **Journal before action.** The organizer writes a `Record::Intent` for every action (`MkDir`, `Move`, `WriteManifest`) before doing it, then `Done` or `Failed`. Undo writes `UndoIntent`/`Undone`/`UndoFailed`. A crash leaves a replayable journal: runs can be resumed, undone, or abandoned. `WriteManifest` stores the previous text so undo can restore it. Archive deletions have their own `deletions.jsonl`, with an intent line before every deletion and only for archives whose game version is still complete in `common\` (unless the user forces it).
- **Undo model.** Moves are undone by moving back. Copies (merge across drives) are undone by deleting only our own copies, and only if every file is still identical to the original (same size and modification time); otherwise everything stays and the user gets a message. A run is only resumable or undoable if its mode marker is valid; a damaged marker refuses rather than guesses.
- **No junctions or symlinks.** Reparse points (`saves::is_reparse`) are refused as sources and inside trees in merge, repair and the tool installers; save and registry resolvers never follow them. Downloads never write through links.
- **Literal paths.** Paths are `Path`/`PathBuf` end to end; extraction, launching and the plug-ins pass one literal argument, never through a shell.
- **Own staging may be deleted:** `staging\<valid job id>`, `.pgl-copy` staging, own tmp files, own session files, own empty folders, own `_media` files that `game.json` listed, cache files (scrape cache older than 30 days, candidate json, `.dl-*.part` older than an hour). Everything else needs the journal and a check, or an explicit user choice (archives).
- **Mutual exclusion.** The organizer refuses while a game runs or waits, while another run is unfinished, and on a read-only library; the scraper and user actions pause while `organizer_busy` is set; the import pauses during an organizer run. `game.json` edits are serialised (`MetaState::edit`, the metadata edit lock) and re-read right before writing so playtime and scraper changes survive.
- **Read-only library.** When another PC holds `.launcher\lock`, the library opens read-only; writing commands refuse.
- **Secrets.** API keys and the Bangumi token are masked in `Debug`; the F95 user name and password are never read (see section 10).

## 10. Metadata pipeline

Metadata is fetched from external sites (HTML pages, a few JSON APIs, images) and merged into `game.json`; images go to `_media\`. Everything runs in the metadata worker (`scrape/worker.rs`) with a queue persisted in `.launcher\cache\scrape\queue.json`.

**Source roles** (`scrape/model.rs`, `Role::of_site`):

| Role | Sites | May do |
|---|---|---|
| `Main` | `f95`, `kimochi`, `otomi`, `ryuu` (also any unknown id) | all fields that the user has not edited |
| `Supplementary` | `dlsite`, `vndb`, `egs`, `fanza`, `bangumi` | fill empty fields and add tags only |
| `Artwork` | `sgdb` | logo, hero and (when there is no cover) cover only |

Defaults (`settings.rs`): `f95`, `egs`, `fanza`, `bangumi` and `sgdb` are off; `kimochi`, `otomi`, `ryuu`, `dlsite` and `vndb` are on. F95 follows `f95Enabled` (switched on after a successful login), SteamGridDB needs the user's own API key, Bangumi accepts an optional token. Preference order for the main source: f95, kimochi, otomi, ryuu, then dlsite, vndb, egs, fanza, bangumi.

**Matching** (`scrape/matching.rs`): a local game is matched against search results with a confidence level, `Sure`, `Likely` or `Unlikely`. A false `Sure` is the worst error, so doubt gives `Likely`. Roughly:

- `Sure`: the title code (RJ/VJ/BJ) is equal; or the title is equal and no brake applies; or the thumbnail code is equal with title Jaccard of at least 0.3.
- Brakes (cap at `Likely`): two different known codes, different developers, different distinguishing bracket groups or words (remake, demo, edition), a one-word title shorter than 8 characters without confirmation.
- `Likely`: Jaccard of at least 0.75 with the same numbers, or a braked `Sure`. `Unlikely`: numbers differ, or the rest.
- Ranking sorts on (confidence, score) and demotes title-based `Sure` results to `Likely` when one site has more than one.
- The worker links automatically only on `Sure`. Anything else becomes `NeedsChoice` with candidates stored in `.launcher\cache\scrape\candidates\<folder>.json` (candidate data only, never raw HTML) for the user to choose in the metadata dialog.

**Merge and provenance** (`scrape/merge.rs`, `scrape/apply.rs`): the apply order is download new images under a unique name, then one `edit_manifest_with` (text fields, sources, media, `latestVersion`, `metaStatus`), then clean up our own replaced images. A failed image download leaves the old image and still applies the text.

- `userEdited` always wins; if `tags` is in `userEdited`, the tag list is frozen for every source.
- The main source is the linked `Main` site with the best preference, or else the supplementary site with the best preference.
- A main source overwrites a field once it has a value; a supplementary source fills empty fields and may replace its own earlier value or one from a worse-ranked supplementary source, but never a main source's or a better source's value.
- Provenance: `fieldSources` (field to site) and `tagSources` (site to the tags it contributed). `unlink_site` removes what one source contributed. The InfoTab shows it (`lib/provenance.ts`).

**F95Zone, the hidden WebView** (`scrape/webview_fetch.rs`, `f95_commands.rs`, `scrape/f95.rs`): F95Zone only works with a logged-in session.

- The user logs in themselves in a visible window (`f95-login`, `https://f95zone.to/login/`). The launcher never sees the password and never reads, stores, shows or logs the user name; the status is only logged in or not (`F95Status { loggedIn, enabled }`, with a test that the JSON has no account fields).
- Fetching happens in a hidden window (`f95-fetch`, `visible(false)`) that sits on `https://f95zone.to/robots.txt` (a script-free document on the same origin, with the session cookies). A script runs `fetch(url, {credentials: 'include'})` there and the result comes back through WebView2 `ExecuteScript` (the `webview2-com` crate), so no Tauri IPC command is reachable by the external site: these windows have no capability.
- Navigation is restricted (`on_navigation`): the fetch window may only navigate to https pages on f95zone.to; the login window to f95zone.to and Cloudflare's verification. New windows are denied.
- What F95 returns is read in memory only. Nothing is written or logged by this path.
- `F95Router` sends only pages on f95zone.to to the F95 fetcher. Everything else, including the F95 image hosts, goes to the normal HTTP fetcher.
- F95 version checks for the update check use the anonymous `checker.php` over plain HTTP (no login, no personal data, response never stored).
- The user can turn F95 off; the link stays but nothing is fetched.

**Rate limit and cache** (`scrape/fetch.rs`): one request per 3 seconds per host (`HOST_INTERVAL_MS`), 20 s timeout, at most 5 redirects, pages up to 5 MB and images up to 10 MB. Pages are cached 7 days and search results 24 hours in `.launcher\cache\scrape\`; cache files older than 30 days are pruned. Secret headers never enter the cache key or disk. Images are only downloaded over http(s) from the linked site's host list (`image_hosts`), to a temporary file that is then renamed under a unique name; an existing file is never overwritten. The worker never holds the library lock during network traffic.

Site code is partly ported from MIT-licensed Playnite plug-ins (see `THIRD_PARTY_LICENSES.md` and the module headers). Parsers work on stored HTML fixtures in `src-tauri/tests/fixtures/scrape/` and are tolerant: a missing element gives an empty field, not a panic. `fixtures/scrape/FINDINGS.md` records what was observed when the fixtures were captured.

## 11. Start methods and plug-ins

A game's start method is `playWith` in `game.json`: absent (normal), `mtool` or `jpLocale`. It is chosen in the game's gear menu; the Play button shows the active method, and the dropdown offers one-off alternatives. `lib/startMethod.ts` decides which methods are available now (a stored but unavailable method falls back to a normal start with a short notice). Writing the choice only changes `game.json` (via `write_atomic`); so does dismissing a tip (`hints.jpLocaleDismissed`, `hints.mtoolDismissed`).

| | MTool (`mtool.rs`) | Locale Emulator (`locale_emu.rs`) |
|---|---|---|
| What | separate translation/trainer tool | separate tool that starts a game with a Japanese locale |
| Valid folder | contains `Tool\MTool.exe` (regular file, no reparse point) | contains `LEProc.exe`, `LoaderDll.dll`, `LocaleEmulator.dll` (starting also needs `LECommonLibrary.dll`) |
| What the launcher runs | `Tool\MTool.exe <literal game exe>`, one argument, working dir `<dir>\Tool` | `LEProc.exe <literal game exe>`, exactly one argument, never `-run` or any switch, working dir = the game exe's folder |
| Engines | only the seven in `mtool::supported` (RPG Maker VX Ace/MV/MZ, Wolf RPG, KiriKiri, TyranoScript, Ren'Py) | any game with an exe target; a 64-bit exe is refused (`exe_is_64bit`, message `le.exe_64bit`) |
| Install from zip | into the managed tools folder or a chosen location `<dir>\MTool` | `<dir>\LocaleEmulator` (the whole zip is extracted over, a subfolder in the zip is kept) |
| Never | delete anything | write a `.le.config` (only read, to see whether a game looks Japanese), run `LEInstaller.exe` |

Install locations are validated (`validate_target`): absolute, no drive root, not in or under the library, not in the launcher's program folder (except `data\tools` in portable mode), no junctions or symlinks, and a write probe with an own temp file. Zips are only recognised by their listing (`is_mtool_package`, `is_le_package`); a Locale Emulator zip in the inbox or dropped on the window never enters the import.

The "looks Japanese" hint (`looks_japanese`) drives a dismissable suggestion on the detail page. For MTool-supported engines the suggestion is MTool; the Japanese-locale suggestion is for the rest.

**The waiting playtime session.** MTool and Locale Emulator start the game indirectly: the tool process may exit and the game starts later. So the launcher spawns the tool (`Spawner`, detached, no shell), then registers a *waiting* session with the tracker (`add_waiting`). A waiting session writes no session file. It becomes a normal session once a process appears under the version folder, and then it is tracked as usual (job object plus a Toolhelp snapshot). After `WAIT_SECS` (10 minutes) without a game process it disappears; the user can cancel it (`cancel_waiting_session`). For Locale Emulator a waiting session ignores processes under the LE folder. While a session is waiting, the organizer refuses to run, just as for a running game.

Normal sessions persist `.launcher\sessions\<id>.json`; the playtime is booked through a `SessionSink`, with checkpoints so a crash costs at most about a minute and a session is never counted twice (`recentSessions`).

## 12. Testing conventions

- **Tempfile only.** Rust tests build their library in a `tempfile` directory. Never use `temp Pgames` (it is in `.gitignore`) or any real library (AGENTS.md rules 4 and 6).
- **Fixtures.** `src/fixtures.rs` builds fake libraries (`make_messy_library`, `make_import_library`, `game_json`, fake archives) and is shared by unit tests, the integration tests and the `fake_library` example. Scraper parsers are tested against saved pages in `src-tauri/tests/fixtures/scrape/<site>/`.
- **No network.** Network access sits behind the `Fetcher`/`Transport` traits, with fake fetchers keyed by URL. Extraction sits behind an extractor trait with a fake (`FakeExtractor`). Process starts sit behind `Spawner`. The play clock is a pure value fed from outside. Cores of background code (`process_next`, `watch_tick`, `clean_tick`) do not know Tauri and are tested through a small `Ui` trait.
- **End-to-end tests** (`src-tauri/tests/*_e2e.rs`) need `--features fixtures`.
- **Frontend tests** are vitest unit tests of the pure helpers in `src/lib/` (components themselves are not unit-tested). `npm run check` runs `svelte-check`.
- Literal-path behaviour is tested with awkward names (brackets, spaces, Japanese characters) rather than glob matching.

## 13. i18n

Dutch is the source language; English (`en`) is the second. Spanish and French are parked.

**Convention:** code comments and docs are written in English; UI texts are i18n (Dutch is the source language, English translated).

- **Frontend** (`src/lib/i18n/`): `nl.ts` is the source and defines the `Key` type; `en.ts` must have the same keys (`Record<Key, string>`, so TypeScript enforces it). Keys are dotted (`settings.title`), placeholders are `{name}`, plurals use `<base>_one` and `<base>_other` with `tn(base, n, params)`. Lookup order: chosen language, then English, then the key itself (never a crash). `t()` reads `i18n.lang` (`$state`) so components re-render after `setLang()`. The language is loaded in `+layout.ts` before the first render.
- **Backend** (`i18n.rs`, `i18n_msgs.rs`): one table of `(key, dutch, english)` tuples, so the languages cannot have different keys; `tr(key, &[("name", value)])` and `trn` for plurals; same lookup order; the language is set at start-up from the setting or the Windows language and changed with `set_language`. Text already on disk (journals, the queue, `game.json`) is not translated; only new messages use the current language.
- **Adding text:** add the key to `nl.ts` and `en.ts` (frontend) or to the table in `i18n_msgs.rs` (backend), with the same placeholders everywhere. Adding a language means a new dictionary, the `Lang` type, `LANGUAGES`, `LOCALES`, `dictionaries` and `isLang` in `index.svelte.ts`, and the `Lang` enum and table in `i18n.rs`.
- **Guards.** `src/lib/i18n/guard.test.ts` scans `.svelte` files (and `src/lib/*.ts`) for hard-coded Dutch words in visible markup and fails, so text goes through `t()`. `i18n.test.ts` tests lookup and plurals. In Rust, a parity test in `i18n.rs` checks that every key has the same placeholders in both languages.
- The wiki (`lib/wiki/content.ts`) is English reference text that quotes on-screen labels as they appear in `en.ts`.

## 14. Release process

There are no CI workflows in the repo (no `.github\`) and no git tags yet; releases are made by hand. The steps:

1. Pick the version `X.Y.Z` (Semantic Versioning, per `CHANGELOG.md`).
2. Bump it in **all three** places, so they agree: `src-tauri/tauri.conf.json` (`version`), `src-tauri/Cargo.toml` (`version`) and `package.json` (`version`). Building refreshes `Cargo.lock`; run `npm install --package-lock-only` (or `npm install`) if you want `package-lock.json` to follow.
3. In `CHANGELOG.md` (Keep a Changelog format), move everything under `## [Unreleased]` into a new `## [X.Y.Z] - YYYY-MM-DD` section and leave an empty `## [Unreleased]` above it.
4. Run all quality gates ([section 3](#3-commands)), with the launcher closed.
5. Build the installer: `npx tauri build`. The result is the NSIS installer under `src-tauri\target\release\bundle\nsis\` (or under `CARGO_TARGET_DIR`).
6. Commit the version bump and changelog, then tag and push:

```powershell
git tag vX.Y.Z
git push origin main
git push origin vX.Y.Z
```

7. Create the GitHub release for the tag, with the changelog section as notes and the installer attached:

```powershell
gh release create vX.Y.Z "<path to installer>" --title "vX.Y.Z" --notes-file <notes.md>
```

**There is no code signing.** `tauri.conf.json` has no signing configuration, so the exe and installer are unsigned and Windows SmartScreen may warn on first run. Mention that in the release notes. Do not publish a release without the owner's OK.

## 15. How features are made

This project was built feature by feature with AI coding agents under the owner's direction. The working method is worth knowing if you contribute the same way:

1. **Design first.** Write down the goal, the owner's decisions and the open choices (each settled as a numbered ruling) before coding.
2. **Plan.** Break the work into tasks with exact interfaces, tests and the project's constraints: AGENTS.md rules, all text in Dutch and English, and the quality gates from section 3.
3. **Small tasks, own worktree.** Each task is implemented test-first, in its own git worktree when tasks are independent (parallel tasks can share a `CARGO_TARGET_DIR`).
4. **Review.** Every task is reviewed, and a final review covers the whole feature. Findings are fixed in a fix wave and re-reviewed.
5. **Integrate.** Merge, run all gates, update AGENTS.md rule 3 whenever a feature writes somewhere new, and add the user-facing change to `CHANGELOG.md` under Unreleased.

The original design documents, plans and review logs are kept in a private archive and are not part of this repository. AGENTS.md and this file are the authoritative description of the project. Agent worktrees live in `.claude/worktrees/` (ignored by git and by vitest). Keep AGENTS.md accurate: it is the document the next developer, human or agent, must be able to trust.

## 16. Credits & licences

- **Ubiquity layout.** The Ubiquity layout is an original rebuild inspired by the Playnite "Ubiquity" theme. No files from that theme were copied.
- **Icons.** The icons come from Lucide (`@lucide/svelte`, ISC licence); the full notice is in `THIRD_PARTY_LICENSES.md`.
- **7-Zip.** 7-Zip is bundled (`src-tauri/resources/7zip/`, listed under `bundle.resources` in `tauri.conf.json`) and its licence ships next to the program in `7zip\License.txt`.
- **Scraper code.** Parts of the site scrapers are ported from MIT-licensed Playnite plug-ins; see `THIRD_PARTY_LICENSES.md`.
