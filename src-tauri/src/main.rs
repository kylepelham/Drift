#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod clipboard;
mod commands;
mod computers;
mod config;
mod editor;
mod file_preview;
mod fonts;
mod native;
mod opencode_import;
mod permissions;
mod placement;
mod prompts;
mod remote;
mod remote_auth;
mod remote_tls;
mod session_search;
mod startup;
mod storage;
mod store;
mod taskbar;
mod ui_state;
mod updater;
mod usage_limits;
mod voice;

use config::ConfigRoot;
use tauri::{Manager, RunEvent};
use voice::VoiceDownload;

/// Windows CREATE_NO_WINDOW flag; prevents spawned console processes from flashing a terminal.
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Records the first placement of the launch window so it is placed only once.
static WINDOW_REVEALED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Places the launch window where it was left, else centered on the main screen, before its reveal.
/// The preload reveals the hidden window after paint, independently of engine startup.
fn position_main_window(window: &tauri::WebviewWindow) -> tauri::Result<()> {
    if placement::restore(window) {
        return Ok(());
    }
    let Some(monitor) = window.primary_monitor()? else {
        return window.center();
    };

    let monitor_position = monitor.position();
    let monitor_size = monitor.size();
    let window_size = window.outer_size()?;
    let x = monitor_position.x as i64 + (monitor_size.width as i64 - window_size.width as i64) / 2;
    let y = monitor_position.y as i64 + (monitor_size.height as i64 - window_size.height as i64) / 2;

    window.set_position(tauri::PhysicalPosition::new(x as i32, y as i32))
}

fn reveal_main_window(window: &tauri::WebviewWindow) {
    let first = !WINDOW_REVEALED.load(std::sync::atomic::Ordering::SeqCst);
    if first {
        // A window that could not be placed still shows, wherever the system put it.
        let _ = position_main_window(window);
        placement::maximize_if_saved(window);
    }
    if window.show().is_err() {
        return;
    }

    if !WINDOW_REVEALED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        startup::mark("window-visible");
    }
    let _ = window.unminimize();
    let _ = window.set_focus();
}

/// Gives the borderless Windows window the same smooth corners as the Windows
/// shell, while leaving the inset surfaces to the webview.
#[cfg(windows)]
fn apply_native_window_region(window: &tauri::WebviewWindow) {
    let Ok(size) = window.inner_size() else { return };
    let Ok(hwnd) = window.hwnd() else { return };
    let is_rectangular = window.is_maximized().unwrap_or(false) || window.is_fullscreen().unwrap_or(false);
    let scale = window.scale_factor().unwrap_or(1.0);
    let width = size.width.min(i32::MAX as u32) as i32;
    let height = size.height.min(i32::MAX as u32) as i32;
    if width <= 0 || height <= 0 {
        return;
    }
    let radius = (48.0 * scale).round().clamp(1.0, (width.min(height) / 2) as f64) as i32;

    // SAFETY: The HWND belongs to this live Tauri window. These attributes are
    // scalar values whose lifetime only needs to cover each API call.
    unsafe {
        if is_rectangular {
            // Maximized and fullscreen windows must reach the monitor edges.
            // Clearing the HRGN also prevents the previous rounded windowed
            // shape from being retained after a state transition.
            let _ = windows_sys::Win32::Graphics::Gdi::SetWindowRgn(hwnd.0, std::ptr::null_mut(), 1);
        } else {
            // DWM supplies the anti-aliased preference, while the region clips
            // the borderless HWND itself so transparent corners reveal the desktop.
            let region = windows_sys::Win32::Graphics::Gdi::CreateRoundRectRgn(
                0,
                0,
                width.saturating_add(1),
                height.saturating_add(1),
                radius.saturating_mul(2),
                radius.saturating_mul(2),
            );
            if !region.is_null() && windows_sys::Win32::Graphics::Gdi::SetWindowRgn(hwnd.0, region, 1) == 0 {
                let _ = windows_sys::Win32::Graphics::Gdi::DeleteObject(region.cast());
            }
        }

        // Let DWM own the anti-aliased outer curve. A GDI HRGN clips on whole
        // pixels and makes the corners visibly stepped at fractional scaling.
        let corner_preference = if is_rectangular {
            windows_sys::Win32::Graphics::Dwm::DWMWCP_DONOTROUND
        } else {
            windows_sys::Win32::Graphics::Dwm::DWMWCP_ROUND
        };
        let _ = windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd.0,
            windows_sys::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&corner_preference as *const i32).cast(),
            std::mem::size_of_val(&corner_preference) as u32,
        );

        // Suppress the active resize frame. COLOR_NONE is the documented
        // value for a rounded window with no visible native border.
        let border_color = 0xFFFFFFFEu32;
        let _ = windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd.0,
            windows_sys::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR as u32,
            (&border_color as *const u32).cast(),
            std::mem::size_of_val(&border_color) as u32,
        );
    }
}

#[cfg(not(windows))]
fn apply_native_window_region(_: &tauri::WebviewWindow) {}

#[tauri::command]
fn show_main_window(window: tauri::WebviewWindow) {
    reveal_main_window(&window);
}

#[tauri::command]
fn open_webview_devtools(window: tauri::WebviewWindow) {
    window.open_devtools();
}

/// The window and taskbar icon in the accent shade for the taskbar, painted by the webview as RGBA pixels.
#[tauri::command]
fn set_window_icon(window: tauri::WebviewWindow, rgba: Vec<u8>, size: u32) -> Result<(), String> {
    if rgba.len() as u64 != u64::from(size) * u64::from(size) * 4 {
        return Err(format!("{} bytes is not a {size}x{size} RGBA icon", rgba.len()));
    }

    window
        .set_icon(tauri::image::Image::new_owned(rgba, size, size))
        .map_err(|error| error.to_string())
}

fn main() {
    startup::mark("process-start");
    // Reqwest is built without a bundled provider so the release build needs no extra C toolchain.
    let _ = rustls::crypto::ring::default_provider().install_default();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            reveal_running(app);
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(computers::navigation_guard())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(VoiceDownload::default())
        .manage(permissions::DictationConsent::default())
        .invoke_handler(commands())
        .setup(setup)
        .build(tauri::generate_context!())
        .expect("failed to build drift")
        .run(on_run_event);
}

/// Every command the UI invokes.
fn commands() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    // generate_handler! resolves command helper macros in their defining module, not through ordinary re-exports.
    tauri::generate_handler![
        native::native_engine_status,
        fonts::system_fonts,
        opencode_import::opencode_import_summary,
        updater::check_update,
        updater::install_update,
        usage_limits::provider_usage,
        updater::update_support,
        clipboard::clipboard_write_text,
        config::config_read,
        editor::pick_folder,
        editor::save_json_file,
        editor::open_file,
        editor::open_file_in_editor,
        file_preview::read_file_preview,
        commands::store_workspaces,
        commands::store_removed_workspaces,
        commands::store_add_workspace,
        commands::store_save_workspace,
        commands::store_touch_workspace,
        commands::store_remove_workspace,
        commands::store_expired_removed_workspaces,
        commands::store_forget_workspace,
        commands::store_archived,
        commands::store_archive_session,
        commands::store_unarchive_session,
        commands::store_expired_archived,
        prompts::prompt_snapshot,
        prompts::prompt_save,
        prompts::prompt_reset,
        show_main_window,
        open_webview_devtools,
        set_window_icon,
        taskbar::taskbar_light,
        commands::session_search,
        commands::storage_stats,
        commands::storage_prune,
        commands::storage_compact,
        voice::voice_supported,
        voice::voice_acceleration,
        voice::voice_models,
        voice::voice_model_download,
        voice::voice_model_remove,
        voice::voice_model_cancel,
        voice::voice_transcribe,
        permissions::voice_dictation_set_enabled,
        remote::access_commands::remote_access_status,
        remote::access_commands::remote_access_enable,
        remote::access_commands::remote_access_disable,
        remote::access_commands::remote_access_set_browser,
        remote::access_commands::remote_access_set_tunnel,
        remote::access_commands::remote_access_requests,
        remote::access_commands::remote_access_answer,
        remote::access_commands::remote_access_revoke,
        remote::access_commands::remote_access_set_password,
        computers::computers_list,
        computers::computers_set_tabs,
        computers::computers_online,
        computers::computers_nearby,
        computers::computers_ask,
        computers::computers_answer,
        computers::computers_cancel,
        computers::computers_open,
        computers::computers_forget,
        ui_state::ui_state_initialize,
        ui_state::ui_state_snapshot,
        ui_state::ui_state_update,
        ui_state::timeout::shell_timeout_initialize,
        ui_state::timeout::shell_timeout_snapshot,
        ui_state::timeout::shell_timeout_update
    ]
}

/// A second launch shows the window already running, once it has been revealed.
fn reveal_running(app: &tauri::AppHandle) {
    if !WINDOW_REVEALED.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    if let Some(window) = app.webview_windows().values().next() {
        reveal_main_window(window);
    }
}

fn on_run_event(app: &tauri::AppHandle, event: RunEvent) {
    if let RunEvent::WindowEvent { label, event, .. } = &event
        && label == "main"
        && matches!(
            event,
            tauri::WindowEvent::Resized(_) | tauri::WindowEvent::ScaleFactorChanged { .. }
        )
        && let Some(window) = app.get_webview_window("main")
    {
        apply_native_window_region(&window);
    }
    if let RunEvent::Exit = event {
        app.state::<remote::RemoteAccess>().stop_on_exit();
        native::stop(app);
    }
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    startup::mark("setup-start");
    let launch_window = app
        .get_webview_window("main")
        .ok_or_else(|| std::io::Error::other("main window was not created"))?;
    apply_native_window_region(&launch_window);
    let data_dir = app.path().app_data_dir().expect("no app data dir");
    let config_dir = app.path().app_config_dir().expect("no app config dir");
    std::fs::create_dir_all(&config_dir).expect("failed to create config dir");
    app.manage(ConfigRoot(config_dir));

    let engine = native::start(app.handle(), &data_dir).expect("failed to open the drift engine");
    let store = store::attach(engine.store.clone()).expect("failed to open drift store");
    native::push_agent_overrides(app.handle(), &store).expect("failed to load agent settings");
    let ui_state = ui_state::UiStateAuthority::load(&store).expect("failed to load UI mirror state");
    let shell_timeout = ui_state::ShellTimeoutAuthority::load(&store).expect("failed to load shell timeout policy");
    if let Some(policy) = shell_timeout.current() {
        native::push_shell_timeout(app.handle(), policy.timeout_ms);
    }

    let dictation_enabled = store.dictation_enabled().unwrap_or(false);
    app.state::<permissions::DictationConsent>().set(dictation_enabled);
    app.manage(store);
    app.manage(placement::Tracker::default());
    placement::track(&launch_window, || {
        WINDOW_REVEALED.load(std::sync::atomic::Ordering::SeqCst)
    });
    app.manage(ui_state);
    app.manage(shell_timeout);
    app.manage(opencode_import::start(app.handle()));
    #[cfg(windows)]
    permissions::install(app)?;

    let remote_access = remote::RemoteAccess::load(app.handle(), &app.state::<store::Store>(), &data_dir)
        .expect("failed to load remote access settings");
    let start_remote = remote_access.should_start();
    app.manage(remote_access);
    app.manage(computers::Linked::new(data_dir.clone()));
    if start_remote {
        let app = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            let access = app.state::<remote::RemoteAccess>();
            if let Err(error) = access.start().await {
                access.set_error(error.to_string());
            }
        });
    }
    std::thread::spawn(updater::clear_finished_installers);
    taskbar::watch(app.handle());
    startup::mark("setup-complete");

    // Recover if the preload script never observes paint or cannot invoke the reveal.
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        if !WINDOW_REVEALED.load(std::sync::atomic::Ordering::SeqCst) {
            reveal_main_window(&launch_window);
        }
    });

    Ok(())
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
