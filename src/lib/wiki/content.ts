// Content of the wiki (English reference). Screen texts appear here literally as in
// src/lib/i18n/en.ts; inline markup is described in markup.ts.
import type { Article } from "./types";

export const ARTICLES: Article[] = [
  // ───────────────────────────── Getting started ─────────────────────────────
  {
    id: "welcome",
    icon: "👋",
    title: "Welcome",
    summary: "What Pgame Launcher is, and a quick tour of the window.",
    group: "Getting started",
    sections: [
      {
        id: "what-is",
        heading: "What it is",
        blocks: [
          { p: "Pgame Launcher is a Windows launcher for a large collection of offline games (hundreds of them). It has two looks you can switch between at any time (see [[layouts]]): **Steam**, a tidy list on the left with a page per game, and **Ubiquity**, a more visual layout where the art of the game you point at fills the window, with a row of covers at the bottom. Either way you get a page per game with a big **Play** button, information, screenshots and shortcuts." },
          { p: "Besides starting games it also keeps track of your playtime, finds the folder where a game keeps its saves, unpacks new downloads for you (**import**), fetches covers and descriptions from the web (**metadata**), reminds you when a newer version of a game exists (**updates**), can start each game in its own way through the optional helper tools MTool or Locale Emulator (**start methods**), adds whole folders of already unpacked games (**Add a folder**), repairs game folders you filled by hand, and keeps guides and PDFs next to the game they belong to (**attachments**)." },
          { tip: "Your library data lives in your library folder (only a few per-PC settings are kept in `%APPDATA%\\PgameLauncher`, or in a `data` folder next to the program in portable mode; see [[library-layout#portable]]). Your games are never uploaded anywhere. The only network traffic is fetching metadata from game sites, and you can turn that off." },
        ],
      },
      {
        id: "tour",
        heading: "Quick tour of the window",
        blocks: [
          { table: {
            head: ["Area", "What you find there"],
            rows: [
              ["Top bar (Steam layout)", "Buttons for {{➕ Add games}}, {{📎 Attachments}}, {{🗂 Organizer}}, {{📖 Wiki}}, {{↻ Rescan}} and {{⚙ Settings}}. See [[main-window]]."],
              ["Icon bar (Ubiquity layout)", "A narrow bar on the left with the same functions as icons: Home, Library, Add, your saved filters, Attachments, Organize, Wiki, Rescan and Settings. See [[layouts]]."],
              ["Left sidebar (Steam layout)", "{{🏠 Home}}, a search box with a filter button, a sort menu and the list of all your games. See [[library-home]] and [[search-filters]]."],
              ["Main area", "The Home grid (cover tiles), or the page of the game you selected, or one of the other pages (Add games, Attachments, Organizer, Wiki)."],
              ["Game page", "Hero image, Play button, info bar, tool buttons and the tabs Info, Screenshots, Attachments and Versions. See [[game-page]]."],
            ],
          } },
          { p: "New here? Start with [[first-start]]. If something goes wrong, [[troubleshooting]] has answers to the common questions." },
        ],
      },
      {
        id: "where-next",
        heading: "Where to read next",
        blocks: [
          { list: [
            "The two layouts and how to switch: [[layouts]].",
            "Finding games: [[search-filters]] (search words, filters and saved filters).",
            "Playing and playtime: [[playing]] and [[save-folders]]; start methods (MTool, Japanese locale): [[mtool]].",
            "Adding new games: [[import]] and [[import-attention]]; a folder of unpacked games: [[add-folder]].",
            "A game folder you filled by hand: [[repair]].",
            "Covers, descriptions and where they come from: [[metadata]] and [[metadata-sources]].",
            "Knowing when a game has a newer version: [[updates]].",
            "Cleaning up an old, messy collection: [[organizer]].",
            "What the launcher will never do to your files: [[safety]].",
          ] },
        ],
      },
    ],
  },

  {
    id: "first-start",
    icon: "🚀",
    title: "First start",
    summary: "Choose your library folder, let it scan, and optionally turn on import and metadata.",
    group: "Getting started",
    sections: [
      {
        id: "choose-library",
        heading: "1. Choose your library folder",
        blocks: [
          { p: "On the very first start there is no library yet, so the {{⚙ Settings}} window opens by itself. Press {{Choose folder…}} and pick the folder that holds your games. The launcher scans it straight away (the button shows {{Scanning…}} meanwhile) and reports something like “12 added, 0 removed, 0 unchanged, 0 rescanned”." },
          { p: "The scan only **reads** your folders. It never moves or changes anything. Finished? Press {{Close}}; your games now appear in the sidebar and on Home." },
          { tip: "The folder you choose is the only place the launcher writes to (see [[safety]]). Games on other drives are not part of the library." },
        ],
      },
      {
        id: "two-layouts",
        heading: "2. Organised or not organised",
        blocks: [
          { p: "A library can be in one of two shapes:" },
          { list: [
            "**Not organised** (a folder with games lying around in any order). You can browse and start games, but playtime tracking, import, adding folders, attachments and metadata need the organised layout.",
            "**Organised**: a folder that contains `common\\<Game>\\<version>\\` for every game, with a `game.json` per game. Everything in this manual works here.",
          ] },
          { p: "If your collection is not organised yet, use the {{🗂 Organizer}}: it proposes a tidy structure in a new folder on the same drive, lets you review it, and moves everything after your OK. See [[organizer]]." },
        ],
      },
      {
        id: "turn-on-import",
        heading: "3. Turn on import (optional)",
        blocks: [
          { p: "Import is **off** by default. Open {{➕ Add games}} (in the Ubiquity layout: the plus icon in the icon bar); a card explains what it does and offers {{Turn on import for this library}} (the same switch exists in Settings as “Import enabled for this library”). From then on, archives in the `inbox\\` folder are extracted and added automatically. See [[import]]." },
        ],
      },
      {
        id: "optional-metadata",
        heading: "4. Metadata and F95Zone (optional)",
        blocks: [
          { p: "By default the launcher searches covers and descriptions automatically after each import (setting “Search metadata automatically after an import”). To fill in your existing games, press {{Fetch metadata for all games}} in Settings." },
          { p: "F95Zone is optional and off until you log in to it yourself in Settings. Most other sources need no account, and you can switch each source on or off under {{⚙ Settings}} → Sources. Details in [[metadata]] and [[metadata-sources]]." },
        ],
      },
      {
        id: "look",
        heading: "Choose your layout",
        blocks: [
          { p: "The launcher starts in the **Steam** layout. If you prefer big covers, a hero banner and rows such as “Recently played”, switch to **Ubiquity** under {{⚙ Settings}} → Layout. The change applies immediately. See [[layouts]]." },
        ],
      },
      {
        id: "language",
        heading: "Language",
        blocks: [
          { p: "The interface is available in Nederlands and English. On first start it follows the Windows language. Change it any time under {{⚙ Settings}} → “Taal / Language”; it applies immediately, no restart. Texts that are already written to disk (for example journals) are not translated afterwards." },
        ],
      },
    ],
  },

  {
    id: "layouts",
    icon: "🎨",
    title: "Two layouts: Steam and Ubiquity",
    summary: "The classic Steam-style list, or the visual Ubiquity layout with full-window game art, a docked row and a cover grid.",
    group: "Getting started",
    sections: [
      {
        id: "switch",
        heading: "Switching layout",
        blocks: [
          { p: "Open {{⚙ Settings}} and use the Layout drop-down. Both layouts show the same games with the same data, Play logic and game page; only the arrangement differs. The change applies immediately, without a restart, and is remembered on this PC." },
          { buttons: [
            ["Layout: Steam", "The default. A top bar with buttons, a sidebar with the game list, and the Home grid or game page on the right."],
            ["Layout: Ubiquity", "A narrow icon bar on the left, a Home page where the hovered game's art fills the window with one row of covers docked at the bottom, a Library grid with large tiles, and a game page shown as a panel over the art."],
            ["Tile shape", "Only shown while Ubiquity is selected. Choose {{Portrait (2:3)}} (tall covers) or {{Square}} for the cover tiles."],
          ] },
          { tip: "Everything else in this manual (import, metadata, playtime, MTool …) works the same in both layouts. Where the screens differ, the article describes both." },
        ],
      },
      {
        id: "differences",
        heading: "Where things are",
        blocks: [
          { table: {
            head: ["What", "Steam layout", "Ubiquity layout"],
            rows: [
              ["Pages (Add games, Attachments, Organizer, Wiki)", "Top bar buttons; the same button turns into {{← Library}}.", "Icons in the icon bar."],
              ["📖 Wiki", "{{📖 Wiki}} in the top bar.", "The book icon in the icon bar."],
              ["Rescan, Settings", "{{↻ Rescan}} and {{⚙ Settings}} in the top bar.", "The refresh and gear icons at the bottom of the icon bar."],
              ["Game list", "Sidebar list (cover and title per row) with Home grid on the right.", "Library grid of large cover tiles, plus a Home page with one docked row at a time."],
              ["Search, sort and filters", "In the sidebar; the filter panel opens next to it.", "At the top of the Library; the filter panel opens at its left."],
              ["Saved filters", "A list above the games in the sidebar.", "Icons in the icon bar."],
              ["Game page", "Hero with the cover, then Play bar, tools and tabs.", "A translucent panel over the game's full-window art with the Play bar, tools and tabs. A {{← Back}} button (or Esc) goes back to the same tile."],
              ["Linking a loose attachment", "Drag it onto a game in the sidebar, or pick a game in its row.", "Pick a game in its row (dragging onto a game is not available)."],
            ],
          } },
        ],
      },
      {
        id: "icon-bar",
        heading: "The icon bar (Ubiquity)",
        blocks: [
          { p: "Hover an icon to see its name. The current page is highlighted." },
          { buttons: [
            ["Home", "The Home page with the hero banner and rows."],
            ["Library", "The grid of all your games (with search, sort and filters)."],
            ["Add", "The Add games page (see [[import]]). A yellow badge counts imports that need your attention. Disabled while the launcher is busy."],
            ["<saved filters>", "One icon per saved filter. Click to apply it (the Library opens). **Right-click** an icon to delete that filter. See [[search-filters#saved]]."],
            ["Attachments", "The loose attachments page; a badge shows how many files are waiting. Disabled while busy."],
            ["Organize", "The Organizer page (see [[organizer]]). Disabled while busy."],
            ["Wiki", "Opens this wiki."],
            ["Rescan", "Re-reads the library folder, like {{↻ Rescan}}. Disabled while busy, when read-only, or without a library."],
            ["Settings", "Opens the Settings window."],
          ] },
          { p: "The red, yellow and “reorganisation not finished” banners (see [[main-window]]) appear at the top of the page in this layout too." },
        ],
      },
      {
        id: "ub-home",
        heading: "Home page (Ubiquity)",
        blocks: [
          { p: "The whole window shows the **art of one game**, with one row of cover tiles docked at the bottom." },
          { list: [
            "Move the mouse over a tile (or move the keyboard focus onto one). After a short pause (about 150 ms) the game's art fades in and slowly zooms. The art is the game's hero image; without one the launcher uses a screenshot, and without that the cover as a poster.",
            "Over the art you see the title (or the game's logo when it has one), a line such as “Developer • 2024 • ★ 4.5 • Ren'Py”, up to six tags, the description, and “Playtime … · Last played … · Added …”. Descriptions are tidied for display: lines such as “Language : …” and bare links are left out.",
            "Click a tag to jump to the Library filtered on that tag.",
            "The normal Play button (with ▾ for versions and the default-version stars) and a {{Details}} button that opens the game page; when a newer version exists you also see an “Update <version>” label.",
            "Only one row is visible at a time. Switch rows with ↑ / ↓, the mouse wheel, or the ▲ ▼ buttons. Scroll a long row sideways with the ‹ › buttons.",
          ] },
          { table: {
            head: ["Row", "Contents"],
            rows: [
              ["Recently played", "The 20 games you played most recently (only when you have played something)."],
              ["Recently added", "The 20 games whose newest version was added last."],
              ["Updates available", "Games that have an update, A to Z (up to 20). See [[updates]]."],
              ["Never played", "Up to 20 games you have not played yet, newest added first."],
            ],
          } },
          { tip: "Hero images and logos come from SteamGridDB. Add your SteamGridDB API key in {{⚙ Settings}} → Sources and press {{Enrich all games}} to fetch them for all games. See [[metadata]]." },
          { p: "Empty rows are not shown. With no games at all you see “No games yet. Choose a library in the settings.”" },
        ],
      },
      {
        id: "ub-library",
        heading: "Library grid (Ubiquity)",
        blocks: [
          { p: "The Library shows all games that match your search as a grid of tiles. At the top are the search box (with filter chips below it, see [[search-filters]]), the sort menu and a {{Filters}} button that opens the filter panel on the left. The grid handles hundreds of games smoothly." },
          { p: "A tile shows the cover, the title and small badges: **New** (added in the last 14 days and never played), **Update**, and ⚠ (no launch file chosen). Click a tile to open the game page. The tiles are large; behind the grid you see the dimmed art of the game you are pointing at." },
        ],
      },
      {
        id: "keyboard",
        heading: "Keyboard (Ubiquity)",
        blocks: [
          { table: {
            head: ["Key", "Does"],
            rows: [
              ["/", "Jump to the search box (opens the Library first if needed). Ignored while you are typing in a field or a dialog is open."],
              ["Esc", "On a game page: go back to the Home page or Library you came from, to the same tile."],
              ["← → ↑ ↓", "Move through the tiles of the Library grid, or through a row on Home (↑ ↓ on Home switches between rows)."],
              ["Home / End", "First / last tile. In the Library grid, PageUp and PageDown jump several rows."],
              ["Enter", "Open the game page (the panel over the art) of the highlighted tile. Scrolling on that page moves the panel up."],
              ["Tab", "Move the focus into a row or the grid, or on to the next control."],
            ],
          } },
        ],
      },
    ],
  },

  {
    id: "main-window",
    icon: "🪟",
    title: "The main window",
    summary: "Top bar (or icon bar) buttons, banners, drag and drop, and the little messages that pop up.",
    group: "Getting started",
    sections: [
      {
        id: "top-bar",
        heading: "Top bar (Steam layout)",
        blocks: [
          { p: "This is the top bar of the Steam layout. In the Ubiquity layout the same functions sit in an icon bar on the left; see [[layouts#icon-bar]]." },
          { buttons: [
            ["➕ Add games", "Opens the Add games page (queue, attention list, recently added, archive). A yellow number badge shows how many import jobs need your attention. See [[import]]."],
            ["📎 Attachments", "Opens the page with loose attachments (PDFs and images not yet linked to a game). A badge shows how many there are."],
            ["🗂 Organizer", "Opens the Organizer page for tidying a messy library."],
            ["📖 Wiki", "Opens this wiki. Use the search box at the top left to find any button or topic; blue links jump to other pages."],
            ["↻ Rescan", "Re-reads the library folder and picks up changes. Disabled while another action is running, when the library is read-only, or when no library is chosen."],
            ["⚙ Settings", "Opens the Settings window. See [[settings]]."],
            ["← Library", "While Add games, Attachments, Organizer or Wiki is open, its button turns into {{← Library}}; press it to go back to the game list."],
          ] },
          { p: "The top-bar buttons are greyed out for a moment while the launcher is busy with something (scanning, running the organizer)." },
        ],
      },
      {
        id: "banners",
        heading: "Banners",
        blocks: [
          { p: "Coloured strips under the top bar tell you about conditions that affect the whole app:" },
          { table: {
            head: ["Banner", "Meaning", "What to do"],
            rows: [
              ["Red, with a message and ✕", "An action failed. The text says why.", "Read it, fix the cause (for example free disk space) and close it with the ✕."],
              ["Read-only: the library is in use by another PC", "Another computer is using this library. You can look and play, but nothing is written.", "See [[multiple-pcs]]."],
              ["A reorganisation was not finished.", "An organizer run was interrupted halfway (power loss, crash).", "Press {{Resume}} to finish it, or {{Undo}} (when available) to put everything back. If an earlier undo had errors, the button reads {{Try again}}. See [[organizer]]."],
              ["A run of Add folder (move) / Add folder (copy) / Repair game folder was not finished.", "The same, for a run started with {{Add a folder of unpacked games…}} or {{Repair}}. The text names the kind of run.", "{{Resume}} or {{Undo}}, as above. See [[add-folder]] and [[repair]]."],
            ],
          } },
        ],
      },
      {
        id: "drag-drop",
        heading: "Drag and drop",
        blocks: [
          { p: "You can drop files anywhere on the window. A blue overlay says “Drop to import: archives are imported, PDFs and images become attachments”. On the Add games page there is no overlay: the drop box itself lights up and reads “Release to add”." },
          { list: [
            "**Archives** (`.zip`, `.rar`, `.7z`, split parts such as `.001` or `.part1.rar`) and folders that contain archives go to the import queue. If something was queued, the Add games page opens. After a successful import, a dropped archive **file** is **moved into the library's `archive\\` folder**; archives found inside a dropped folder stay where they are (see [[import#dropped]]).",
            "If import is switched off for the library when you drop an archive, a dialog says “Import is turned off for this library, so the archive is waiting in the queue. Turn import on now?” with {{Turn on import}}.",
            "A **folder of unpacked games** is not imported: the Add games page opens with the {{Add a folder of unpacked games}} proposal for it. If you drop several folders, only the first is used and a toast says “n more folders were dropped: add them one by one.” See [[add-folder]].",
            "**PDFs, text files and images** become attachments. If a game page is open, a dialog asks “Add n attachment(s) to <title>?” with {{To this game}} or {{Loose attachments}}. Otherwise they go to the loose pool and are linked automatically when the file name clearly matches one game.",
            "The official **MTool** zip and the official **Locale Emulator** zip are recognised and never imported as games: a dialog asks “Install or update MTool?” or “Install or update Locale Emulator?” and lets you choose where to put it. See [[mtool]].",
            "Anything else is passed to the import, which reports it as skipped.",
          ] },
          { p: "In a read-only library attachments cannot be added (“Read-only: attachments can't be added right now”). See [[attachments]] and [[import]]." },
        ],
      },
      {
        id: "toasts",
        heading: "Toasts and badges",
        blocks: [
          { list: [
            "**Toasts** are short grey messages at the bottom that disappear after about five seconds: “Metadata linked”, “Save folder set”, “3 archives added to the queue”, and so on.",
            "**Save folder proposal**: after a play session the launcher may toast “Possible save folder found for <game> — see 💾”. The 💾 button then shows a small yellow dot. See [[save-folders]].",
            "**⚠ in the sidebar** (or on a tile) means the game has no launch file chosen yet. See [[library-home]].",
            "**Update** badges on a game mean a newer version exists. See [[updates]].",
            "A toast can also say “MTool installed” or “Locale Emulator installed”, or give a short note when Play started a game normally although you chose a different start method. See [[mtool]].",
            "After {{Repair}} or {{Tidy up}} on a game page a toast reports “Repaired: n items moved.” or “Tidied: n files moved to _attachments.” See [[repair]].",
          ] },
        ],
      },
    ],
  },

  // ───────────────────────────── Your library ─────────────────────────────
  {
    id: "library-home",
    icon: "🏠",
    title: "Library and Home",
    summary: "The sidebar, search and sort, the Home grid, and what Rescan does (Steam layout; Ubiquity differences noted).",
    group: "Your library",
    sections: [
      {
        id: "sidebar",
        heading: "Sidebar (Steam layout)",
        blocks: [
          { p: "In the Ubiquity layout the list is a cover grid instead; see [[layouts]]. Search and sort work the same in both." },
          { buttons: [
            ["🏠 Home", "Deselects the current game and shows the Home grid."],
            ["Search…", "Type words or filters such as `tag:milf` or `status:update`. Searches the title, alternative titles, developer, tags, engine and source. Active filters show as small chips under the box. Full syntax in [[search-filters]]."],
            ["Filters (funnel button next to the search box)", "Opens a filter panel with clickable chips for status, engine, source and tags. See [[search-filters#panel]]."],
            ["Sort", "Name (A to Z), Last played (most recent first; never-played games last), Date added (newest version added first), Release date (newest first; unknown last) or Rating (highest first; unknown last)."],
            ["<saved filter>", "Shown as a list above the games once you have saved a filter. Click one to apply it; ✕ deletes it. See [[search-filters#saved]]."],
            ["Update", "A small yellow badge behind a game that has a newer version available. See [[updates]]."],
            ["⚠", "Shown behind a game that needs action: the launcher could not decide which file starts it. Open the game and press {{Choose exe}}."],
          ] },
          { p: "Each row shows a small cover and the title. “No games found” means either the search matches nothing or the library is empty." },
          { p: "A game folder whose files were put in by hand (no version folder) is listed too, so you can fix it: open it and press {{Repair}}. See [[repair]]." },
          { tip: "While you drag a loose attachment (see [[attachments]]) the game row under the mouse gets a green outline; drop it there to link it." },
        ],
      },
      {
        id: "home-grid",
        heading: "Home grid",
        blocks: [
          { p: "Home shows cover tiles in two blocks:" },
          { list: [
            "**Recently played**: the last 8 games you played (only shown once you have played something).",
            "**All games**: every game that matches the current search, in the current sort order.",
          ] },
          { p: "A tile without a cover shows a coloured gradient with the first letter. Click a tile to open the game. A yellow ⚠ in the corner has the same meaning as in the sidebar, and a yellow “Update” badge means a newer version exists. With no games at all it says “No games found. Choose a library in Settings.”" },
        ],
      },
      {
        id: "rescan",
        heading: "Rescan versus Full rescan",
        blocks: [
          { table: {
            head: ["Button", "Where", "What it does"],
            rows: [
              ["↻ Rescan", "Top bar", "Fast. Only looks at folders that changed since last time, adds new games, removes games whose folder disappeared."],
              ["Full rescan", "Settings", "Looks at every game folder again. Use it if you changed something **inside** a game folder (for example added or removed the launch file) and Rescan did not notice."],
            ],
          } },
          { p: "Both are read-only operations: they never move or delete your files. After a scan, Settings shows how many games were added, removed, unchanged or rescanned." },
        ],
      },
    ],
  },

  {
    id: "search-filters",
    icon: "🔎",
    title: "Search, filters and saved filters",
    summary: "Search words, the field filters (tag:, dev:, engine: …), the filter panel and saved filters.",
    group: "Your library",
    sections: [
      {
        id: "basics",
        heading: "What the search box looks at",
        blocks: [
          { p: "The search box (in the sidebar in the Steam layout, at the top of the Library in the Ubiquity layout) searches a game's **title, alternative titles, developer, tags, engine and linked sources** at once. Type several words and a game must match **all** of them, in any order." },
          { list: [
            "Upper/lower case, accents, spaces and punctuation (`' ’ - _ . : · ! ? ,`) are ignored: `mayas tale` finds “Maya's Tale”. Japanese text works as normal text.",
            "Put words in quotes to keep them together as a phrase: `\"love ledger\"`.",
            "Put a minus in front of a word to leave games out: `-demo`. If the word is a known tag, that tag is excluded exactly; otherwise every game in which the word occurs is excluded.",
          ] },
        ],
      },
      {
        id: "syntax",
        heading: "Field filters",
        blocks: [
          { p: "Write `name:value` to look at one field only. A minus in front (`-tag:ntr`) means “not”. Use quotes when the value contains spaces: `tag:\"big breasts\"`. The filter names are not case-sensitive." },
          { table: {
            head: ["Filter", "Also accepted", "Matches"],
            rows: [
              ["`tag:milf`", "`tags:`", "Games with exactly this tag. Case and extra spaces do not matter, and a few alternative spellings are treated as the same tag (below). It is a whole-tag match: `tag:big` does not find “big breasts”."],
              ["`dev:kagura`", "`developer:`, `ontwikkelaar:`", "The developer name **contains** the value."],
              ["`engine:renpy`", "", "An engine name contains the value (`engine:rpgmaker` finds all RPG Maker versions; `engine:unity`). Any version of the game counts. Games whose engine is unknown never match."],
              ["`source:f95`", "`bron:`", "The game is linked to a site whose id or name contains the value (`source:f95`, `source:dlsite`, `source:otomi`, …)."],
              ["`status:update`", "", "Games with a given status. Values below."],
            ],
          } },
          { table: {
            head: ["status: value", "Also accepted", "Meaning"],
            rows: [
              ["`new`", "`nieuw`", "Added in the last 14 days **and** never played."],
              ["`played`", "`gespeeld`", "Played at least once."],
              ["`never`", "`nooit`, `unplayed`, `ongespeeld`", "Never played."],
              ["`update`", "", "A newer version is available (see [[updates]])."],
              ["`attention`", "`aandacht`", "Needs action: no launch file chosen yet."],
              ["`nof95`", "`geenf95`", "Not linked to F95Zone."],
            ],
          } },
          { p: "Tag spellings treated as one tag: `big tits`, `big boobs` and `large breasts` mean `big breasts`; `netorare` and `cheating` mean `ntr`; `futa` means `futanari`; `anal sex` means `anal`; `oral sex` means `oral`." },
          { list: [
            "An unknown filter name (`color:red`) or an unknown status (`status:foo`) is simply searched as an ordinary word.",
            "A filter without a value, a lone `-`, or a value that is only punctuation is ignored.",
            "Everything is combined with **AND**: `tag:a tag:b` finds games that have both tags. There is no OR; use the filter panel or separate searches for that.",
          ] },
        ],
      },
      {
        id: "examples",
        heading: "Examples",
        blocks: [
          { table: {
            head: ["Type", "Finds"],
            rows: [
              ["`tag:milf -tag:netorare status:update engine:renpy`", "Ren'Py games with the tag milf, without netorare, that have an update."],
              ["`dev:\"studio name\" -status:played`", "Games by that developer that you have not played yet."],
              ["`status:new`", "What you added recently and never opened."],
              ["`source:dlsite tag:rpg`", "Games linked to DLsite that carry the tag rpg."],
              ["`-ntr`", "If ntr is a known tag: all games without it. Otherwise: all games that do not contain “ntr” anywhere."],
              ["`status:nof95 source:otomi`", "Games from Otomi that are not linked to F95Zone yet."],
            ],
          } },
        ],
      },
      {
        id: "chips",
        heading: "Chips under the search box",
        blocks: [
          { p: "Every field filter you type appears as a small chip under the search box: `tag:milf` shows “milf”, a negated one shows a red outline and a minus sign. Press the ✕ on a chip to remove that filter from the search text. Plain words are not shown as chips." },
        ],
      },
      {
        id: "panel",
        heading: "The filter panel",
        blocks: [
          { p: "Press the **filter button** (funnel icon) next to the search box in the Steam sidebar, or {{Filters}} at the top of the Ubiquity Library. A panel opens beside the list. Everything you click there is written into the search box, and the other way round, so you can mix typing and clicking." },
          { buttons: [
            ["Status chips", "New, Played, Never played, Update available, Needs attention, No F95 link, each with the number of games."],
            ["Engine chips", "One per engine in your library, with counts."],
            ["Source chips", "One per linked site, with counts."],
            ["Search tags…", "Narrows the tag chips. Only the 200 most common matching tags are shown at once, so type to find a rarer tag."],
            ["Tag chips", "Most common first, with counts."],
            ["Save filter", "Opens the small form to save the current search (see below). Disabled while the search box is empty."],
            ["Clear", "Empties the search box."],
            ["✕ (top right)", "Closes the panel."],
          ] },
          { p: "**Clicking a chip cycles through three states:** one click **includes** it (highlighted), a second click **excludes** it (red, with a minus), a third click switches it off again. The counts always show all games in the library, not only the current results." },
        ],
      },
      {
        id: "saved",
        heading: "Saved filters",
        blocks: [
          { steps: [
            "Build a search, by typing or with the filter panel.",
            "In the panel press {{Save filter}}.",
            "Type a **Name** (up to 40 characters) and choose an **Icon** (Tag, Star, Heart, Flame, Bookmark, Gamepad, Sparkles, Crown, Ghost, Moon, Sun, Lightning, Flag, Clock, Trophy or Book).",
            "Press {{Save filter}} again (or {{Cancel}}).",
          ] },
          { p: "The form refuses a name that already exists (“A filter with this name already exists.”) and more than **14** saved filters (“At most 14 saved filters.”). If saving fails you see “Saving failed.”" },
          { list: [
            "**Steam layout:** saved filters are listed above the games in the sidebar. Click the name to apply it; ✕ deletes it.",
            "**Ubiquity layout:** each saved filter is an icon in the icon bar (hover for the name and search text). Click to apply; **right-click** to delete it.",
            "Applying a filter replaces the search text and highlights the filter while the search still equals it. Only the search text is saved, not the sort order.",
            "Saved filters belong to this PC: they are kept in `%APPDATA%\\PgameLauncher\\settings.json`, not in the library.",
          ] },
        ],
      },
    ],
  },

  {
    id: "game-page",
    icon: "🎮",
    title: "The game page",
    summary: "Hero, Play bar, info bar, source buttons, tool buttons and the ⚙ menu.",
    group: "Your library",
    sections: [
      {
        id: "layout",
        heading: "Layout from top to bottom",
        blocks: [
          { list: [
            "**Hero**: a wide blurred version of the cover with the game title in large letters. In the Ubiquity layout the hero is taller and uses the game's hero image (or a screenshot) and its logo when it has them; see [[layouts]].",
            "**Play bar**: the green Play button with a ▾ arrow, and next to it the info bar, plus the update label when a newer version exists.",
            "**Tool buttons**: one button per linked source site, then {{📁 Game folder}}, {{Find metadata}}, {{💾 Save folder}} (with ▾) and {{⚙}}.",
            "**Notes and banners** (only when they apply): the hand-placed game folder banner with {{Repair}} and the loose-files note with {{Tidy up}} (see [[repair]]), the start-method suggestion with {{Turn on}} (see [[mtool#suggestion]]), the F95 banner (below), and **waiting / pending playtime lines** (only when something is waiting, see [[playing]] and [[mtool]]).",
            "**Tabs**: Info, Screenshots, Attachments (n) and Versions. See [[game-tabs]].",
          ] },
        ],
      },
      {
        id: "play-bar",
        heading: "Play bar and info bar",
        blocks: [
          { p: "The Play button starts the **default version** of the game. How the default is chosen and how to start another version is explained in [[versions]]; what happens while the game runs is in [[playing]]." },
          { table: {
            head: ["Info bar item", "Meaning"],
            rows: [
              ["Version", "The default version shown in the bar (the one Play starts)."],
              ["Engine", "The game engine the launcher recognised: Ren'Py, Unity, RPG Maker VX Ace / MV / MZ, Godot, HTML, NW.js, Wolf RPG, KiriKiri, TyranoScript, AliceSoft, or Unknown."],
              ["Last played", "When you last played any version (“just now”, “3 days ago”, “Never”)."],
              ["Playtime", "Total time over all versions: “Not played yet”, “< 1 min”, “42 min”, “3.5 hours”, “120 hours”."],
              ["Versions", "How many versions of this game are in the library."],
              ["Update available: <version> (you: <local version>)", "A yellow label that appears when a main source lists a newer version than you own. Other forms: “Update available: <version>” (no local version known) and “Different version on <site>: <version>” (version numbers that cannot be compared). See [[updates]]."],
              ["Open download page", "Button next to the label. Opens the site's page in your browser; nothing is downloaded."],
            ],
          } },
          { p: "The Play button shows the game's start method: plain {{▶ Play}} for Normal, {{▶ Play · MTool}} or {{▶ Play · JP}} (Japanese locale). The ▾ next to Play opens the versions menu; when another start method can be used it starts with one-time entries such as {{Once with MTool}} or {{Once with Japanese locale}}. See [[mtool]]." },
        ],
      },
      {
        id: "tool-buttons",
        heading: "Tool buttons",
        blocks: [
          { buttons: [
            ["<site name> (for example F95Zone, with its version)", "One button per site the game is linked to, left of the other tools. Opens that site's page in your browser (https only)."],
            ["📁 Game folder", "Opens the folder of the current version in Windows Explorer."],
            ["Find metadata", "Opens the search dialog to link the game to a site (cover, description, tags). Disabled in a read-only library. See [[metadata]]."],
            ["💾 Save folder", "Opens the save folder directly when it is known. If not, shows a hint and opens the save panel. A small yellow dot means the launcher has a suggestion waiting. See [[save-folders]]."],
            ["▾ (next to Save folder)", "Always opens the save panel, with all candidates and options."],
            ["⚙", "Opens a small menu with three items (below)."],
          ] },
          { p: "The ⚙ menu:" },
          { buttons: [
            ["Choose another exe", "Opens the “Choose launch file” dialog for the current version. See [[versions]]."],
            ["Choose save folder…", "Lets you pick the save folder yourself. A toast confirms “Save folder set”."],
            ["Edit title…", "Changes the name shown in the launcher. Only the display name in the game's `game.json` changes; folders on disk are **not** renamed."],
            ["Start method", "A section at the bottom of the menu with three choices: {{Normal}}, {{MTool}} and {{Japanese locale}}. The current one is marked ◉. A choice that cannot be used right now is greyed out with a short reason. See [[mtool#choosing]]."],
          ] },
          { p: "All ⚙ items are disabled in a read-only library." },
          { p: "**F95 banner.** When a game is not linked to F95Zone yet but the launcher has F95 candidates for it, a blue strip says “Not linked to F95 yet” with a {{Choose}} button that opens the metadata search on F95Zone only. See [[metadata]]." },
        ],
      },
    ],
  },

  {
    id: "game-tabs",
    icon: "🗂️",
    title: "Game tabs in detail",
    summary: "Info, Screenshots, Attachments and Versions, one by one.",
    group: "Your library",
    sections: [
      {
        id: "tab-info",
        heading: "Info tab",
        blocks: [
          { p: "The top line shows the **metadata status**: Not searched yet, Linked, Choice needed: several possible matches, Nothing found, Fetching failed, or Queued; followed by “checked 2 days ago” when known. A short message explains errors and “Nothing found”." },
          { buttons: [
            ["Refresh now", "Fetches the linked pages again (only shown when the game is linked to at least one source). Toast: “Refresh queued”."],
            ["Find metadata", "Opens the search dialog (all enabled sources)."],
            ["Search on…", "A menu of single sites: Otomi Games, Kimochi, RyuuGames, F95Zone, DLsite, VNDB, ErogameScape, FANZA and Bangumi. Opens the search dialog for that one site, even when the site is switched off for automatic fetching. SteamGridDB is not listed: it only supplies images."],
            ["Clear metadata", "After confirmation, removes the game's downloaded images, texts you did **not** edit yourself, and the links. Your own edits stay and the game will not be linked again automatically."],
          ] },
          { p: "Below that:" },
          { list: [
            "**Description**: shown in paragraphs, or “No description yet: find metadata or edit it yourself”.",
            "**Developer**, **Engine**, **Total playtime**, **Tags** (small chips).",
            "Extra read-only rows, shown only when a source supplied them: **Publisher**, **Released**, **Rating** (as n/100), **Age rating**, **Alternative titles**, **ID (<key>)** such as a VNDB or DLsite id, and **Logo** / **Hero image** (they just say “present”).",
            "**Sources**: one line per linked site with the address, an {{open}} link (only https addresses can be opened) and {{Unlink}}.",
          ] },
          { p: "Description, Developer and Tags each have {{Edit}}. Editing opens a text box with {{Save}} and {{Cancel}}; tags are separated by commas. Once you changed a field, a **you** marker and a {{Reset}} link appear. Your edits are never overwritten by later fetches; {{Reset}} hands the field back to the sites." },
          { p: "Next to every field that came from a site, a small label shows **which site** supplied it (for example “VNDB”). Hover a tag to see which sites contributed it. This also works for the extra rows above. Unlinking a site removes only the fields and tags that came from it." },
          { warn: "If the game's `game.json` is damaged, a warning says “game.json is damaged: playtime and settings will not be saved”. Fix or restore that file first (see [[troubleshooting]])." },
        ],
      },
      {
        id: "tab-screenshots",
        heading: "Screenshots tab",
        blocks: [
          { p: "A grid of thumbnails (up to 12 per game, downloaded by the metadata fetch). Without any it says “No screenshots yet. Link the game to a site with “Find metadata”.”" },
          { p: "Click a thumbnail to open the **lightbox**:" },
          { table: {
            head: ["Control", "Does"],
            rows: [
              ["‹ and ›  (or ← and →)", "Previous / next screenshot; it wraps around at the ends."],
              ["Home / End", "Jump to the first / last screenshot."],
              ["Esc, ✕ or click outside", "Close the lightbox."],
              ["Counter “3 / 8”", "Shows where you are."],
            ],
          } },
        ],
      },
      {
        id: "tab-attachments",
        heading: "Attachments tab",
        blocks: [
          { p: "The tab title shows the count, for example “Attachments (2)”. See [[attachments]] for the full story." },
          { buttons: [
            ["Add files…", "Pick PDFs, text files or images to add to this game (they are copied, originals stay). Disabled when read-only."],
            ["Open folder", "Opens the game's `_attachments` folder."],
            ["<file name>", "Opens the file with your default program (PDFs, text and images only)."],
            ["Show in folder", "For files the launcher will not open itself (type “other”)."],
            ["Unlink", "Moves the file back to the loose attachments. It is never deleted."],
          ] },
          { p: "A second list, “In the game folder”, shows PDFs and text documents that already sit inside the game's own folder (guides that came with the download). They can be opened but not unlinked." },
        ],
      },
      {
        id: "tab-versions",
        heading: "Versions tab",
        blocks: [
          { p: "A table with one row per version: Version, Engine, Size, Added, Last played, Playtime. Each row has four small buttons:" },
          { buttons: [
            ["▶ Play", "Starts exactly this version. Disabled while busy or when the version has no launch file."],
            ["📁", "Open this version's folder."],
            ["⚙ exe", "Choose another launch file for this version."],
            ["☆ / ★", "Pin this version as the default for Play (★), or release the pin."],
          ] },
          { p: "More in [[versions]]." },
        ],
      },
    ],
  },

  {
    id: "versions",
    icon: "🧬",
    title: "Versions and launch files",
    summary: "Several versions of one game, the default version, and choosing the launch file.",
    group: "Your library",
    sections: [
      {
        id: "multiple-versions",
        heading: "Several versions of one game",
        blocks: [
          { p: "A game can have more than one version: `common\\<Game>\\v0.5\\`, `common\\<Game>\\v0.6\\` and so on. New versions normally arrive through the import (see [[import]]); your saves are copied along to the new version, the old version stays untouched." },
          { p: "Which version does {{▶ Play}} start? By default the **newest** one. You can override that by pinning a version." },
        ],
      },
      {
        id: "default-star",
        heading: "The default version (☆ / ★)",
        blocks: [
          { list: [
            "Click the **▾** arrow next to Play: a menu lists every version with its engine. Click a name to start that version right away.",
            "Next to each name is a star. **☆** = “Set as default for Play”: pins that version. **★** = “Default: use newest”: removes the pin so Play follows the newest version again.",
            "The same stars exist in the Versions tab.",
            "When a start method other than the current one can be used for the game, the menu starts with one-time entries such as {{Once with MTool}} (see [[mtool#once]]).",
          ] },
          { p: "Pinning is stored per game in its `game.json`. It is disabled in a read-only library." },
        ],
      },
      {
        id: "choose-exe",
        heading: "Choosing the launch file",
        blocks: [
          { p: "The launcher picks the file that starts a game by scoring candidates (ignoring crash handlers, uninstallers, redistributables and the like). When it is not sure it does **not** guess: the Play button turns into {{Choose exe}}, the sidebar shows ⚠ and the version in the ▾ menu says “choose exe”." },
          { p: "You can also change a choice at any time with ⚙ → {{Choose another exe}} or the {{⚙ exe}} button in the Versions tab. The dialog “Choose launch file” offers:" },
          { buttons: [
            ["<candidate list>", "Likely files, shown relative to the version folder. Click one to select it."],
            ["Browse…", "Pick any file yourself (filter “Program or HTML”: `.exe`, `.html`, `.htm`)."],
            ["Cancel", "Close without changing."],
            ["No candidates found.", "Appears when the launcher found nothing suitable; use {{Browse…}}."],
          ] },
          { tip: "Your choice is remembered in the game's `game.json` and survives rescans. HTML files start in your default browser (see [[playing]])." },
          { p: "A game folder whose files sit loose in the game folder, without a version folder, has no launch file to choose yet: its Play button reads {{Repair this game folder first}}. See [[repair]]." },
        ],
      },
    ],
  },

  {
    id: "repair",
    icon: "🩹",
    title: "Repairing a hand-placed game folder",
    summary: "What to do when you put game files straight into a game folder, without a version folder.",
    group: "Your library",
    sections: [
      {
        id: "when",
        heading: "When you need it",
        blocks: [
          { p: "In an organised library every game lives in `common\\<Game>\\<version>\\`. If you copy a game's files by hand directly into `common\\<Game>\\`, the launcher has no version folder to start from. Such a game is still shown in the game list (see [[library-home]]), but it cannot be played yet." },
          { buttons: [
            ["Repair this game folder first", "The Play button of such a game (and the button in the Ubiquity hero). It is disabled; repair the folder first."],
            ["This game folder was filled by hand: the files are not in a version folder.", "A banner on the game page, with a {{Repair}} button. Disabled in a read-only library."],
            ["There are loose game files next to the version folders.", "A softer note, shown when the game already has proper version folders and some loose files lie next to them. The versions are left alone. Press {{Tidy up}} to move only those loose files into the game's `_attachments` folder (toast “Tidied: n files moved to _attachments.”)."],
          ] },
        ],
      },
      {
        id: "dialog",
        heading: "The Repair game folder dialog",
        blocks: [
          { p: "{{Repair}} opens the dialog “Repair game folder”. It explains that the loose files of the game will be put in a new version folder, that nothing is deleted and that it can be undone via Organizer > Earlier runs. Nothing moves until you press {{Run}}." },
          { buttons: [
            ["Version name", "The name of the new version folder. It is filled in for you; the line under it says where it came from: “Read from Version.txt.”, “Derived from the folder name.”, “Derived from the exe file name.”, or “No version found; 1.0 chosen. Change it if you know it.”. Type your own and it reads “Entered by you.”. A name that is not valid, or that already exists in the game folder, is refused."],
            ["Into the version folder <name> (n)", "The list of files and folders that will move into the new version folder."],
            ["Into _attachments (n)", "Guides and similar files (`.zip`, `.rar`, `.7z`, `.pdf`, `.mp4`, `.mkv`) go to `_attachments` instead. A name that is already there gets a number; nothing is overwritten. If only the old `_bijlagen` folder exists it is renamed to `_attachments` first."],
            ["Cancel", "Closes the dialog without changing anything."],
            ["Run", "Moves the files. It reads “Repairing…” meanwhile. Afterwards a toast says “Repaired: n items moved.” or, if something failed, “Not everything worked: n items. See Organizer > Earlier runs to resume or undo it.”"],
          ] },
          { p: "These stay where they are: `_media`, `_attachments` and `game.json`. The `game.json` gets exactly one version (the new folder); its metadata, playtime and settings are kept. Links (junctions or symlinks) are never followed or moved; if a loose item is a link, the plan is blocked and says so." },
        ],
      },
      {
        id: "undo",
        heading: "Undoing and interruptions",
        blocks: [
          { p: "A repair is written to the Organizer's journal like any other run, so it appears under Previous runs as “Repair game folder” (see [[organizer#running]]). You can undo or resume it there; if it is interrupted, the banner at the top of the window offers {{Resume}} and {{Undo}} (see [[main-window#banners]]). Repairing only works in an organised library, and not while an earlier run is unfinished." },
        ],
      },
    ],
  },

  // ───────────────────────────── Playing ─────────────────────────────
  {
    id: "playing",
    icon: "▶️",
    title: "Playing and playtime",
    summary: "What the Play button does, and exactly how playtime is counted (start methods have their own article).",
    group: "Playing",
    sections: [
      {
        id: "play-button",
        heading: "The Play button",
        blocks: [
          { table: {
            head: ["Button text", "Meaning"],
            rows: [
              ["▶ Play", "Ready to start, in the normal way."],
              ["▶ Play · MTool / ▶ Play · JP", "Ready to start through MTool or with a Japanese locale (Locale Emulator), because that is the game's start method. See [[mtool]]."],
              ["Choose exe", "No launch file known for this version yet. Click to pick one ([[versions#choose-exe|details]])."],
              ["Playing now · 12 min", "The game is running. The button is disabled until it closes."],
              ["Closed? Checking…", "The game just closed; the launcher waits a few seconds in case you restart it (see the rules below)."],
              ["Waiting for the game (MTool/JP)…", "You started the game through MTool or Locale Emulator and the launcher is waiting for the game itself to start. See [[mtool#playtime]]."],
            ],
          } },
          { p: "The launcher starts the program with the game's own folder as working directory, as a separate process: closing the launcher window does not close the game. If the program asks for administrator rights, Windows shows its usual prompt." },
          { p: "**HTML games** (a plain `index.html`) open in your default browser. Their playtime is not tracked." },
          { p: "Each game can have its own **start method**: Normal, through MTool, or with a Japanese locale through Locale Emulator. The ▾ menu next to Play can also start a game another way just once. See [[mtool]]." },
        ],
      },
      {
        id: "tracking-rules",
        heading: "How playtime is counted",
        blocks: [
          { list: [
            "The launcher follows the game's process **and every program it starts**, so games that use a separate launcher exe are counted correctly.",
            "A session counts only if it lasts at least **10 seconds**.",
            "If you close the game and start it again within **20 seconds**, that is **one** session.",
            "Computer sleep and clock jumps are **not** counted.",
            "The time is added to the version and to the game, together with the “Last played” date, in `common\\<Game>\\game.json`.",
            "While a game runs, a small file in `.launcher\\sessions\\` records the session; it is removed once the time is saved. If the launcher itself crashes or is closed during play, it picks the session up again at the next start. A session is added at most once.",
            "The window may be closed to the tray while you play; tracking continues (see [[background-tray]]).",
            "A game started through MTool or Locale Emulator is tracked too, from the moment the game itself starts; see [[mtool#playtime]].",
          ] },
          { p: "**Not tracked:** browser (HTML) games, and any library that is not organised or is read-only. A toast explains this when you press Play (“Playtime is only tracked in an organized, writable library”)." },
          { tip: "The Organizer refuses to run while a game is running (“Close your game first”)." },
        ],
      },
      {
        id: "pending",
        heading: "“Playtime not saved yet”",
        blocks: [
          { p: "Sometimes the launcher cannot write the time right away: the organizer is busy, the library is read-only, or the game's `game.json` is damaged. A yellow line appears on the game page: “Playtime not saved yet: <reason>”. The launcher retries automatically." },
          { buttons: [
            ["Discard", "Throws the waiting session away without adding its time. Use it only if the reason will not go away (for example a damaged `game.json` you do not want to repair)."],
          ] },
        ],
      },
    ],
  },

  {
    id: "mtool",
    icon: "🔧",
    title: "Start methods: MTool and Japanese locale",
    summary: "Choose per game how Play starts it: normally, through MTool, or with a Japanese locale (Locale Emulator).",
    group: "Playing",
    sections: [
      {
        id: "overview",
        heading: "The three start methods",
        blocks: [
          { p: "Every game has a **start method** that decides what the Play button does. MTool and Locale Emulator are separate programs that are **not part of the launcher**; the launcher never downloads them for you. If you own them, the launcher can start games through them." },
          { table: {
            head: ["Start method", "What Play does", "Needs"],
            rows: [
              ["Normal", "Starts the game's exe directly. This is the default.", "Nothing."],
              ["MTool", "Opens the game through MTool (translation / trainer).", "A valid MTool folder in Settings, a supported engine and an exe. See below."],
              ["Japanese locale", "Starts the game through Locale Emulator, so a Japanese game sees a Japanese system language and does not show garbled text.", "A valid Locale Emulator folder in Settings, a 32-bit exe. See below."],
            ],
          } },
          { p: "The choice is stored per game as `playWith` in its `game.json`, so it can only be changed in a writable library. See [[mtool#choosing]] for where to set it and [[mtool#once]] for starting a game another way just once." },
        ],
      },
      {
        id: "what",
        heading: "What MTool is",
        blocks: [
          { p: "MTool is a separate translation and trainer program. It is **not part of the launcher** and the launcher never downloads it. In Settings, {{Download MTool (mtool.app)}} just opens the MTool website in your browser." },
          { p: "The only thing the launcher ever runs from the MTool folder is `Tool\\MTool.exe`, with the path of the game's exe as its only argument. Nothing else is started, and the game's own files are not changed by the launcher." },
        ],
      },
      {
        id: "setup",
        heading: "Setting up MTool",
        blocks: [
          { p: "Open {{⚙ Settings}} and find the **MTool** section. It shows the chosen folder, or “No MTool folder set”. If the folder no longer contains a valid `Tool\\MTool.exe` it says so in red." },
          { buttons: [
            ["Download MTool (mtool.app)", "Opens the MTool website in your browser."],
            ["Choose folder…", "Pick the MTool folder yourself (the folder that contains `Tool\\MTool.exe`)."],
            ["Search automatically", "Looks in the usual places: the launcher's own tools folder, `D:\\Tools\\MTool`, `C:\\Tools\\MTool` and `Downloads\\MTool`. If nothing is there you see “MTool not found in the known locations”."],
            ["Install from zip…", "Pick the official MTool zip. The launcher checks that it really is that zip and then asks where to install it (see below). Toast: “MTool installed”. Use it again to update MTool."],
            ["Test", "Checks the folder: “MTool found” or “This folder no longer contains a valid Tool\\MTool.exe”."],
            ["Clear", "Forgets the folder. Nothing on disk is touched."],
          ] },
          { tip: "You can also drag the official MTool zip anywhere onto the launcher window; the same question appears. The zip is never imported as a game, even if it sits in the inbox." },
        ],
      },
      {
        id: "install-dialog",
        heading: "The “Install or update MTool?” dialog",
        blocks: [
          { p: "Both {{Install from zip…}} and dropping the zip show this dialog. The same dialog is used for Locale Emulator (titled “Install or update Locale Emulator?”)." },
          { buttons: [
            ["Where to install? (text box)", "The parent folder. It starts as the launcher's managed tools folder, or, when a valid MTool is already set up in a folder called `MTool`, the folder that contains it. You can type a full path."],
            ["Choose folder…", "Pick the parent folder with a folder picker."],
            ["Cancel", "Closes the dialog; nothing is installed."],
            ["Install", "Unpacks the zip into `<folder>\\MTool` and uses that folder. A line under the box shows the exact result: “MTool will be placed in <folder>\\MTool. An existing MTool there is updated; its settings and game library are kept.”"],
          ] },
          { p: "Existing files are overwritten and nothing is ever deleted. Some folders are refused with a message: a path that is not complete, a drive root, a folder inside your game library, a folder inside the launcher's own program folder (“it is replaced when updating or uninstalling”; in portable mode the `data\\tools` folder next to the program is fine), a folder you cannot write to, and any path that passes through a junction or symlink." },
          { warn: "The folder you choose is outside your library. Besides the library, it is the only place the launcher writes for this feature, and only when you install from a zip." },
        ],
      },
      {
        id: "engines",
        heading: "Which games qualify for MTool",
        blocks: [
          { p: "The MTool choice is available only for games that meet **all** of these:" },
          { list: [
            "The engine is one of: RPG Maker VX Ace, RPG Maker MV, RPG Maker MZ, Wolf RPG, KiriKiri, TyranoScript or Ren'Py.",
            "A valid MTool folder is set.",
            "The version has an exe as launch file (browser games and versions that still say “Choose exe” do not qualify).",
          ] },
          { p: "Otherwise the MTool choice in the menu is greyed out with the reason “MTool does not support this engine”, “MTool not set up (Settings)” or “Pick an exe for this game first”." },
        ],
      },
      {
        id: "le",
        heading: "What Locale Emulator is",
        blocks: [
          { p: "Locale Emulator (free, LGPL) starts a program as if Windows were set to Japanese. It helps with Japanese games (for example AliceSoft or KiriKiri games) that show garbled characters on a non-Japanese system. Like MTool it is a separate program; {{Download Locale Emulator (GitHub)}} in Settings only opens its download page in your browser." },
          { p: "The only thing the launcher ever runs from the Locale Emulator folder is `LEProc.exe`, with the path of the game's exe as its only argument. The launcher never writes a profile (`.le.config`) file; Locale Emulator decides on its own which profile to use." },
        ],
      },
      {
        id: "le-setup",
        heading: "Setting up Locale Emulator",
        blocks: [
          { p: "In {{⚙ Settings}} the **Locale Emulator** section lists four steps: download the zip, extract it into a folder of its own (or use {{Install from zip…}}), open that folder, start `LEInstaller.exe` and click Install, then pick the folder in Settings and click {{Test}}. You run `LEInstaller.exe` yourself; the launcher never does." },
          { buttons: [
            ["Download Locale Emulator (GitHub)", "Opens the Locale Emulator download page in your browser."],
            ["Choose folder…", "Pick the folder that contains `LEProc.exe`, `LoaderDll.dll`, `LocaleEmulator.dll` and `LECommonLibrary.dll`."],
            ["Search automatically", "Looks in the launcher's own tools folder, `D:\\Tools\\Locale Emulator`, `C:\\Tools\\Locale Emulator` and `Downloads\\Locale Emulator`. If nothing is there you see “Locale Emulator not found in the known locations”."],
            ["Install from zip…", "Pick the official Locale Emulator zip; the same “where to install” dialog as for MTool appears, and the files go into `<folder>\\LocaleEmulator`. Afterwards a note says “Locale Emulator extracted. Now click Open folder, start LEInstaller.exe and click Install”."],
            ["Open folder", "Opens the chosen Locale Emulator folder in Explorer, so you can run `LEInstaller.exe` there. Disabled until a folder is set."],
            ["Test", "Checks the folder: “Locale Emulator found”, or why it is not usable."],
            ["Clear", "Forgets the folder. Nothing on disk is touched."],
          ] },
          { p: "If `LECommonLibrary.dll` is missing, Settings says “Not ready yet: LECommonLibrary.dll is missing. Click Open folder, run LEInstaller.exe and click Install. If that does not help, first extract the full 2.4.1.0 zip into this folder.” You can also drag the official Locale Emulator zip onto the window, as with MTool; the zip is never imported as a game." },
        ],
      },
      {
        id: "le-games",
        heading: "Which games qualify for Locale Emulator",
        blocks: [
          { list: [
            "A valid Locale Emulator folder is set.",
            "The version has an exe as launch file (not a browser game, not “Choose exe”).",
            "The exe is a **32-bit** program. Locale Emulator does not work with 64-bit games, and the launcher checks this.",
          ] },
          { p: "Any engine can be used. When a requirement is not met the choice is greyed out with the reason “Locale Emulator not set up (Settings)”, “Pick an exe for this game first” or “64-bit game: Locale Emulator only works with 32-bit games”." },
        ],
      },
      {
        id: "choosing",
        heading: "Choosing the start method",
        blocks: [
          { p: "Open the ⚙ menu on the game page (see [[game-page#tool-buttons]]). At the bottom is the **Start method** section; click one of the three rows." },
          { buttons: [
            ["Normal", "Play starts the exe directly. Choosing it clears the stored choice."],
            ["MTool", "Play always opens the game through MTool."],
            ["Japanese locale", "Play always starts the game through Locale Emulator."],
          ] },
          { p: "The current method is marked ◉, and the Play button shows it: {{▶ Play}}, {{▶ Play · MTool}} or {{▶ Play · JP}}. The rows are disabled in a read-only library. An unavailable choice is greyed out with its reason (see above); a choice that was stored earlier stays clickable so you can still switch it off." },
          { p: "If the stored method cannot be used any more (a new version with another engine, a 64-bit exe, or the MTool or Locale Emulator folder is gone), Play simply starts the game normally and a toast explains, for example “This game is not supported by MTool; started normally”, “MTool is not available (folder missing); started normally”, “Locale Emulator is not available (folder missing or invalid); started normally” or “This game is a 64-bit program and Locale Emulator only works with 32-bit games; started normally”." },
        ],
      },
      {
        id: "once",
        heading: "Starting once with another method",
        blocks: [
          { p: "The ▾ next to Play has one-time entries at the top. They do not change the stored start method." },
          { buttons: [
            ["Once without MTool / Once without JP", "Shown while the game's method is MTool or Japanese locale. Starts the game normally this one time."],
            ["Once with MTool", "Shown when MTool can be used and is not already the method."],
            ["Once with Japanese locale", "Shown when Locale Emulator can be used and is not already the method."],
          ] },
          { p: "They are disabled while the game is running." },
        ],
      },
      {
        id: "suggestion",
        heading: "The suggestion bar",
        blocks: [
          { p: "When a game looks Japanese and its start method is Normal, the game page shows a bar: “This game may need a Japanese locale.” or, for engines that MTool supports, “This game may work better started with MTool.” A game counts as Japanese when its title or folder name has Japanese characters, it has a DLsite code (RJ or VJ), its engine is KiriKiri or AliceSoft, or a `.le.config` file already sits next to its exe. For a 64-bit game the Locale Emulator suggestion is not shown." },
          { buttons: [
            ["Turn on", "Sets that start method for the game. Shown when the tool is ready."],
            ["Set up Locale Emulator / Set up MTool", "Shown instead of {{Turn on}} when the tool is not set up yet; opens Settings."],
            ["Don't show again", "Hides that suggestion for this game. It is remembered in the game's `game.json`; in a read-only library it is remembered in this PC's app storage instead."],
          ] },
        ],
      },
      {
        id: "playtime",
        heading: "Playtime with MTool or Locale Emulator",
        blocks: [
          { p: "MTool and Locale Emulator start the game for you, so the launcher first **waits** for the game itself to appear. While waiting, the Play button reads “Waiting for the game (MTool/JP)…” and the game page shows a yellow line with {{Stop waiting}}." },
          { list: [
            "The helper program's own processes are ignored; only the game counts.",
            "As soon as the game process shows up, playtime is counted exactly as in [[playing]] (10-second minimum, 20-second restart grace, and so on).",
            "If the game does not start within **10 minutes**, or you press {{Stop waiting}}, or you close the launcher in the meantime, the waiting session is dropped without any playtime.",
          ] },
        ],
      },
    ],
  },

  {
    id: "save-folders",
    icon: "💾",
    title: "Save folders",
    summary: "Finding where a game keeps its saves, and opening or choosing that folder.",
    group: "Playing",
    sections: [
      {
        id: "button",
        heading: "The 💾 Save folder button",
        blocks: [
          { p: "Press {{💾 Save folder}} to jump straight to the saves. The launcher opens, in this order: the folder you set yourself, then an existing user-data folder, then an existing folder inside the game folder. If nothing is found yet, a hint appears in a toast and the save panel opens." },
          { p: "The ▾ next to it always opens the **save panel**. A yellow dot on the button means the launcher has a suggestion for you (see below)." },
          { warn: "The launcher only **reads** save folders, the registry (Unity PlayerPrefs, read access only) and `%APPDATA%`. It never writes or deletes anything there." },
        ],
      },
      {
        id: "panel",
        heading: "The save panel",
        blocks: [
          { buttons: [
            ["Set", "Shown when you chose a folder yourself. Lists the path with {{Open}} and {{Clear}}. “folder no longer exists” appears if it vanished. Disabled when read-only."],
            ["Found", "Folders the launcher expects for this engine, with where they came from and whether they are in the game folder or in your user folders. Grey = does not exist yet. “Nothing found.” if empty. {{Open}} opens one."],
            ["Unity PlayerPrefs", "Many Unity games store settings in the Windows registry rather than in files. The panel shows the registry key and whether it exists (“exists (14 values)” or “not created yet”). {{Copy}} copies the key so you can look at it in the registry editor yourself."],
            ["Suggestions after your last session", "After you played, the launcher looked for folders that were new or modified during play. Each suggestion shows “new” or “modified” and a time, with {{Open}} and {{This is the save folder}} (stores it as your choice). “Not everything was searched” means the search hit its limits."],
            ["Ignore", "Dismisses all current suggestions."],
            ["Hint", "A helpful sentence such as “Not found yet — play once and save, or choose the folder yourself.” or, for HTML games, “Browser games store saves in the browser.”"],
            ["Choose another folder…", "Pick the folder yourself. Same as ⚙ → {{Choose save folder…}}."],
          ] },
          { p: "A folder you choose is stored in `game.json` with variables such as `%APPDATA%` in the path, so it keeps working on another PC. Folders that do not belong to the game (such as the library root) are refused." },
        ],
      },
      {
        id: "engines",
        heading: "Where the launcher looks, per engine",
        blocks: [
          { table: {
            head: ["Engine", "Locations checked"],
            rows: [
              ["Ren'Py", "`%APPDATA%\\RenPy\\<save_directory>` (read from the game's options), plus `game\\saves`."],
              ["Unity", "`%USERPROFILE%\\AppData\\LocalLow\\<company>\\<product>` (from the game's `app.info`), plus the registry key for PlayerPrefs."],
              ["RPG Maker MV / MZ", "`www\\save`, `save` (also inside `package.nw`)."],
              ["RPG Maker VX Ace", "`Save*.rvdata2` files next to the game."],
              ["Godot", "`%APPDATA%\\Godot\\app_userdata\\<name>`."],
              ["NW.js", "`%LOCALAPPDATA%\\<name>\\User Data`."],
              ["Any engine", "A folder called `save` inside the game folder."],
              ["After you played", "Folders that were new or modified during your last session are offered as suggestions."],
            ],
          } },
          { p: "The search is done locally and limited in depth, time and number of folders; nothing leaves your PC." },
        ],
      },
    ],
  },

  // ───────────────────────────── Adding games ─────────────────────────────
  {
    id: "import",
    icon: "📥",
    title: "Adding games (import)",
    summary: "The Add games page: drop or choose archives and the launcher extracts them and files them in your library.",
    group: "Adding games",
    sections: [
      {
        id: "how",
        heading: "How it works",
        blocks: [
          { p: "Import turns downloaded archives into library entries without manual unpacking." },
          { steps: [
            "Download the archive yourself in your browser (the launcher never downloads games). Then put it (`.zip`, `.rar`, `.7z`, also split into parts such as `.part1.rar` or `.001`) in `<library>\\inbox\\`, or drag it onto the window or onto the drop zone, or press {{Choose file}}, or use {{📂 Import folder…}}.",
            "The launcher waits until the file is completely downloaded: not growing any more and not in use by another program. All parts of a split archive must be present.",
            "It is queued. **One archive is processed at a time.**",
            "The archive is checked (is it readable, is there enough free space), extracted to a temporary `staging\\` folder, nested wrapper folders are removed, and the game is recognised (title, version, engine).",
            "The game is placed under `common\\<Game>\\<version>\\`. If you already own the game, it becomes a new **version**. Your saves from the previous version are copied into it.",
            "Guides and PDFs that came in the archive are added as attachments, and a metadata search is queued (if enabled).",
            "The archive moves to `archive\\<date>\\` (see [[archive]]). An archive you dragged in or picked from outside the library is moved there too; see [[import#dropped]].",
          ] },
          { warn: "Import is **off** by default and only works in an organised library. When off, nothing in the inbox is touched. Turn it on with {{Turn on import for this library}} on the Add games page or in Settings. If you drop an archive on the window while import is off, the launcher asks “Import is turned off for this library, so the archive is waiting in the queue. Turn import on now?” and offers {{Turn on import}}." },
          { p: "If the launcher is stopped halfway (power loss, Quit), your library stays untouched: the temporary staging folder is cleaned up and the archive is put back in the queue at the next start." },
        ],
      },
      {
        id: "page",
        heading: "The Add games page",
        blocks: [
          { p: "Open it with {{➕ Add games}} in the top bar (Steam layout) or the plus icon in the icon bar (Ubiquity layout). The page is titled “Add games”." },
          { buttons: [
            ["Choose file", "Opens a file picker for archives (`.zip`, `.rar`, `.7z`, `.001`); you can select several. They are added to the queue and a toast tells you how many. Disabled when read-only."],
            ["Drop zone (“Drop an archive here (.zip, .rar, .7z)”)", "A large box below the title. Drag archives onto it (or anywhere on the window), or click it to open the same file picker. While you drag something over the window the box lights up and reads “Release to add”."],
            ["Add a folder of unpacked games…", "Choose a folder (“Choose a folder with unpacked games”) whose games are already unpacked. A proposal panel opens under the buttons. See [[add-folder]]. Disabled when read-only or while a proposal is open."],
            ["📂 Import folder…", "Choose a folder; every archive in it is added to the queue. A toast says how many were queued, how many were already in the queue and how many are incomplete. If you pick the inbox itself it tells you it is checked automatically. Disabled when read-only."],
            ["Open inbox", "Opens the `inbox\\` folder in Explorer."],
            ["Turn on import for this library", "Shown on the card that appears while import is off. Starts watching the inbox."],
            ["Stop", "Aborts the archive being processed (after confirmation “Stop the current import? The archive stays in the inbox.”)."],
          ] },
          { p: "A grey line at the top shows which 7-Zip is used (“7-Zip 26.06 (bundled)”). A yellow note may explain why import is paused, and a blue note lists archives still waiting: “Waiting for download/missing part: <name> (still downloading)”." },
        ],
      },
      {
        id: "sections",
        heading: "What the page shows",
        blocks: [
          { table: {
            head: ["Section", "Contents"],
            rows: [
              ["In progress", "The archive being processed, its state, size and a progress bar with a percentage. The state moves through **Checking**, **Extracting** and **Placing**."],
              ["Import queue (n)", "Archives **Waiting** their turn. An **external** badge marks archives that came from outside the inbox (dropped or picked). After a successful import they are moved into the archive; see [[import#dropped]]."],
              ["Needs attention (n)", "Archives that stopped because they need a decision from you, with a message and buttons. See [[import-attention]]."],
              ["Done", "The 20 most recent successes: “<title> — <version folder>”, a **new game** badge when applicable, or, for a game you already own, “New version of <title>: <old> → <new>”; “3 saves copied (1 already existed)”, “2 attachments”, any warnings, and {{Show in library}} which jumps to the game."],
              ["Recently added", "The games from your latest finished imports, newest first, each with its metadata status (Fetching metadata, Linked, Choice needed …) and {{Show in library}}."],
              ["Skipped", "Archives you skipped, each with {{Try again}} to put it back in the queue."],
              ["Archive", "The archive overview. See [[archive]]."],
            ],
          } },
        ],
      },
      {
        id: "dropped",
        heading: "Archives you drop or pick from outside the library",
        blocks: [
          { p: "Archives that you drag onto the window, drop on the drop zone, or pick with {{Choose file}} are imported from where they are. When the import has succeeded, the launcher **moves** them into `archive\\<date>\\`, just like archives from the inbox, so your Downloads folder stays tidy. This is controlled by the setting “Move dropped archives into the archive after import” (on by default; see [[settings]])." },
          { list: [
            "Archives found in a folder (with {{📂 Import folder…}} or by dropping a folder) always stay where they are.",
            "If the original is on another drive than the library, it is first **copied** into the archive and the copy is checked (same size). Only then is the original deleted, after a journal line is written. If anything goes wrong the original is kept and the import result carries a warning such as “The dropped archive was left in place: …”.",
            "An archive that already lies inside your library is left in place, with the warning “The dropped archive was left in place: it is inside the library”.",
            "With the setting off, dropped archives stay where they are and are never touched.",
          ] },
        ],
      },
      {
        id: "saves",
        heading: "Saves and replacing",
        blocks: [
          { p: "When a new version of a game you already own arrives, the launcher **copies** the save files from the previous version into the new one (for engines that keep saves inside the game folder: Ren'Py `game\\saves`, RPG Maker, Wolf RPG and so on). Existing files are never overwritten and the old version is left alone. If the saves live outside the game folder, you get a note about that; see [[save-folders]]." },
        ],
      },
      {
        id: "tips",
        heading: "Good to know",
        blocks: [
          { tip: "Use {{Import folder…}} on your Downloads folder to queue many archives at once. Incomplete or still-downloading sets are listed by name and not queued." },
          { p: "Already have games unpacked in a normal folder? Use {{Add a folder of unpacked games…}} instead; see [[add-folder]]." },
          { p: "Import also runs while the window is closed to the tray, and Windows notifications tell you when an import finished or needs attention. See [[background-tray]]." },
        ],
      },
    ],
  },

  {
    id: "import-attention",
    icon: "⚠️",
    title: "Import: needs attention",
    summary: "Every message in the attention list, what it means and which buttons you get.",
    group: "Adding games",
    sections: [
      {
        id: "table",
        heading: "Messages and actions",
        blocks: [
          { p: "When an import cannot continue on its own, the archive stays in the inbox, `common\\` is left untouched, and the job appears under “Needs attention” with one of these messages." },
          { table: {
            head: ["Message", "What it means", "Buttons"],
            rows: [
              ["Not enough disk space: X needed, Y free", "The library drive is too full. The launcher wants about twice the archive size free.", "Free up space, then {{Try again}}; or {{Skip}}."],
              ["This archive is password-protected", "7-Zip needs a password.", "Password box with {{Unlock}}, and {{Skip}}."],
              ["The password is incorrect", "Tried passwords did not work.", "Same as above."],
              ["Archive is damaged: …", "The archive is corrupt, often from an incomplete download.", "Download it again; {{Try again}} or {{Skip}}."],
              ["Part of the archive is missing: …", "A split archive lacks a part.", "Add the missing file, then {{Try again}}; or {{Skip}}."],
              ["This file is not an archive that 7-Zip can open", "Wrong file type or an unsupported format.", "{{Skip}}."],
              ["Doesn't look like a game: … ", "The launcher found no game in the archive. If it says “(already extracted)” the contents are already unpacked.", "Not yet extracted: {{Extract anyway}}, {{As new game}} (with a title box), {{Skip}}. Already extracted: {{As new game}}, {{Skip}}."],
              ["Unclear contents: …", "The archive holds several things the launcher cannot tell apart.", "{{As one game}} or {{Skip}}."],
              ["Multiple games match this archive: …", "Could belong to more than one game you own.", "Dropdown “Choose a game…” with {{Link}} (limited to the candidates), {{As new game}}, {{Skip}}. A game whose download page you opened from the launcher in the last 24 hours is listed first, marked “(download page opened)”."],
              ["Version X of <game> is already in your library", "You already have this exact version.", "{{Replace}}, {{As separate version}}, {{Skip}}."],
              ["Version number unknown; <game> already has a version without a number", "Cannot tell whether it is new or the same.", "{{As separate version}}, {{Replace}}, {{Skip}}."],
              ["The game.json file of <game> is damaged", "The game's manifest cannot be read.", "{{As new game}}, {{Try again}}, {{Skip}}."],
              ["The archive changed while it was being processed", "The file was modified during import (still downloading?).", "{{Try again}} or {{Skip}}."],
              ["Placing in the library failed / The archive could not be moved to the archive / 7-Zip error / Failed", "A technical problem; the detail is in the message.", "{{Try again}} or {{Skip}}."],
            ],
          } },
        ],
      },
      {
        id: "actions",
        heading: "What each action does",
        blocks: [
          { buttons: [
            ["Try again", "Runs the archive through the pipeline again."],
            ["Skip", "Moves it to the Skipped list. Nothing is deleted. {{Try again}} there brings it back."],
            ["Unlock", "Tries the typed password. It is never saved or written to disk."],
            ["Extract anyway", "Unpacks even though the content does not look like a game."],
            ["As new game", "Creates a new game. The title box is pre-filled with a guess from the archive name; edit it before pressing the button."],
            ["Link to game… / Link", "Adds the archive as a version of the game you choose."],
            ["As one game", "Treats everything in the archive as a single game."],
            ["Replace", "Replaces the existing version. Confirmation: “The current version moves to archive\\…\\_replaced; saves are copied first.” The old files are kept in the archive, not deleted."],
            ["As separate version", "Keeps the old version and adds this one next to it."],
          ] },
        ],
      },
      {
        id: "passwords",
        heading: "Passwords",
        blocks: [
          { p: "Many sites protect their archives with a public password. The launcher always tries the built-in passwords first (`kimochi.info`, `ryuugames.com`), then the ones you list in {{⚙ Settings}} → “Archive passwords” (one per line)." },
          { p: "When asked, the page shows “Already tried (click to fill in):” with the known passwords as small buttons. Click one to fill the box, then {{Unlock}}." },
        ],
      },
    ],
  },

  {
    id: "add-folder",
    icon: "📂",
    title: "Adding a folder of unpacked games",
    summary: "Put games that are already unpacked into your library: preview, run, stop, resume and undo.",
    group: "Adding games",
    sections: [
      {
        id: "what",
        heading: "What it does",
        blocks: [
          { p: "Import is for archives. If you already have games **unpacked** in an ordinary folder (one folder per game, or one folder per version), use {{Add a folder of unpacked games…}} on the Add games page. The launcher recognises the games in that folder with the same logic as the import (title, DLsite code, version) and shows a proposal. **Nothing changes until you press {{Run}}.**" },
          { list: [
            "It only works in an organised, writable library (otherwise: “Adding folders only works for an organized library”).",
            "You can also drag the folder onto the window; a dropped folder that contains unpacked games opens the same proposal. A folder that contains archives goes to the import instead (see [[import]]).",
            "Moved or copied: if the folder is on the **same drive** as the library the games are **moved** (fast, no extra space, can be undone). If it is on another drive they are **copied**; the originals stay and are never deleted automatically. The panel tells you which of the two applies.",
          ] },
        ],
      },
      {
        id: "steps",
        heading: "Step by step",
        blocks: [
          { steps: [
            "Open {{➕ Add games}} and press {{Add a folder of unpacked games…}}. Pick the folder in the dialog “Choose a folder with unpacked games”, or drop the folder on the window.",
            "The panel “Add a folder of unpacked games” opens with the path and a summary such as “2 new games · 1 new versions · 0 already present · 3 not games · move”.",
            "Look at the table, untick rows you do not want, edit titles, and choose a game where the launcher could not decide.",
            "Press {{Dry run}} to check the plan without writing anything: “No problems found” or a list of problems.",
            "Press {{Run}} and confirm. A progress bar shows “n / total — <current>”.",
          ] },
        ],
      },
      {
        id: "panel",
        heading: "The proposal panel",
        blocks: [
          { buttons: [
            ["Close", "Closes the panel (disabled while it is busy)."],
            ["Include (checkbox)", "Untick to leave a row out. Rows that are not games, or are already present, cannot be ticked."],
            ["✎ (Edit title)", "Change the title of a row. The proposal is rebuilt with it."],
            ["Game: Pick a game…", "Choose which existing game a version belongs to. For a row marked “Pick the game” this is required: without a choice it is not added (“n folders match more than one game. Pick the game yourself; without a choice they are not added.”)."],
            ["Dry run", "Tests the whole plan. “No problems found” means go."],
            ["Run", "Starts after a confirmation: “Move n new games and n new versions to <target>? Nothing is deleted and you can undo this.” or, for a copy, “Copy … The originals stay and are not deleted.”. Disabled while there are problems or nothing would be added."],
            ["Stop", "Appears during a run. The run stops after the current item (“Stopping after the current item…”) and stays unfinished, so you can resume or undo it."],
            ["Open previous runs", "Shown after a run. Opens the Organizer, where the run can be undone."],
          ] },
          { table: {
            head: ["Kind (column)", "Meaning"],
            rows: [
              ["New game", "A game that is not in your library yet."],
              ["New version", "A new version of a game you already own; it is added next to the existing versions."],
              ["Already present (stays)", "This version is already in the library; it is left where it is."],
              ["Pick the game", "More than one game could match; you must choose."],
              ["Not a game (stays)", "Not recognised as a game; left where it is."],
            ],
          } },
          { p: "Columns: Title, Version, Kind, Game, Target (the place in `common\\`). A line may say “n link(s)/junction(s) skipped (never followed)”: links are never followed or moved. The panel can also report problems that block the run, such as “No games found in this folder.”, “This folder only contains archives, no unpacked games. Use “Import folder” to unpack them.” or “An earlier Add-folder run is not finished: resume or undo it first (Earlier runs).”" },
        ],
      },
      {
        id: "after",
        heading: "Afterwards, undo and interrupted runs",
        blocks: [
          { p: "The **Result** block says “n succeeded, n failed” and lists anything that failed. The library is rescanned and new games join the metadata queue (see [[metadata]]). An existing version folder is never overwritten and nothing is deleted. Every step is written to the Organizer's journal." },
          { list: [
            "**Undo:** open the {{🗂 Organizer}} and look under Previous runs. The run is labelled “Add folder (move)” or “Add folder (copy)”. {{Undo}} on it puts the version folders back and restores the `game.json` of an existing game. For a **copy**, only the copies the launcher made are removed (each with a journal line), and only when every file is still identical to the original. If you played or changed anything, everything stays and you get a message. See [[organizer#running]].",
            "**Interrupted or stopped:** the banner “A run of Add folder (move) was not finished.” appears with {{Resume}} and {{Undo}}. While such a run is unfinished (or an unfinished copy folder is left), a new proposal is refused.",
            "**Can no longer be recovered:** a run whose journal cannot be read can be closed with {{Mark as closed (restore nothing)}}. This only writes a journal line and changes no files; the run then shows as “Closed (nothing restored)”.",
          ] },
          { p: "While a run is going on, the launcher does not let you start the Organizer or another run at the same time." },
        ],
      },
    ],
  },

  {
    id: "archive",
    icon: "🗄️",
    title: "The archive",
    summary: "Where processed archives go, how long they stay, and how to delete them safely.",
    group: "Adding games",
    sections: [
      {
        id: "overview",
        heading: "Overview",
        blocks: [
          { p: "After a successful import the original archive is moved to `<library>\\archive\\<date>\\` (the day it was processed). This also applies to archives you dropped or picked from outside the library, unless you turned off “Move dropped archives into the archive after import” (see [[import#dropped]]). At the bottom of the Add games page the **Archive** section lists them, with a count and total size." },
          { table: {
            head: ["Column", "Meaning"],
            rows: [
              ["Name", "The archive file. Split archives show “(+2)” for the extra parts. A **replaced** badge marks an old game version that was moved here by {{Replace}} (those are real game files, not archives)."],
              ["Processed on", "The date folder it lives in."],
              ["Age", "Days since then (“12 d”)."],
              ["Size", "Total size on disk."],
              ["Version", "The library version it produced, “Game · v1.2”, with ✓ when that version is complete, or ⚠ with the reason when it is not. “Not linked” = no matching version found."],
              ["Cleanup", "What will happen automatically (below)."],
            ],
          } },
        ],
      },
      {
        id: "cleanup",
        heading: "Cleanup texts",
        blocks: [
          { table: {
            head: ["Text", "Meaning"],
            rows: [
              ["Stays until you delete it", "Automatic deletion is off (the default)."],
              ["n days left / Will be deleted at the next cleanup", "Automatic deletion is on and this is its countdown."],
              ["Kept until <date>", "You pressed {{Keep longer}}."],
              ["Will not be deleted automatically: <reason>", "The matching version is not complete, so the archive is protected."],
              ["Will not be deleted automatically (no matching version)", "The launcher cannot find the game version this came from."],
            ],
          } },
        ],
      },
      {
        id: "buttons",
        heading: "Buttons",
        blocks: [
          { buttons: [
            ["Delete now", "Permanently deletes this archive after confirmation (“Permanently delete this archive? This cannot be undone.”). If it looks risky (a replaced version, no matching version, or an incomplete version) a **second** confirmation explains why and offers {{Delete anyway}}. Afterwards a report says how many were deleted and how much space was freed."],
            ["Keep longer", "Postpones automatic deletion by 30 days."],
          ] },
          { p: "Both are disabled in a read-only library. Every deletion is written to a journal **before** the file is removed." },
        ],
      },
      {
        id: "auto",
        heading: "Automatic deletion",
        blocks: [
          { p: "Off by default. Enable it in Settings: “Automatically delete archives after [30] days” (1 to 3650). The check runs shortly after start and then about once a day, only while import is turned on." },
          { warn: "Automatic deletion only touches an archive when its game version still exists in your library **and** is complete. Replaced versions are never deleted automatically." },
        ],
      },
    ],
  },

  {
    id: "updates",
    icon: "🔔",
    title: "Updates and new versions",
    summary: "How the launcher tells you a game has a newer version, and what the labels mean.",
    group: "Adding games",
    sections: [
      {
        id: "labels",
        heading: "The labels",
        blocks: [
          { p: "The launcher never downloads games or updates. You download in your browser, then add the archive on the Add games page (see [[import]]); a new version of a game you own becomes a new version next to the old one." },
          { table: {
            head: ["You see", "Meaning"],
            rows: [
              ["Update available: v0.6 (you: v0.5)", "A main source (F95Zone, Otomi, Ryuu or Kimochi) lists a higher version number than your newest local version."],
              ["Update available: v0.6", "Same, but no local version number is known."],
              ["Different version on F95Zone: Ep.2 P3", "The numbering cannot be compared, the site's version differs from yours, and it also differs from the version the launcher saw before."],
              ["Update (yellow badge)", "On the game's row in the sidebar, on its Home tile, and on Ubiquity tiles."],
              ["Open download page", "Button on the game page next to the label. Opens the site's page in your browser; nothing is downloaded."],
            ],
          } },
          { p: "Supplementary sources (DLsite, VNDB and so on) are never checked for versions. To list everything that has an update, search `status:update` (see [[search-filters]]), or in the Ubiquity layout look at the “Updates available” row on Home." },
        ],
      },
      {
        id: "check",
        heading: "The daily check",
        blocks: [
          { list: [
            "Once a day, in the background, the launcher checks for new versions. F95Zone is asked through its public version check, so no login is needed. Otomi, Ryuu and Kimochi are checked by re-reading their game pages, at most once every 7 days per page.",
            "If new updates were found, you get one Windows notification: “n games have an update”.",
            "No check runs while the library is open read-only (see [[multiple-pcs]]). If a run fails completely it is retried after about half an hour.",
          ] },
        ],
      },
      {
        id: "settings",
        heading: "Settings → Updates",
        blocks: [
          { buttons: [
            ["Last checked: <when>", "When the last run happened, plus “n games have an update”. Any errors are listed below it."],
            ["Check now", "Runs the check right away. Shows “Checking: x of y”, then “Check finished: n read, n with an update”. Disabled while a check is running, when read-only, or without a library."],
          ] },
        ],
      },
      {
        id: "hint",
        heading: "Download page and the Add page",
        blocks: [
          { p: "When you press {{Open download page}} (or a site button) the launcher remembers that game for 24 hours. If you then add an archive and the launcher cannot tell which game it belongs to, that game is listed first in the “Choose a game…” list, marked “(download page opened)”. See [[import-attention]]." },
        ],
      },
    ],
  },

  // ───────────────────────────── Extras ─────────────────────────────
  {
    id: "metadata",
    icon: "🖼️",
    title: "Metadata",
    summary: "Covers, descriptions, tags and screenshots from game sites; how matching and manual linking work.",
    group: "Extras",
    sections: [
      {
        id: "sources",
        heading: "Sources",
        blocks: [
          { p: "The launcher can fetch cover, description, tags, developer, version and screenshots for each game from several sites." },
          { table: {
            head: ["Site", "Role", "Account?"],
            rows: [
              ["Otomi Games", "Main source", "No"],
              ["RyuuGames", "Main source", "No"],
              ["Kimochi", "Main source", "No"],
              ["F95Zone", "Main source", "Optional: off until you log in yourself (see below)"],
              ["DLsite", "Supplementary source", "No"],
              ["VNDB", "Supplementary source", "No"],
              ["ErogameScape", "Supplementary source", "No"],
              ["FANZA", "Supplementary source (experimental)", "No"],
              ["Bangumi", "Supplementary source", "Optional token"],
              ["SteamGridDB", "Images only (logo, hero, cover)", "Needs your own API key"],
            ],
          } },
          { list: [
            "**Main sources** may fill every field you have not edited yourself.",
            "**Supplementary sources** only fill fields that are still empty and add tags.",
            "A game can be linked to several sites at once; each link is listed under Sources on the Info tab, and each field shows which site it came from.",
            "Each source can be switched on or off under {{⚙ Settings}} → Sources. What is on by default, how sources are ranked and how to enrich existing games is explained in [[metadata-sources]].",
          ] },
        ],
      },
      {
        id: "automatic",
        heading: "Automatic search",
        blocks: [
          { p: "After an import the launcher searches for the new game (setting “Search metadata automatically after an import”, on by default). It links **only when it is sure**: title, developer, version or DLsite code match. Sequels and look-alikes (“Tame It” and “Tame It 2”) are never linked silently." },
          { p: "If it is unsure, the game gets the status **Choice needed: several possible matches**; if nothing was found, **Nothing found**. Open the game and press {{Find metadata}} to decide yourself. To fill in games that have no link at all, use {{Fetch metadata for all games}} in Settings (progress bar and {{Stop}} included)." },
        ],
      },
      {
        id: "dialog",
        heading: "The Find metadata dialog",
        blocks: [
          { p: "The dialog is titled “Find metadata” and searches all enabled sources. If you opened it through {{Search on…}} on the Info tab (or {{Choose}} in the F95 banner), it is titled “Search on <site>” and searches only that site, even if the site is switched off for automatic fetching." },
          { buttons: [
            ["Search by title…  /  Search", "Type another search term and search all enabled sites. “Searching the sites… this can take a while.”"],
            ["Sure / Likely / Unlikely", "A coloured chip per result: how well it matches your game."],
            ["Link", "Links the game to that result and downloads its data and images (“Linking… (fetching images can take a while)”). Toast: “Metadata linked”, plus a note if some of your own edits were kept."],
            ["Open page", "Opens the result's page in your browser so you can check."],
            ["Or paste a link to the game page", "Paste an https address of the game's page on one of the sources and press {{Link}}. Anything else says “Enter a valid https link.”"],
            ["Close", "Closes the dialog."],
          ] },
          { p: "Each result shows the site, a thumbnail, the title, developer and version (and DLsite code when known). “Not every site responded:” lists sites that failed. If you open the dialog for a game that already has stored candidates, a hint reads “There are several possible matches…” or “Found earlier, but not a sure match…”." },
        ],
      },
      {
        id: "keeping-control",
        heading: "Keeping control",
        blocks: [
          { list: [
            "**Your edits stay.** Description, tags and developer that you edit are never overwritten. {{Reset}} releases a field again.",
            "**Unlink** (next to a source) removes just that link.",
            "**Clear metadata** removes images, un-edited texts and all links; the game is not linked again automatically.",
            "**Refresh now** fetches the linked pages again.",
          ] },
        ],
      },
      {
        id: "updates",
        heading: "“Update available”",
        blocks: [
          { p: "When a main source lists a newer version than yours, the game gets a yellow “Update available” label. The launcher checks this once a day by itself. How it works, the labels and the Settings → Updates block are described in [[updates]]." },
          { warn: "The launcher never downloads updates. The label is just a reminder." },
        ],
      },
      {
        id: "media",
        heading: "Images, politeness and privacy",
        blocks: [
          { list: [
            "Images are saved in `common\\<Game>\\_media\\` (`cover.*`, `shot-01.*`, up to 12 screenshots). Only images from the linked site's own image servers are downloaded, and existing files are never overwritten.",
            "The launcher is polite: at most one request per 3 seconds per site, with a time-out. Pages are cached 7 days and search results 1 day in `.launcher\\cache\\scrape\\`.",
            "In a read-only library all metadata actions are disabled.",
          ] },
        ],
      },
      {
        id: "f95",
        heading: "F95Zone login and privacy",
        blocks: [
          { p: "F95Zone is optional. In {{⚙ Settings}} → F95Zone press {{Log in}}: a window opens on the real f95zone.to site where **you** log in. The launcher never sees or stores your password or username; the status only reads “Logged in” or “Not logged in”." },
          { buttons: [
            ["Log in", "Opens the F95Zone login window."],
            ["Refresh status", "Checks again whether you are logged in."],
            ["Turn F95 off / Turn F95 on", "Stops or resumes using F95Zone for metadata. “Turn F95 on” only appears when you are logged in. When off the status adds “F95 is off for metadata”."],
          ] },
          { p: "F95Zone pages are processed in memory and not cached on disk; only the extracted game data ends up in `game.json`. If F95Zone asks for verification, the launcher reports it and does not try to get around it." },
        ],
      },
    ],
  },

  {
    id: "metadata-sources",
    icon: "🌐",
    title: "Metadata sources",
    summary: "Which sites the launcher can use, which are on by default, how they are ranked, and the Sources settings.",
    group: "Extras",
    sections: [
      {
        id: "defaults",
        heading: "Which sources exist",
        blocks: [
          { table: {
            head: ["Source", "Kind", "On by default?", "Notes"],
            rows: [
              ["F95Zone", "Main", "Off until you log in", "Has its own block in Settings; see [[metadata#f95]]. Always ranked first."],
              ["Kimochi, Otomi Games, RyuuGames", "Main", "Yes", "No account needed."],
              ["DLsite", "Supplementary", "Yes", "Matched by its RJ code."],
              ["VNDB", "Supplementary", "Yes", "Option “VNDB: include ero tags”."],
              ["ErogameScape", "Supplementary", "No", "Off by default; it could not be tested against the live site, so it may not work."],
              ["FANZA", "Supplementary", "No", "Marked **experimental**. FANZA blocks requests from some countries; a blocked FANZA is skipped for the rest of the session."],
              ["Bangumi", "Supplementary", "No", "A token is optional."],
              ["SteamGridDB", "Images only", "No", "Supplies logo, hero and cover images. Needs your own SteamGridDB key; without one it does nothing."],
            ],
          } },
        ],
      },
      {
        id: "rules",
        heading: "How sources are combined",
        blocks: [
          { list: [
            "**F95 first.** F95Zone always has the highest preference. If a game is linked to another main source and F95 is on, the launcher also searches F95; a sure F95 hit becomes the main source and the other link stays. After F95 the order is Kimochi, Otomi, Ryuu, then DLsite, VNDB and the rest.",
            "**Supplement, never overwrite.** Supplementary sources only fill empty fields and add tags (without duplicates). The main source and your own edits stay. If no main source finds the game, the supplementary source with the highest preference becomes the main one.",
            "**Only sure matches.** A supplementary source is linked only on a sure hit (an RJ code, a VNDB id, or an exact title plus developer). Doubtful results are neither shown nor applied.",
            "**Provenance.** On the Info tab every field shows which site supplied it, and hovering a tag shows its sources. Unlinking a source removes only that source's own fields.",
            "**Unusable sources are skipped.** A source that is unreachable, blocks you (like FANZA) or lacks a key does not stop the others; the error is shown as a message and the launcher carries on.",
          ] },
        ],
      },
      {
        id: "settings",
        heading: "The Sources settings",
        blocks: [
          { p: "Found in {{⚙ Settings}}, in the **Sources** block (between the metadata options and the F95Zone block). Turning a source off only stops **automatic** fetching; you can still search it by hand with {{Search on…}} on a game's Info tab." },
          { buttons: [
            ["<site> checkbox", "Turns the source on or off for automatic fetching. FANZA carries an “experimental” label."],
            ["VNDB: include ero tags", "Under VNDB. Whether VNDB's adult tags are added to your games."],
            ["SteamGridDB key / Bangumi token", "Shows “set” or “not set”. {{Change}} lets you type a new value, then {{Save}} or {{Cancel}}; {{Remove}} deletes it. The value is never shown again."],
            ["Test", "Next to the key/token. Checks that the source works; the result reads “Works” or the error."],
            ["Enrich all games", "Fills in games that are **already linked**, using the supplementary sources that are on. Shows “n games queued” and a progress line “Enriching: x of y”."],
            ["Pause / Resume", "Pauses the enrichment queue and continues it. While paused you see “Paused. Metadata after an import also waits until you resume.”"],
            ["FANZA warning", "“FANZA is blocking requests and is skipped for this session.”"],
          ] },
          { p: "Enrichment never starts by itself. It covers games that already have a link and games not tried in the last 30 days, and skips games whose link you removed yourself. For games with no link at all use {{Fetch metadata for all games}} (see [[settings]])." },
        ],
      },
    ],
  },

  {
    id: "attachments",
    icon: "📎",
    title: "Attachments",
    summary: "Guides, walkthroughs and images next to the game they belong to.",
    group: "Extras",
    sections: [
      {
        id: "what",
        heading: "What attachments are",
        blocks: [
          { p: "Attachments are documents and images related to a game: walkthroughs, manuals, maps. Accepted types: PDF; text (`.txt`, `.md`, `.rtf`, `.log`, `.nfo`); images (`.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.bmp`)." },
          { table: {
            head: ["Kind", "Location"],
            rows: [
              ["Per game", "`common\\<Game>\\_attachments\\`"],
              ["Loose (not linked yet)", "`<library>\\_attachments\\`"],
              ["Old name", "A `_bijlagen\\` folder from an older version is still read, and renamed to `_attachments\\` the next time something is added (never deleted)."],
            ],
          } },
        ],
      },
      {
        id: "adding",
        heading: "Adding attachments",
        blocks: [
          { list: [
            "On a game's **Attachments tab**: {{Add files…}}.",
            "On the **Attachments page**: {{Add files…}} (goes to the loose pool) or {{Find attachments in folder…}} (adds all PDFs and text files in a folder, not looking into sub-folders).",
            "**Drag and drop** onto the window. With a game open you are asked {{To this game}} or {{Loose attachments}}; otherwise they become loose attachments.",
            "Attachments inside imported archives are added automatically by the import.",
          ] },
          { p: "Files from **outside** the library are **copied**; your original stays where it is. Files already inside the library (inbox or loose pool) are **moved**. A file with the same name and size that is already present is skipped (“already in the library”). Only documents and images are accepted." },
          { p: "If a loose file's name clearly matches exactly one game (for example `Guide love and ledger.pdf` and the game Love and Ledger) it is linked automatically. When in doubt it stays loose and you choose." },
        ],
      },
      {
        id: "loose",
        heading: "The Attachments page (loose attachments)",
        blocks: [
          { p: "Open it with {{📎 Attachments}} in the top bar (Steam layout, where the sidebar stays visible) or the paperclip icon in the icon bar (Ubiquity layout); the badge counts loose files." },
          { buttons: [
            ["Find attachments in folder…", "Choose a folder; PDFs and text files directly in it are added to the pool."],
            ["Add files…", "Choose individual files."],
            ["Open folder", "Opens the loose `_attachments` folder."],
            ["⠿ (grip)", "Steam layout only: press and drag it onto a game in the sidebar (the game gets a green outline) and release to link. In the Ubiquity layout use {{Link to…}} or the quick suggestions instead."],
            ["Link to <game>", "Quick suggestions from the file name; the sure ones are highlighted."],
            ["Link to…", "A dropdown with all games."],
            ["<file name>", "Opens the file with your default program."],
          ] },
          { p: "Linking **moves** the file from the loose folder into the game's `_attachments` folder. “Linked to <game>” confirms it. Escape cancels a drag." },
        ],
      },
      {
        id: "opening",
        heading: "Opening and safety",
        blocks: [
          { list: [
            "PDFs, text files and images open with your default program. The launcher never **runs** anything from an `_attachments` folder or a save folder.",
            "{{Unlink}} on a game moves the file back to the loose pool. The launcher **never deletes or overwrites** an attachment; to delete one yourself, use {{Open folder}} and do it in Explorer.",
            "In a read-only library you can open attachments but not add, link or unlink.",
          ] },
        ],
      },
    ],
  },

  {
    id: "organizer",
    icon: "🧹",
    title: "The Organizer",
    summary: "Turn a messy game collection into a tidy library, with preview and undo.",
    group: "Extras",
    sections: [
      {
        id: "what",
        heading: "What it does",
        blocks: [
          { p: "The Organizer takes a library that is not organised yet (the **source**) and moves its games into a new folder (the **target**) with the tidy layout `common\\<Game>\\<version>\\` and a `game.json` per game." },
          { list: [
            "Each game version is moved **as a whole**, so savegames inside it travel along unchanged.",
            "Archives (`.zip`, `.rar` …) are only moved, never extracted or deleted: archives next to an extracted version go to `archive\\<date>\\`; archives without a matching extracted version go to `inbox\\` so the import can unpack them.",
            "Everything that is not a game stays where it is, and is listed as “Not a game”.",
            "Source and target must be on the **same drive**, so moving is just renaming (instant, no copying).",
            "Nothing is deleted or overwritten, and every move is journaled so it can be undone.",
          ] },
          { p: "It only works on a library that is not organised yet. On an organised one it says so; to add a folder of unpacked games to an organised library, use [[add-folder]] instead. When the run finishes, the launcher switches to the new library; undoing switches back." },
        ],
      },
      {
        id: "steps",
        heading: "Step by step",
        blocks: [
          { steps: [
            "Open {{🗂 Organizer}} (in the Ubiquity layout: the Organize icon).",
            "Check the **Target folder** (a suggestion is filled in). Use {{Choose folder…}} to pick another. It must be a full path on the same drive and not the drive root.",
            "Press {{Create proposal}}.",
            "Review the proposal (below). Untick games to leave out, or edit titles.",
            "Press {{Dry run: check}}. It tests the whole plan without moving anything. “No problems found” means go; otherwise fix what is listed.",
            "Press {{Run}} and confirm. A progress bar shows “12 / 80 — <current>”.",
          ] },
        ],
      },
      {
        id: "proposal",
        heading: "The proposal",
        blocks: [
          { p: "A summary line counts Games, Versions, Archives to archive, To inbox, Duplicates and Not games. Problems that block the run are listed in red: target equals the source, target inside the source (or the other way round), a different drive, target in use by another PC, or an unreadable folder." },
          { buttons: [
            ["All / Versions / Archive / Import queue / Duplicates / Skipped", "Filter chips for the table. The search box next to them filters by text."],
            ["Include (checkbox)", "Untick to leave a row where it is (it then counts as Skipped)."],
            ["✎", "Edit the title of a version row. The folder name in the target follows the title."],
            ["⚠ duplicate", "Marks a version that looks like a copy of another."],
            ["▸ Not a game — stays in place (n)", "Expands the list of items the organizer will not touch."],
          ] },
          { p: "Columns: Type (Version, Archive, Import queue: no extracted version, Import queue: different version), Title, Version, From, To." },
          { tip: "An archive that sits next to a different version of the same game goes to the inbox, not the archive: it may be the newer release." },
        ],
      },
      {
        id: "running",
        heading: "Run, results and undo",
        blocks: [
          { p: "{{Run}} is only enabled when the proposal has no problems and at least one row is included. The confirmation says: “Move n folder(s), n archive(s) to the archive and n to the inbox, in <target>? Nothing is deleted and you can undo this.”" },
          { p: "Afterwards a **Result** block reports “n succeeded, n failed” (or a summary of versions moved). If some folders or files could not be moved they are listed as “left behind in the source”, with two buttons:" },
          { buttons: [
            ["Undo", "Puts back every move of this run."],
            ["Restore the library to the source and create a new proposal", "Undoes the run and builds a fresh proposal straight away."],
          ] },
          { p: "**Previous runs** lists every run with date, status (Completed, Unfinished, Undone, Undo unfinished, Undone with errors, Closed (nothing restored)) and “n / total done”. Runs started from elsewhere carry a label: “Add folder (move)”, “Add folder (copy)” (see [[add-folder]]) or “Repair game folder” (see [[repair]]). The most recent run that is not undone or closed has an {{Undo}} (or {{Try again}}) button. An unfinished Add-folder run whose journal cannot be read has {{Mark as closed (restore nothing)}} instead: it only writes a journal line and changes no files." },
        ],
      },
      {
        id: "unfinished",
        heading: "Interrupted runs and the journal",
        blocks: [
          { p: "If a run is interrupted, the main window shows “A reorganisation was not finished.” with {{Resume}} (continue where it stopped) and, when possible, {{Undo}}." },
          { p: "Each run writes `<target>\\.launcher\\journal\\<run>.jsonl` (every action is written down **before** it is done and marked afterwards) and `<run>.plan.json`. If an existing `game.json` is modified, a `.bak` copy is kept in the journal folder." },
          { warn: "The Organizer refuses to start while a game is running (“Close your game first”), while an import is busy, and in a read-only library." },
        ],
      },
    ],
  },

  // ───────────────────────────── Reference ─────────────────────────────
  {
    id: "settings",
    icon: "⚙️",
    title: "Settings reference",
    summary: "Every setting, in the order it appears in the Settings window.",
    group: "Reference",
    sections: [
      {
        id: "table",
        heading: "All settings",
        blocks: [
          { table: {
            head: ["Setting", "What it does"],
            rows: [
              ["Taal / Language", "Interface language (Nederlands or English). Applies immediately."],
              ["Layout", "Steam (default) or Ubiquity. Applies immediately. See [[layouts]]."],
              ["Tile shape", "Only shown with the Ubiquity layout: Portrait (2:3) or Square cover tiles."],
              ["Portable mode: data stored next to the program (<path>)", "A note under the layout settings, only shown in portable mode. See [[library-layout#portable]]. If instead a warning says portable mode cannot be used because the data folder next to the program is not writable, the data is stored in AppData."],
              ["Library (path)", "The current library folder, or “No library chosen yet”."],
              ["Choose folder…", "Pick the library folder and scan it. Shows “Scanning…” meanwhile."],
              ["Full rescan", "Re-examines every game folder. Hint: “Use this if you changed something inside a game folder.”"],
              ["Take over library", "Only shown when the library is read-only. Makes this PC the active one. Confirmation: “The other PC will then become read-only. Continue?” See [[multiple-pcs]]."],
              ["Scan report", "“Scan: n added, n removed, n unchanged, n rescanned.”"],
              ["Import enabled for this library", "Off = the inbox is not watched and nothing is imported."],
              ["Automatically delete archives after [n] days", "Turns on automatic archive cleanup (1 to 3650 days, default 30; off by default). Only if the game is still complete in your library. See [[archive]]."],
              ["Move dropped archives into the archive after import", "On by default. Archive files you drop or pick (not archives found in a folder, as with {{📂 Import folder…}}) are moved into `archive\\<date>\\` after a successful import. On another drive the file is copied and checked first; only then is the original deleted. See [[import#dropped]]."],
              ["Start with Windows", "Starts the launcher in the tray when you log in to Windows. Only works with the installed version; otherwise a note says so."],
              ["7-Zip", "Shows the 7-Zip in use, for example “7-Zip 26.06 — bundled”."],
              ["Choose 7z.exe…", "Use your own installed 7-Zip instead."],
              ["Automatic", "Go back to the bundled 7-Zip (enabled only when you chose your own)."],
              ["Archive passwords", "Your own archive passwords, one per line; tried after the built-in ones. Saved when you click out of the box."],
              ["MTool: Download MTool (mtool.app) / Choose folder… / Search automatically / Install from zip… / Test / Clear", "Optional MTool support. The download link opens the MTool website in your browser; {{Install from zip…}} asks where to install. See [[mtool#setup]]."],
              ["Locale Emulator: Download Locale Emulator (GitHub) / Choose folder… / Search automatically / Install from zip… / Open folder / Test / Clear", "Optional support for the Japanese-locale start method. See [[mtool#le-setup]]."],
              ["Search metadata automatically after an import", "On by default. Links only on a sure match; otherwise you choose."],
              ["Fetch metadata for all games", "Looks up every game that has no linked source, one by one (at most 1 request per 3 seconds per site). Shows “n games queued” and a progress bar with {{Stop}}."],
              ["Sources", "One checkbox per metadata site, VNDB ero tags, SteamGridDB key and Bangumi token with {{Test}}, {{Enrich all games}} with {{Pause}} / {{Resume}}. See [[metadata-sources]]."],
              ["F95Zone: Log in / Refresh status / Turn F95 off or on", "See [[metadata#f95]]."],
              ["Updates: Check now", "Shows when the last daily update check ran and lets you run it now. See [[updates]]."],
              ["Close", "Closes the window."],
            ],
          } },
          { p: "The import and background settings appear once a library is chosen. Most settings are disabled in a read-only library." },
          { tip: "Settings that belong to this PC (library path, 7-Zip path, language, layout and tile shape, saved filters, MTool and Locale Emulator folders, archive passwords) are stored in `%APPDATA%\\PgameLauncher\\settings.json`, not in the library. In portable mode they are in `data\\settings.json` next to the program instead." },
        ],
      },
    ],
  },

  {
    id: "background-tray",
    icon: "🔔",
    title: "Tray, autostart and notifications",
    summary: "How the launcher keeps running in the background.",
    group: "Reference",
    sections: [
      {
        id: "tray",
        heading: "System tray",
        blocks: [
          { p: "Closing the window does **not** quit the launcher. It hides in the Windows system tray (near the clock) so that the inbox keeps being watched, imports keep running and playtime keeps being tracked. The first time, a notification says “Pgame Launcher is still running”." },
          { buttons: [
            ["Left-click on the tray icon", "Opens the window."],
            ["Open", "Opens the window (right-click menu)."],
            ["Open inbox", "Opens the `inbox\\` folder."],
            ["Quit", "Really stops the launcher. A running import is aborted cleanly: its temporary folder is removed and the archive is queued again for the next start."],
          ] },
        ],
      },
      {
        id: "single",
        heading: "One copy at a time",
        blocks: [
          { p: "Only one launcher runs at a time. Starting it a second time brings the existing window to the front." },
        ],
      },
      {
        id: "autostart",
        heading: "Start with Windows",
        blocks: [
          { p: "Tick “Start with Windows” in Settings to have the launcher start (in the tray) when you log in. This only works for the installed version; a development or loose copy is never registered." },
          { p: "The installer's uninstaller also cleans up after the launcher: it removes the Start with Windows entry. If you tick the option to delete the application data in the uninstaller, your settings (`%APPDATA%\\PgameLauncher`, and a `data` folder next to the installed program) are removed too. This happens outside the launcher; it never touches your game library or the MTool and Locale Emulator folders." },
        ],
      },
      {
        id: "notifications",
        heading: "Notifications",
        blocks: [
          { list: [
            "“Import finished: <title> <version>”.",
            "“Attention needed: <archive> — <reason>”.",
            "“Pgame Launcher is still running” (once, when you first close the window).",
          ] },
        ],
      },
    ],
  },

  {
    id: "library-layout",
    icon: "📁",
    title: "Library layout on disk",
    summary: "What each folder in your library is for.",
    group: "Reference",
    sections: [
      {
        id: "tree",
        heading: "Folder structure",
        blocks: [
          { tree: String.raw`<Library>\
├─ common\                    organised games
│  └─ <Game>\
│     ├─ game.json            the game's manifest (source of truth)
│     ├─ _attachments\        guides, PDFs, images
│     ├─ _media\              cover and screenshots
│     ├─ <version>\           one folder per version, as extracted
│     └─ <version>\
├─ inbox\                     drop new archives here
├─ staging\                   temporary extraction area
├─ archive\
│  └─ <date>\                 processed archives
│     └─ _replaced\           old versions replaced by an import
├─ _attachments\              loose attachments
└─ .launcher\
   ├─ library.db              index (can be rebuilt)
   ├─ journal\                log of moves and deletions
   ├─ import\                 the import queue
   ├─ sessions\               playtime sessions in progress
   ├─ cache\scrape\           web page cache
   ├─ save_proposals.json     suggested save folders
   ├─ update_check.json       result of the daily update check
   └─ lock                    which PC is using the library` },
          { p: "A game folder always sits directly under `common\\`." },
        ],
      },
      {
        id: "game-json",
        heading: "game.json and library.db",
        blocks: [
          { p: "`game.json` makes each game self-describing. It holds the title, versions (folder, version number, launch file, engine, date added), the default version, your save folder choice, playtime and last played, links to sites, tags and description, and which fields you edited yourself." },
          { p: "`library.db` is only a fast index. If it is lost or damaged, a rescan rebuilds it from the `game.json` files. A game only appears in `common\\` once it is complete, and its `game.json` is written last." },
        ],
      },
      {
        id: "portable",
        heading: "Portable mode (data next to the program)",
        blocks: [
          { p: "Normally the launcher keeps a few per-PC things (settings, the browser data of the F95Zone login window and the tools folder with MTool and Locale Emulator) in your Windows profile. In **portable mode** they are kept next to the program instead, so you can carry the launcher on a USB drive. Your game library stays wherever you set it." },
          { steps: [
            "Put the launcher's `pgame-launcher.exe` in a folder of its own.",
            "Create an empty file called `portable` (or `portable.txt`) next to the exe.",
            "Start the launcher. The Settings window now shows “Portable mode: data stored next to the program (<path>)”.",
          ] },
          { table: {
            head: ["What", "Normal", "Portable mode"],
            rows: [
              ["Settings", "`%APPDATA%\\PgameLauncher\\settings.json`", "`data\\settings.json` next to the exe"],
              ["Browser data of the F95Zone login window", "The standard WebView2 location", "`data\\webview`"],
              ["Tools folder (MTool, Locale Emulator installed from a zip)", "`%LOCALAPPDATA%\\PgameLauncher\\tools`", "`data\\tools`"],
            ],
          } },
          { list: [
            "If the `data` folder cannot be created or written to (for example on a read-only medium), the launcher uses the normal AppData locations and Settings shows “Warning: portable mode cannot be used, the data folder next to the program is not writable. Data is stored in AppData.”",
            "Start with Windows points at the exe you are running.",
            "The installer's update does not apply to portable use: copy the new exe over the old one and leave the `data` folder alone.",
          ] },
        ],
      },
      {
        id: "what-is-where",
        heading: "Where do I find…?",
        blocks: [
          { table: {
            head: ["I want…", "Look in"],
            rows: [
              ["My game files", "`common\\<Game>\\<version>\\` (the 📁 Game folder button opens it)."],
              ["The original downloads", "`archive\\<date>\\`, or still in `inbox\\`."],
              ["Old versions I replaced", "`archive\\<date>\\_replaced\\`."],
              ["Covers and screenshots", "`common\\<Game>\\_media\\`."],
              ["My saved filters, layout, MTool and Locale Emulator folders", "Not in the library: `%APPDATA%\\PgameLauncher\\settings.json` (per PC; in portable mode `data\\settings.json` next to the exe)."],
              ["MTool or Locale Emulator (installed from a zip)", "In the folder you chose when installing: `<folder>\\MTool` or `<folder>\\LocaleEmulator`. The suggested folder is `%LOCALAPPDATA%\\PgameLauncher\\tools` (portable: `data\\tools`). Always outside the library."],
              ["Guides and PDFs", "`common\\<Game>\\_attachments\\` and `_attachments\\` (loose)."],
              ["Organizer, Add folder and Repair logs", "`<target>\\.launcher\\journal\\` (for Add folder and Repair, the library's own `.launcher\\journal\\`)."],
            ],
          } },
        ],
      },
    ],
  },

  {
    id: "multiple-pcs",
    icon: "🖥️",
    title: "Using several PCs",
    summary: "What read-only mode means and how to take over the library.",
    group: "Reference",
    sections: [
      {
        id: "lock",
        heading: "One writer at a time",
        blocks: [
          { p: "A library (for example on a network drive) can be opened from more than one PC, but only one should change it. The launcher keeps a small file `.launcher\\lock` with the name of the PC that is using the library. A second PC that opens the library sees a different name and starts in **read-only** mode." },
          { p: "You then see the banner “Read-only: the library is in use by another PC”." },
        ],
      },
      {
        id: "disabled",
        heading: "What does not work in read-only mode",
        blocks: [
          { list: [
            "{{↻ Rescan}}, {{Full rescan}}, and the import and organizer actions.",
            "{{Find metadata}}, editing and unlinking metadata, titles, default version, exe and save folder choices.",
            "Adding, linking and unlinking attachments; deleting or keeping archives.",
            "Playtime tracking (you can still start games).",
          ] },
          { p: "Browsing, searching, opening game folders and opening existing attachments still work." },
        ],
      },
      {
        id: "take-over",
        heading: "Taking over",
        blocks: [
          { p: "If you want to work on this PC, open {{⚙ Settings}} and press {{Take over library}} (it only appears in read-only mode). Confirm “The other PC will then become read-only. Continue?”." },
          { warn: "Only do this when the other PC is not busy with the library (for example in the middle of an import)." },
        ],
      },
    ],
  },

  {
    id: "safety",
    icon: "🛡️",
    title: "What the launcher never does",
    summary: "The safety rules your files are protected by.",
    group: "Reference",
    sections: [
      {
        id: "rules",
        heading: "The rules",
        blocks: [
          { list: [
            "**It never deletes without a journal line and a completeness check.** Archive cleanup, for example, writes to the journal first and only removes an archive whose game version is complete (or when you explicitly confirm).",
            "**It never overwrites an existing file.** New files get a unique name; replaced game versions are moved to `archive\\…\\_replaced`, not deleted.",
            "**It only writes inside your library folder** (inbox, staging, common, archive, `.launcher`). The Organizer writes only in the source and the target library; Add folder writes only in the library; Repair only inside the game's own folder. The one other place is the folder you pick when you install MTool or Locale Emulator from a zip (`<folder>\\MTool` or `<folder>\\LocaleEmulator`, by default under `%LOCALAPPDATA%\\PgameLauncher\\tools`; in portable mode `data\\tools`), and only then: files are overwritten, never deleted, and the launcher refuses your library, the program folder, drive roots and paths with links.",
            "**It never downloads games or updates.** It only checks version numbers and opens pages in your browser. MTool and Locale Emulator are only started when you press Play (or a one-time entry), with `Tool\\MTool.exe` or `LEProc.exe` and the game's exe path as the single argument. It never runs `LEInstaller.exe` and never writes a `.le.config` profile.",
            "**Files from outside the library are copied, not moved** (attachments). A dropped or picked archive is moved into `archive\\<date>\\` after a successful import (setting “Move dropped archives into the archive after import”); from another drive it is copied and checked first and only then is the original deleted, after a journal line. Archives found in a folder ({{📂 Import folder…}} or a dropped folder) stay where they are. A folder of unpacked games on another drive is copied by Add folder and the originals stay.",
            "**Save folders, `%APPDATA%` and the registry are read-only** for the launcher.",
            "**It never runs anything from `_attachments` or a save folder.**",
            "**Paths are taken literally.** Names with `[ ]`, `~`, Japanese characters and spaces work.",
            "**Metadata downloads** only fetch images from the linked site's image servers, never overwrite a file, and never follow folder links.",
            "**Your passwords** (F95Zone, archives you type in) are never stored by the launcher. Nothing about your library is uploaded.",
          ] },
          { p: "The only things the launcher deletes by itself are its own leftovers: temporary staging folders, finished session files, empty folders it created, old cache files, and images it downloaded and that you replaced or cleared with “Clear metadata”. Two more cases are deliberate and journaled: the original of a dropped archive after it has been copied and verified, and, when you undo an Add-folder copy, the copies it made (only if they are still identical to the originals)." },
        ],
      },
    ],
  },

  {
    id: "troubleshooting",
    icon: "🛠️",
    title: "Troubleshooting",
    summary: "Common problems and what to try.",
    group: "Reference",
    sections: [
      {
        id: "wont-start",
        heading: "A game won't start, or shows ⚠ / Choose exe",
        blocks: [
          { p: "The launcher was not sure which file starts the game. Press {{Choose exe}} (or ⚙ → {{Choose another exe}}), pick the right file from the list or use {{Browse…}}. If the game starts and closes immediately, try the other candidates. See [[versions#choose-exe|Choosing the launch file]]." },
        ],
      },
      {
        id: "wrong-exe",
        heading: "The wrong program starts",
        blocks: [
          { p: "Open ⚙ → {{Choose another exe}} and pick the right one. The choice is remembered per version. If you change files inside a game folder yourself, run {{Full rescan}}." },
        ],
      },
      {
        id: "no-playtime",
        heading: "My playtime is missing",
        blocks: [
          { list: [
            "Sessions shorter than 10 seconds do not count.",
            "HTML games, a library that is not organised, and read-only mode are not tracked.",
            "Look for the yellow “Playtime not saved yet” line on the game page; it explains the reason. A damaged `game.json` blocks saving.",
          ] },
        ],
      },
      {
        id: "no-save-folder",
        heading: "Save folder not found",
        blocks: [
          { p: "Play the game once and save inside it, then close it: the launcher looks for folders that changed during play and offers them under “Suggestions after your last session”. Otherwise use {{Choose another folder…}}. Browser games keep saves in the browser. See [[save-folders]]." },
        ],
      },
      {
        id: "import-stuck",
        heading: "Import does nothing",
        blocks: [
          { list: [
            "Is import turned on? Without it the inbox is ignored.",
            "Is the library organised and writable (not read-only)?",
            "Is the file still downloading, or is a part of a split archive missing? The blue note on the Add games page names it.",
            "Check “Needs attention” and the red banner. See [[import-attention]].",
            "Is the launcher running? It may need to be opened from the tray, or be started once.",
          ] },
        ],
      },
      {
        id: "password",
        heading: "The archive asks for a password",
        blocks: [
          { p: "Look on the download page for a password, type it in the Password box and press {{Unlock}}. Add passwords you use often to Settings → “Archive passwords”." },
        ],
      },
      {
        id: "no-space",
        heading: "Not enough disk space",
        blocks: [
          { p: "Import needs about twice the archive size free on the library drive during extraction. Free some space and press {{Try again}}. Old archives can be removed from the Archive section (see [[archive]])." },
        ],
      },
      {
        id: "search-nothing",
        heading: "My search finds nothing, or too little",
        blocks: [
          { p: "All words and filters must match at the same time. Look at the chips under the search box and remove (✕) the ones you do not want. `tag:` needs the exact tag (`tag:big` does not find “big breasts”) while words, `dev:`, `engine:` and `source:` match part of a name. A misspelt filter name such as `tags=milf` is just searched as a word. See [[search-filters]]." },
        ],
      },
      {
        id: "no-mtool",
        heading: "The MTool choice is greyed out",
        blocks: [
          { p: "It is only available when a valid MTool folder is set, the game's engine is supported and the version has an exe (not a browser game). The reason is shown under the choice in the ⚙ menu → Start method. Check Settings → MTool and press {{Test}}. See [[mtool]]." },
        ],
      },
      {
        id: "no-le",
        heading: "Japanese locale is greyed out, or the game still shows garbled text",
        blocks: [
          { list: [
            "Read the reason under {{Japanese locale}} in the ⚙ menu → Start method: Locale Emulator not set up, no exe yet, or “64-bit game: Locale Emulator only works with 32-bit games”.",
            "In Settings → Locale Emulator press {{Test}}. If it says LECommonLibrary.dll is missing, press {{Open folder}}, run `LEInstaller.exe` there yourself and click Install; if that does not help, extract the full 2.4.1.0 zip into the folder first.",
            "Make sure the game really is started with it: the Play button should read {{▶ Play · JP}}. If a toast said the game “started normally”, the reason is in that message.",
          ] },
          { p: "See [[mtool#le-setup]]." },
        ],
      },
      {
        id: "repair-help",
        heading: "A game has no Play button, only “Repair this game folder first”",
        blocks: [
          { p: "The game's files were put straight into the game folder, without a version folder. Open the game and press {{Repair}}; see [[repair]]." },
        ],
      },
      {
        id: "dropped-moved",
        heading: "The archive I dropped has disappeared from my Downloads",
        blocks: [
          { p: "After a successful import a dropped archive is moved into `archive\\<date>\\` in your library. Switch the setting “Move dropped archives into the archive after import” off in Settings if you want dropped archives to stay where they are. See [[import#dropped]]." },
        ],
      },
      {
        id: "add-folder-help",
        heading: "I dropped a folder and nothing was imported",
        blocks: [
          { p: "A folder of unpacked games does not go to the import: it opens the Add games page with the {{Add a folder of unpacked games}} proposal. Check the proposal and press {{Run}}. See [[add-folder]]." },
        ],
      },
      {
        id: "no-update-label",
        heading: "A game has a newer version but no “Update” label",
        blocks: [
          { p: "Only main sources (F95Zone, Otomi, Ryuu, Kimochi) are checked, only for games linked to them, and only once a day. Press {{Check now}} under Settings → Updates. No check runs in a read-only library. See [[updates]]." },
        ],
      },
      {
        id: "wrong-metadata",
        heading: "Metadata matched the wrong game",
        blocks: [
          { p: "Open the Info tab, press {{Unlink}} next to the wrong source, then {{Find metadata}} and link the right result (or paste its link). Or use {{Clear metadata}} to start over. Your own edits are kept." },
        ],
      },
      {
        id: "read-only-help",
        heading: "Everything is greyed out (read-only)",
        blocks: [
          { p: "Another PC is using the library, or you opened a library that was last used elsewhere. Use {{Take over library}} in Settings if you are sure. See [[multiple-pcs]]." },
        ],
      },
      {
        id: "unfinished-help",
        heading: "“A reorganisation was not finished” / “A run of … was not finished”",
        blocks: [
          { p: "An organizer, Add folder or Repair run stopped halfway. Press {{Resume}} to finish it, or {{Undo}} to put everything back. See [[organizer]] and [[add-folder]]." },
        ],
      },
      {
        id: "where-files",
        heading: "Where did my files go?",
        blocks: [
          { p: "Nothing is deleted behind your back. Look in `common\\<Game>\\`, in `archive\\<date>\\` (originals and `_replaced` versions), in `inbox\\`, or in the source folder if you used the Organizer. See [[library-layout]] and [[safety]]." },
        ],
      },
    ],
  },

  {
    id: "glossary",
    icon: "📖",
    title: "Glossary",
    summary: "Short definitions of the terms used in the launcher.",
    group: "Reference",
    sections: [
      {
        id: "terms",
        heading: "Terms",
        blocks: [
          { table: {
            head: ["Term", "Meaning"],
            rows: [
              ["Library", "The folder that holds all your games and the launcher's data."],
              ["Organised library", "A library with `common\\<Game>\\<version>\\` and a `game.json` per game."],
              ["Version", "One copy of a game, in its own folder under the game."],
              ["Default version", "The version the Play button starts: the newest, unless you pinned one with ★."],
              ["Launch file / exe", "The program or HTML file that starts a version."],
              ["Engine", "The technology the game is built with (Ren'Py, Unity, RPG Maker, Godot, HTML, NW.js, Wolf RPG, KiriKiri, TyranoScript, AliceSoft)."],
              ["Inbox", "The folder watched for new archives."],
              ["Staging", "Temporary space where archives are unpacked before being placed."],
              ["Archive (folder)", "Where processed archives are kept, by date."],
              ["Attachment", "A guide, document or image stored with a game."],
              ["Loose attachment", "An attachment not linked to a game yet."],
              ["Metadata", "Cover, description, tags, developer, version and screenshots from game sites."],
              ["Main / supplementary source", "Main sources fill all fields; supplementary ones only empty fields and tags. See [[metadata-sources]]."],
              ["Layout", "The look of the launcher: Steam (list and top bar) or Ubiquity (icon bar, hero banner, cover grid). See [[layouts]]."],
              ["Saved filter", "A named search with an icon that you can apply with one click. See [[search-filters]]."],
              ["Start method", "How Play starts a game: Normal, through MTool, or with a Japanese locale. Set per game. See [[mtool]]."],
              ["MTool", "A separate translation/trainer program that the launcher can open supported games through. See [[mtool]]."],
              ["Locale Emulator (JP)", "A separate free program that starts a game with a Japanese system language. Used by the start method “Japanese locale”. See [[mtool#le]]."],
              ["Add folder", "Putting a folder of already unpacked games into the library, with preview and undo. See [[add-folder]]."],
              ["Repair", "Moving loose game files from a hand-filled game folder into a new version folder. See [[repair]]."],
              ["Portable mode", "Keeping the launcher's per-PC data in a `data` folder next to the program. See [[library-layout#portable]]."],
              ["Update label", "A reminder that a main source lists a newer version than yours. See [[updates]]."],
              ["Manifest (`game.json`)", "The file that describes one game."],
              ["Journal", "A log written before each move or deletion, so it can be undone or audited."],
              ["Read-only mode", "The launcher shows the library but does not change it."],
              ["Tray", "The Windows notification area near the clock where the launcher keeps running."],
            ],
          } },
        ],
      },
    ],
  },
];
