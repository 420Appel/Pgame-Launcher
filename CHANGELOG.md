# Changelog

This file follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Version numbers follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [1.0.0] - 2026-12-04

### New

**Library**
- All your games in one clear list, with title, versions and start file recognised for you.
- A page per game with a Play button, info, screenshots, attachments and versions.
- Versions of the same game are grouped; pin the one you want as default.
- Sort a messy library into one tidy folder per game. You see a "from → to" proposal first, and a dry run changes nothing.
- Rename game folders to their title, one by one or in bulk, with a preview.

**Adding games**
- Drop archives (zip, rar, 7z, also multi-part) on the window or into the inbox; they are extracted once the download is finished.
- An Add games tab with a drop box and recently added games.
- Add a whole folder of unpacked games: each one is shown as new game, new version, existing game or not a game, and you can change the choice before you start.
- Saves from the previous version carry over to a new version.
- Unclear cases land in a Needs attention list: retry, skip or link to a game.
- Known archive passwords are tried for you; otherwise you are asked.

**Playing**
- Playtime and last played per game, including programs the game starts, also from the system tray.
- An Open save folder button for the common engines; if the folder is unknown, the launcher proposes one after you play.
- Attachments (PDF, text, images) per game, linked automatically when a file name matches one game. They open in your default program.
- Repair puts a game you placed by hand in its folder into the library.

**Metadata & covers**
- Cover, description, tags, developer, version and screenshots from F95Zone, kimochi.info, otomi-games.com and ryuugames.com.
- Extra sources: DLsite, VNDB, ErogameScape, FANZA, Bangumi and SteamGridDB. Each can be switched off.
- Games are linked automatically only on a certain match; otherwise you choose a match or paste the game page URL.
- You see where each field and tag came from, and your own edits survive a refresh.
- Fill in all games in one go, with pause and resume.

**Updates**
- A daily check for new versions, without logging in, with one notification when something is found.
- An Update available label with an Open download page button; you can also check manually in Settings.

**Japanese games (MTool / Japanese locale)**
- Pick how a game starts: Normal, MTool or Japanese locale, or start once differently without changing your choice.
- Japanese games get a suggestion to use MTool or the Japanese locale.
- Install MTool and Locale Emulator from their zip files; Settings has download links.

**Look & search**
- Two layouts you can switch live: Steam (list and details) and Ubiquity (home page, grid, detail page).
- Ubiquity: point at a game and its art fills the window (hero image, else a screenshot, else the cover as a poster). Home shows one row at the bottom; switch rows with up/down, the mouse wheel or the arrow buttons, and scroll a row with the side buttons. There is a new Never played row.
- Ubiquity: bigger library tiles over the dimmed art of the focused game; a game opens as a translucent panel over its art, and Back or Escape returns to the same tile.
- Ubiquity: descriptions in the Home overlay are cleaned for display (no "Language : ..." lines or bare links).
- Heroes and logos for Ubiquity come from SteamGridDB: add an API key and press Enrich all games in Settings -> Sources.
- Search with tag:, -tag:, dev:, engine:, source: and status:; case and accents do not matter.
- A tag panel, filter chips and saved filters; sort by name, last played, date added, release date or rating.
- Keyboard support in Ubiquity: arrows, Enter, Space, / to search, Escape.

**Languages**
- Dutch and English, switchable in Settings without a restart; the first start follows Windows.

**Installing**
- A per-user Windows installer in Dutch or English; the uninstaller removes your settings only if you ask.
- Portable mode: put an empty file named portable next to the program and your settings stay with it.
- Only one copy of the launcher runs at a time.

### Improved

- Merging a folder into the library no longer blocks it, and you can cancel.
- Archives you drag in from outside, such as Downloads, are moved to the library archive after a successful import (can be turned off).
- Attachment and archive folders now have English names; older ones are still recognised.
- Online lookups are spaced out politely and remembered for a while, so the same question is not asked twice.

### Fixed

- Choosing a brand-new empty folder as your library now works straight away; you no longer need to create a `common` folder by hand.
- Games that need administrator rights start again.
- Games named by an RJ code get their real title, and site tags no longer clutter titles.
- Covers no longer disappear; the first screenshot is used until a cover exists.
- A startup error is now shown, and messages appear in your language without technical codes.
- The Settings window scrolls and Close always stays visible.
- Archive passwords with spaces now work, and an MTool zip in the inbox is no longer imported as a game.
- A site that blocks access is skipped, so the others keep working; failed update checks retry.
- Ubiquity: the filter panel lines up and the library keeps its place after opening a game.

### Your data is safe

- Nothing is deleted without being logged, and every move and rename can be undone.
- Your existing games, versions, saves and attachments are never overwritten.
- Archives you drag in are only removed after a checked copy in the library archive.
- Save folders are only read, and the launcher never runs files from your attachments.
- Your F95Zone password is never stored; you log in yourself.
- Playtime and saves stay on your PC; only title searches and update checks go online.
