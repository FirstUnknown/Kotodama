#![allow(dead_code)]

mod bridge;
mod pipeline;
mod updater;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use kotodama_core::{init_logging, KotodamaPaths, Settings};
use kotodama_llm::{AgeRating, LlmClient, LlamaServerProcess};
use kotodama_ocr::LiveOverlayController;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, RunEvent, WindowEvent};

pub struct AppState {
    pub paths: KotodamaPaths,
    pub settings: Mutex<Settings>,
    pub active_styles: Mutex<Vec<String>>,
    pub bypass_tm_read: Mutex<bool>,
    pub llm_client: LlmClient,
    pub llama_server: Arc<tokio::sync::Mutex<Option<LlamaServerProcess>>>,
    pub cancel_flag: Arc<AtomicBool>,
    pub live_overlay: Arc<LiveOverlayController>,
}

impl AppState {
    pub fn bootstrap() -> Self {
        let initial_paths = KotodamaPaths::resolve(None);
        let initial_settings = Settings::load(&initial_paths.settings_path());
        let resolved_paths = if initial_settings.data_dir.trim().is_empty() {
            initial_paths
        } else {
            KotodamaPaths::resolve(Some(&initial_settings.data_dir))
        };
        let _ = resolved_paths.ensure_dirs();
        init_logging(&resolved_paths.logs_dir);

        let settings = Settings::load(&resolved_paths.settings_path());
        let mut default_styles = vec!["uncensored".to_string(), "gender".to_string()];
        if settings.auto_font {
            default_styles.push("font".to_string());
        }

        Self {
            paths: resolved_paths,
            settings: Mutex::new(settings),
            active_styles: Mutex::new(default_styles),
            bypass_tm_read: Mutex::new(false),
            llm_client: LlmClient::new(),
            llama_server: Arc::new(tokio::sync::Mutex::new(None)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            live_overlay: Arc::new(LiveOverlayController::new()),
        }
    }

    pub fn clone_for_task(&self) -> Self {
        Self {
            paths: self.paths.clone(),
            settings: Mutex::new(self.settings.lock().expect("settings lock").clone()),
            active_styles: Mutex::new(self.active_styles.lock().expect("styles lock").clone()),
            bypass_tm_read: Mutex::new(*self.bypass_tm_read.lock().expect("bypass lock")),
            llm_client: self.llm_client.clone(),
            llama_server: self.llama_server.clone(),
            cancel_flag: self.cancel_flag.clone(),
            live_overlay: self.live_overlay.clone(),
        }
    }

    pub fn age_rating(&self) -> AgeRating {
        let st = self.settings.lock().expect("settings lock");
        AgeRating::from_str_lossy(&st.age_rating)
    }
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let state = AppState::bootstrap();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .invoke_handler(tauri::generate_handler![bridge::api_dispatch])
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_title(
                    "Kotodama (言霊) — AI Game Localization Engine by First_Unknown",
                );
            }

            // System tray: left click restores the window, right click opens the menu.
            let tray_result = (|| -> tauri::Result<()> {
                let show_item =
                    MenuItem::with_id(app, "tray-show", "Открыть Kotodama", true, None::<&str>)?;
                let quit_item =
                    MenuItem::with_id(app, "tray-quit", "Закрыть программу", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&show_item, &quit_item])?;
                let mut tray = TrayIconBuilder::with_id("kotodama-tray")
                    .menu(&menu)
                    .tooltip("Kotodama — перевод игр")
                    .show_menu_on_left_click(false);
                if let Some(icon) = app.default_window_icon().cloned() {
                    tray = tray.icon(icon);
                }
                tray.on_menu_event(|app_handle, event| match event.id.as_ref() {
                    "tray-show" => show_main_window(app_handle),
                    "tray-quit" => app_handle.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| match event {
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                    | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } => show_main_window(tray.app_handle()),
                    _ => {}
                })
                .build(app)?;
                Ok(())
            })();
            if let Err(e) = tray_result {
                tracing::error!("Не удалось создать значок в системном трее: {e}");
            }

            let handle = app.handle().clone();
            let auto_live = app
                .state::<AppState>()
                .settings
                .lock()
                .map(|s| s.live_autostart)
                .unwrap_or(false);
            if auto_live {
                tauri::async_runtime::spawn(async move {
                    let st = handle.state::<AppState>();
                    let _ = bridge::handle_overlay_start(&st).await;
                });
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                let behavior = app
                    .state::<AppState>()
                    .settings
                    .lock()
                    .map(|s| s.close_behavior.clone())
                    .unwrap_or_else(|_| "ask".to_string());
                match behavior.as_str() {
                    "tray" => {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                    "exit" => {}
                    _ => {
                        api.prevent_close();
                        let _ = app.emit("close-requested", ());
                    }
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building Kotodama Tauri application");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            let st = app_handle.state::<AppState>();
            st.cancel_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            st.live_overlay.stop();
            tauri::async_runtime::block_on(async {
                let mut guard = st.llama_server.lock().await;
                if let Some(mut srv) = guard.take() {
                    srv.stop().await;
                }
            });
        }
    });
}
