pub mod attachments;
pub mod background;
pub mod commands;
pub mod f95_commands;
#[cfg(any(test, feature = "fixtures"))]
pub mod fixtures;
pub mod foldernames;
pub mod fsops;
pub mod i18n;
mod i18n_msgs;
pub mod import;
pub mod import_commands;
pub mod import_worker;
pub mod journal;
pub mod launch;
pub mod library;
pub mod locale_emu;
pub mod manifest;
pub mod model;
pub mod mtool;
pub mod naming;
pub mod organizer;
pub mod organizer_commands;
pub mod paths;
pub mod play;
pub mod play_commands;
pub mod saves;
pub mod scan;
pub mod scrape;
pub mod scrape_commands;
pub mod settings;
pub mod sevenzip;
#[cfg(test)]
mod test_support;
pub mod update_commands;
pub mod updates;

use library::Library;
use std::sync::Arc;
use tauri::Manager;

/// Creates the main window from the config (`create: false`), so in portable mode the WebView2 user
/// data can sit next to the exe.
fn create_main_window(app: &tauri::AppHandle) -> tauri::Result<()> {
    let Some(cfg) = app.config().app.windows.iter().find(|w| w.label == "main") else {
        return Ok(());
    };
    let mut builder = tauri::WebviewWindowBuilder::from_config(app, cfg)?;
    if let Some(dir) = paths::current().and_then(|r| r.webview_dir.clone()) {
        builder = builder.data_directory(dir);
    }
    builder.build()?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let settings_dir = settings::default_dir().expect("geen configuratiemap beschikbaar");
    // A failed open leaves the library at `None` and keeps the cause in `open_error`; the commands
    // report it and the frontend then opens the settings.
    let (library, open_error) = match settings::load(&settings_dir).library_path {
        Some(p) => match Library::open(&p, &commands::host_name()) {
            Ok(lib) => (Some(lib), None),
            Err(e) => (None, Some(e.to_string())),
        },
        None => (None, None),
    };
    let state: commands::SharedState =
        Arc::new(commands::AppState::new(settings_dir, library, open_error));
    let setup_state = state.clone();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // A second start with --hidden (e.g. autostart) must not bring the window to the front.
            if !background::start_hidden(&args) {
                background::show_main(app)
            }
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--hidden"]),
        ))
        .plugin(tauri_plugin_notification::init())
        .manage(state)
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            create_main_window(&handle)?;
            *setup_state
                .resource_dir
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = handle.path().resource_dir().ok();
            let s = settings::load(&setup_state.settings_dir);
            i18n::set_current(i18n::resolve_language(s.language.as_deref()));
            import_commands::relocate_seven_zip(&setup_state, &s);
            background::setup_tray(&handle)?;
            if let Err(e) = background::sync_autostart(&handle, s.autostart) {
                eprintln!("{e}");
            }
            let args: Vec<String> = std::env::args().collect();
            if !background::start_hidden(&args) {
                background::show_main(&handle);
            }
            import_worker::start(handle.clone(), setup_state.clone());
            play_commands::start(handle.clone(), setup_state.clone());
            setup_state
                .meta
                .set_f95_fetcher(Arc::new(scrape::webview_fetch::WebviewFetcher::new(
                    handle.clone(),
                )));
            update_commands::start(handle.clone(), setup_state.clone());
            scrape_commands::start(handle, setup_state.clone());
            Ok(())
        })
        .on_window_event(background::handle_window_event)
        .invoke_handler(tauri::generate_handler![
            commands::get_settings,
            commands::set_source_secret,
            commands::set_source_enabled,
            commands::set_layout,
            commands::set_tile_shape,
            commands::set_saved_filters,
            commands::set_vndb_ero_tags,
            commands::set_language,
            commands::mtool_status,
            commands::mtool_set_path,
            commands::mtool_detect,
            commands::locale_emu_status,
            commands::locale_emu_set_path,
            commands::locale_emu_detect,
            commands::locale_emu_open_folder,
            commands::set_library_path,
            commands::rescan,
            commands::list_games,
            commands::is_read_only,
            commands::launch_version,
            commands::open_version_folder,
            commands::set_launch_target,
            commands::rescan_full,
            commands::set_default_version,
            commands::take_over_lock,
            organizer_commands::organizer_plan,
            organizer_commands::merge_plan,
            organizer_commands::merge_check,
            organizer_commands::merge_execute,
            organizer_commands::merge_cancel,
            organizer_commands::repair_plan,
            organizer_commands::repair_execute,
            organizer_commands::rename_plan,
            organizer_commands::rename_execute,
            organizer_commands::tidy_plan,
            organizer_commands::tidy_execute,
            organizer_commands::merge_classify_drop,
            organizer_commands::organizer_check,
            organizer_commands::organizer_execute,
            organizer_commands::organizer_runs,
            organizer_commands::organizer_abandon,
            organizer_commands::organizer_resume,
            organizer_commands::organizer_undo,
            import_commands::import_status,
            import_commands::import_queue,
            import_commands::import_set_enabled,
            import_commands::import_action,
            import_commands::import_add_paths,
            import_commands::mtool_install,
            import_commands::mtool_default_install_dir,
            import_commands::locale_emu_install,
            import_commands::locale_emu_default_install_dir,
            import_commands::import_add_folder,
            import_commands::import_open_inbox,
            import_commands::import_cancel_current,
            import_commands::archive_list,
            import_commands::archive_delete,
            import_commands::archive_keep,
            import_commands::get_import_settings,
            import_commands::set_import_settings,
            play_commands::launch_with_mtool,
            play_commands::launch_normal,
            play_commands::launch_with_method,
            play_commands::cancel_waiting_session,
            play_commands::set_play_with,
            play_commands::dismiss_hint,
            play_commands::play_sessions,
            play_commands::discard_session,
            play_commands::save_info,
            play_commands::open_save_dir,
            play_commands::set_save_override,
            play_commands::dismiss_save_proposals,
            play_commands::game_details,
            play_commands::set_game_title,
            play_commands::list_attachments,
            play_commands::loose_attachments,
            play_commands::add_attachments,
            play_commands::add_attachments_from_folder,
            play_commands::link_attachment,
            play_commands::unlink_attachment,
            play_commands::open_attachment,
            play_commands::open_attachments_folder,
            scrape_commands::meta_status,
            scrape_commands::meta_search,
            scrape_commands::meta_link,
            scrape_commands::meta_unlink,
            scrape_commands::meta_refresh,
            scrape_commands::meta_clear,
            scrape_commands::meta_scan_stop,
            scrape_commands::meta_scan_all,
            scrape_commands::meta_enrich_all,
            scrape_commands::meta_enrich_pause,
            scrape_commands::meta_enrich_resume,
            scrape_commands::meta_queue_status,
            scrape_commands::meta_states,
            scrape_commands::meta_search_site,
            scrape_commands::meta_f95_candidates,
            scrape_commands::source_test,
            scrape_commands::meta_set_field,
            scrape_commands::meta_reset_field,
            scrape_commands::set_auto_metadata,
            import_commands::known_archive_passwords,
            import_commands::set_archive_passwords,
            scrape_commands::meta_media,
            scrape_commands::meta_thumb,
            f95_commands::f95_login_open,
            f95_commands::f95_status,
            f95_commands::f95_set_enabled,
            update_commands::update_check_now,
            update_commands::update_check_status,
            update_commands::open_source_page,
            update_commands::download_hint,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
