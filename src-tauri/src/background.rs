//! Background behavior of the app: system tray, closing to the tray, autostart, notifications and
//! clean shutdown.

use crate::commands::update_settings;
use crate::commands::{AppState, SharedState};
use crate::i18n::tr;
use crate::import_commands::do_open_inbox;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Window, WindowEvent};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_notification::NotificationExt as _;

const MAIN: &str = "main";
const QUIT_WAIT: Duration = Duration::from_secs(15);

/// Was the app started with `--hidden` (straight to the system tray)?
pub fn start_hidden(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| a == "--hidden")
}

/// Shows the main window, restores it from minimized and gives it focus.
pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(MAIN) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// What should happen to the autostart registration: `Some(true)` enable, `Some(false)` disable,
/// `None` do nothing. Debug builds never register. A loose exe from a build folder
/// (`...\target\debug|release`) must never end up in autostart; only an installed version.
pub fn autostart_change(
    wanted: bool,
    enabled: bool,
    debug_build: bool,
    installed: bool,
) -> Option<bool> {
    if debug_build || wanted == enabled || (wanted && !installed) {
        None
    } else {
        Some(wanted)
    }
}

/// Does this exe run from an installed bundle (not somewhere under a `target` build folder)?
pub fn is_installed_exe(exe: &std::path::Path) -> bool {
    !exe.components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case("target"))
}

fn running_installed() -> bool {
    std::env::current_exe().is_ok_and(|e| is_installed_exe(&e))
}

/// Warning for the Import page if autostart is wanted but not being registered.
pub fn autostart_notice(wanted: bool) -> Option<String> {
    notice_for(wanted, running_installed())
}

fn notice_for(wanted: bool, installed: bool) -> Option<String> {
    (wanted && !installed).then(|| tr("bg.autostart_notice", &[]))
}

/// Synchronizes Windows autostart with the setting (no-op in debug builds and for a loose exe; the
/// latter is silently skipped and reported by `autostart_notice`).
pub fn sync_autostart(app: &AppHandle, wanted: bool) -> Result<(), String> {
    let manager = app.autolaunch();
    let enabled = manager.is_enabled().unwrap_or(false);
    match autostart_change(wanted, enabled, cfg!(debug_assertions), running_installed()) {
        Some(true) => manager
            .enable()
            .map_err(|e| tr("bg.autostart_enable_failed", &[("error", &e.to_string())])),
        Some(false) => manager
            .disable()
            .map_err(|e| tr("bg.autostart_disable_failed", &[("error", &e.to_string())])),
        None => Ok(()),
    }
}

/// Shows a system notification; errors are only logged.
pub fn notify(app: &AppHandle, title: &str, body: &str) {
    if let Err(e) = app.notification().builder().title(title).body(body).show() {
        eprintln!("melding tonen mislukt: {e}");
    }
}

/// Closing the window hides it to the system tray; the first time with a notification.
pub fn on_close_requested(app: &AppHandle, window: &Window, api: &tauri::CloseRequestApi) {
    api.prevent_close();
    let _ = window.hide();
    let state = app.state::<SharedState>();
    let mut first_time = false;
    if let Err(e) = update_settings(&state, |s| {
        first_time = !s.tray_hint_shown;
        s.tray_hint_shown = true;
    }) {
        eprintln!("instellingen opslaan mislukt: {e}");
    }
    if first_time {
        notify(
            app,
            &tr("bg.still_running_title", &[]),
            &tr("bg.still_running_body", &[("quit", &tr("tray.quit", &[]))]),
        );
    }
}

fn build_tray_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let open = MenuItem::with_id(app, "open", tr("tray.open", &[]), true, None::<&str>)?;
    let inbox = MenuItem::with_id(app, "inbox", tr("tray.inbox", &[]), true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", tr("tray.quit", &[]), true, None::<&str>)?;
    Menu::with_items(app, &[&open, &inbox, &quit_item])
}

/// Rebuilds the system tray menu in the current language.
pub fn rebuild_tray_menu(app: &AppHandle) -> tauri::Result<()> {
    if let Some(tray) = app.tray_by_id("main") {
        tray.set_menu(Some(build_tray_menu(app)?))?;
    }
    Ok(())
}

/// Creates the system tray icon: left-click opens, the menu has Open, Open inbox, Quit.
pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let menu = build_tray_menu(app)?;
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("Pgame Launcher")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main(app),
            "inbox" => {
                // Takes the library lock: never on the UI thread.
                let app = app.clone();
                std::thread::spawn(move || {
                    let state = app.state::<SharedState>();
                    if let Err(e) = do_open_inbox(&state) {
                        notify(&app, &tr("bg.inbox_failed", &[]), &e);
                    }
                });
            }
            "quit" => quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// Waits until the worker is idle (max `timeout`); `true` if it is idle.
pub fn wait_until_idle(state: &AppState, timeout: Duration) -> bool {
    let start = Instant::now();
    while state.import.busy.load(Ordering::SeqCst) {
        if start.elapsed() >= timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// Starts shutdown: aborts a running import (a running placement is finished), waits at most 15 s
/// and then closes the app. Does not block the caller.
pub fn quit(app: &AppHandle) {
    let state = app.state::<SharedState>().inner().clone();
    state.import.quitting.store(true, Ordering::SeqCst);
    state.import.cancel.store(true, Ordering::SeqCst);
    state.import.wake();
    let app = app.clone();
    std::thread::spawn(move || {
        // Running play sessions: write checkpoints immediately (before waiting for the import, so a
        // hard stop during those 15 s costs no play time); the next start recovers them.
        state.play.tracker.flush(crate::commands::now_ts());
        if !wait_until_idle(&state, QUIT_WAIT) {
            eprintln!("afsluiten: import reageerde niet binnen 15 s");
        }
        state.play.tracker.flush(crate::commands::now_ts());
        app.exit(0);
    });
}

/// Hooks closing of the main window to `on_close_requested`.
pub fn handle_window_event(window: &Window, event: &WindowEvent) {
    if let WindowEvent::CloseRequested { api, .. } = event
        && window.label() == MAIN
    {
        on_close_requested(window.app_handle(), window, api);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_hidden_flag() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(start_hidden(&a(&["pgame.exe", "--hidden"])));
        assert!(!start_hidden(&a(&["pgame.exe"])));
        assert!(!start_hidden(&a(&[])));
    }

    #[test]
    fn autostart_decisions() {
        assert_eq!(autostart_change(true, false, false, true), Some(true));
        assert_eq!(autostart_change(false, true, false, true), Some(false));
        assert_eq!(autostart_change(true, true, false, true), None);
        assert_eq!(autostart_change(false, false, false, true), None);
        // Debug builds never register.
        assert_eq!(autostart_change(true, false, true, true), None);
        assert_eq!(autostart_change(false, true, true, true), None);
        // A loose exe never registers, but an old registration may be removed.
        assert_eq!(autostart_change(true, false, false, false), None);
        assert_eq!(autostart_change(false, true, false, false), Some(false));
    }

    #[test]
    fn installed_exe_predicate() {
        use std::path::Path;
        assert!(is_installed_exe(Path::new(
            r"C:\Program Files\Pgame Launcher\pgame-launcher.exe"
        )));
        assert!(is_installed_exe(Path::new(
            r"C:\Users\x\AppData\Local\Pgame Launcher\pgame-launcher.exe"
        )));
        assert!(!is_installed_exe(Path::new(
            r"D:\Pgame launcher\src-tauri\target\release\pgame-launcher.exe"
        )));
        assert!(!is_installed_exe(Path::new(
            r"D:\x\Target\debug\pgame-launcher.exe"
        )));
        // The build-folder test applies to folder names, not to parts of a name.
        assert!(is_installed_exe(Path::new(
            r"C:\Apps\targets\pgame-launcher.exe"
        )));
        assert_eq!(
            notice_for(true, false).as_deref(),
            Some("Autostart alleen bij geïnstalleerde versie")
        );
        assert_eq!(notice_for(false, false), None);
        assert_eq!(notice_for(true, true), None);
    }

    #[test]
    fn wait_until_idle_times_out_when_busy() {
        let cfg = tempfile::tempdir().unwrap();
        let state = AppState::new(cfg.path().to_path_buf(), None, None);
        assert!(wait_until_idle(&state, Duration::from_millis(10)));
        state.import.busy.store(true, Ordering::SeqCst);
        assert!(!wait_until_idle(&state, Duration::from_millis(150)));
    }
}
