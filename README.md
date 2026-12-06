# Pgame Launcher

Pgame Launcher is a Windows 11 launcher for offline games. It gives you one tidy library list, a page per game with a Play button, info, screenshots, attachments and versions, and it can import downloaded archives for you. It is built with Tauri 2 (Rust) and Svelte 5, and the interface is available in Dutch and English.

This page explains how to install and set it up. The full user guide is the **Wiki** tab inside the app.

## Requirements

- Windows 11 (64-bit).
- WebView2 runtime. It is part of Windows 11. If it is missing, the installer is set up to download and install it for you.
- Disk space: the launcher itself is small, but your games are not. While importing, the library drive needs roughly twice the size of the archive free during extraction.

## Install

1. Get the installer, `Pgame Launcher_<version>_x64-setup.exe`.
   - Download it from the [GitHub Releases](https://github.com/420Appel/Pgame-Launcher/releases) page of Pgame Launcher.
   - Or build it from source, see [DEVELOPMENT.md](DEVELOPMENT.md). The installer ends up in `src-tauri\target\release\bundle\nsis\`.
2. Run it. The installer asks for a language (Dutch or English) and installs **per user** into `%LOCALAPPDATA%\Pgame Launcher`. It does not need administrator rights.
3. Start **Pgame Launcher** from the Start menu.

### Windows SmartScreen warning

The installer is **not code-signed**, so Windows SmartScreen may say "Windows protected your PC" with an unknown publisher. That is expected for an unsigned build. If you trust the file you built or downloaded, click **More info**, then **Run anyway**.

## First start

On the first start there is no library yet, so **Settings** opens by itself.

1. Press **Choose folder…** and pick your library folder. The launcher scans it right away (the scan only reads).
2. A library is "organised" when it contains `common\<Game>\<version>\` for every game, with a `game.json` per game. A brand-new, completely empty folder is set up automatically (`common`, `inbox` and `archive` are created for you). If your games are lying around in any order, use the Organizer later (see below).
3. Open **➕ Add games** and press **Turn on import for this library** (the same switch in Settings is called "Import enabled for this library"). Import is off by default; until you turn it on, the inbox is ignored.
4. Choose a language under **Settings** → **Taal / Language** (Nederlands or English). On first start it follows Windows, and changes apply immediately.

## Adding your games

Archive import and Add folder need an organised, writable library.

### Archives: drop, inbox or Import folder

Download the archive yourself; the launcher never downloads games. Then do one of these:

- Drag the archive (`.zip`, `.rar`, `.7z`, also split parts such as `.part1.rar` or `.001`) onto the **Add games** drop zone or anywhere on the window, or press **Choose file**.
- Put the archive in the inbox folder `<library>\inbox\` (**Open inbox** on the Add games page opens it). The launcher waits until the download has finished.
- Press **📂 Import folder…** and pick a folder; every archive in it is queued.

The launcher extracts one archive at a time and places the game under `common\<Game>\<version>\`. If you already own the game, it becomes a new version and your saves are copied over. Uncertain cases (password needed, unclear version, damaged archive, and so on) go to **Needs attention** and the archive stays where it is. Finished archives move to `archive\<date>\`.

### A folder of already-unpacked games

1. Open **➕ Add games** and press **Add a folder of unpacked games…**, or drop the folder on the window.
2. Review the proposal. Untick rows, edit titles and choose a game where the launcher could not decide.
3. Press **Dry run** to check without writing anything, then **Run**.

Same drive as the library: games are moved. Another drive: they are copied and the originals stay. The run can be undone from the Organizer under Previous runs.

### Tidy an existing library with the Organizer

If your games are not organised yet, open **🗂 Organizer**.

1. Check the **Target folder** (a suggestion is filled in; it must be on the same drive as the source).
2. Press **Create proposal** and review it.
3. Press **Dry run: check**, then **Run** and confirm.

Nothing is deleted or overwritten, every move is journaled, and the run can be undone.

## Optional setup

### F95Zone login

F95Zone is optional and off until you log in. Open **⚙ Settings** → **F95Zone** and press **Log in**. A window opens on the real f95zone.to site where you log in yourself. The launcher never sees or stores your password or username; Settings only shows "Logged in" or "Not logged in".

### MTool

MTool is a separate program that the launcher does not include or download. Get it from <https://mtool.app>. Then, under **Settings** → **MTool**, either:

- press **Install from zip…** (or drag the official MTool zip onto the launcher window) and choose where to install it, or
- press **Choose folder…** and point to your existing MTool folder (the one containing `Tool\MTool.exe`).

Press **Test** to check it. You can then pick **MTool** as the start method for supported games.

### Locale Emulator

Locale Emulator is also a separate program, useful for Japanese games that show garbled text. Download it from <https://github.com/xupefei/Locale-Emulator/releases>. In **Settings** → **Locale Emulator** use **Install from zip…** or **Choose folder…**. If Settings says `LECommonLibrary.dll` is missing, press **Open folder**, run `LEInstaller.exe` yourself and click Install. Press **Test**, then choose **Japanese locale** as the start method of a game (⚙ menu → Start method).

### Start with Windows

Tick **Start with Windows** in Settings to start the launcher in the system tray when you log in. This only works with the installed version.

## Portable mode

Create an empty file named `portable` (or `portable.txt`) next to `pgame-launcher.exe` and start the launcher. Settings then shows "Portable mode: data stored next to the program".

What changes: the per-PC data moves from your Windows profile into a `data` folder next to the exe (see the table below). Your game library stays wherever you set it. If the `data` folder cannot be created or written to, the launcher falls back to the normal AppData locations and warns you. Start with Windows only works with the installed version.

## Updating

Run the newer installer; it updates the existing installation. Your settings and library are kept. In portable mode the installer does not apply: copy the new exe over the old one and leave the `data` folder alone.

## Uninstalling

Uninstall it like any app, from Windows **Settings** → **Apps**. The uninstaller removes the program, its shortcuts and the Start with Windows entry. It shows a checkbox to delete the application data; if you tick it, it also removes `%APPDATA%\PgameLauncher`, `%APPDATA%\app.pgamelauncher`, `%LOCALAPPDATA%\app.pgamelauncher` and a `data` folder inside the install folder.

Your game library is never touched by the uninstaller, and neither are the `%LOCALAPPDATA%\PgameLauncher\tools` folder (MTool and Locale Emulator) or any MTool/Locale Emulator folder you chose yourself.

## Where your data lives

| What | Normal | Portable mode |
| --- | --- | --- |
| Settings (library path, language, layout, saved filters, tool folders) | `%APPDATA%\PgameLauncher\settings.json` | `data\settings.json` next to the exe |
| Browser data, including the F95Zone login | `%LOCALAPPDATA%\app.pgamelauncher` | `data\webview` |
| Tools folder (MTool, Locale Emulator installed from a zip) | `%LOCALAPPDATA%\PgameLauncher\tools` | `data\tools` |
| Your game library | The folder you chose | The folder you chose |

Inside the library: `common\` (games), `inbox\`, `archive\`, `_attachments\` and a `.launcher\` folder (index, journals, import queue, playtime sessions, scrape cache). The library is never stored in the program folder.

## Troubleshooting

- **A game does not start.**
  - If the game shows **Repair this game folder first** or a "This game folder was filled by hand" banner, press **Repair** and then **Run**. Nothing is deleted and it can be undone.
  - If the Play button reads **Choose exe**, or the wrong program starts, open ⚙ → **Choose another exe** and pick the right file (or **Browse…**).
  - A Japanese game that shows garbled text may need the **Japanese locale** start method (⚙ → Start method, needs Locale Emulator, 32-bit games only).
- **No cover.** Open the game and press **Find metadata**. If it is already linked, press **Refresh now** on the Info tab.
- **F95Zone asks for verification.** The launcher reports it and does not try to get around it (no CAPTCHA or bot-check handling). Nothing is lost; try again later.
- **A game is shown as an RJ code** (for example `[Kimochi] RJ01386981`). Press **Refresh now** to fetch the real title, then use ⚙ → **Rename folder to title…** (or **Rename folders with an RJ name…** on the Add games page for many at once).

## More

- [CHANGELOG.md](CHANGELOG.md)
- [DEVELOPMENT.md](DEVELOPMENT.md)
- The **📖 Wiki** tab in the app for the full user guide.
