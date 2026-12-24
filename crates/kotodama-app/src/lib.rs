#![allow(dead_code)]

mod bridge;
mod pipeline;
mod queue_runner;
mod updater;

use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use kotodama_core::{init_logging, KotodamaPaths, Settings};
use kotodama_llm::{AgeRating, LlmClient, LlamaServerProcess};
use kotodama_ocr::{LiveOverlayController, LivePhrase};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    Emitter, Manager, PhysicalPosition, PhysicalSize, Position, RunEvent, Size, WebviewUrl,
    WebviewWindowBuilder, WindowEvent,
};

static LIVE_HISTORY_IO: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, serde::Serialize)]
pub struct ActiveTaskInfo {
    pub id: u64,
    pub kind: String,
    pub title: String,
}

struct RegisteredTask {
    kind: String,
    title: String,
    cancel: Arc<AtomicBool>,
}

/// Process-wide task registry. Background tasks get a unique id and their
/// own cancel flag, so `cancel_task(id)` cannot cancel an unrelated download
/// or preview by accident.
pub struct TaskRegistry {
    next_id: AtomicU64,
    tasks: Mutex<HashMap<u64, RegisteredTask>>,
}

impl TaskRegistry {
    fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            tasks: Mutex::new(HashMap::new()),
        }
    }

    fn register(
        self: &Arc<Self>,
        kind: &str,
        title: impl Into<String>,
        cancel: Arc<AtomicBool>,
    ) -> TaskHandle {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        lock_unpoisoned(&self.tasks).insert(
            id,
            RegisteredTask {
                kind: kind.to_string(),
                title: title.into(),
                cancel,
            },
        );
        TaskHandle {
            id,
            registry: self.clone(),
        }
    }

    fn finish(&self, id: u64) {
        lock_unpoisoned(&self.tasks).remove(&id);
    }

    pub fn snapshot(&self) -> Vec<ActiveTaskInfo> {
        let mut tasks: Vec<ActiveTaskInfo> = lock_unpoisoned(&self.tasks)
            .iter()
            .map(|(&id, task)| ActiveTaskInfo {
                id,
                kind: task.kind.clone(),
                title: task.title.clone(),
            })
            .collect();
        tasks.sort_by_key(|task| task.id);
        tasks
    }

    pub fn cancel(&self, id: Option<u64>) -> usize {
        let tasks = lock_unpoisoned(&self.tasks);
        let mut count = 0;
        for (&task_id, task) in tasks.iter() {
            if id.is_none_or(|wanted| wanted == task_id) {
                task.cancel.store(true, Ordering::SeqCst);
                count += 1;
            }
        }
        count
    }
}

pub struct TaskHandle {
    id: u64,
    registry: Arc<TaskRegistry>,
}

impl TaskHandle {
    pub fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for TaskHandle {
    fn drop(&mut self) {
        self.registry.finish(self.id);
    }
}

static TASK_REGISTRY: std::sync::OnceLock<Arc<TaskRegistry>> = std::sync::OnceLock::new();

pub fn task_registry() -> &'static Arc<TaskRegistry> {
    TASK_REGISTRY.get_or_init(|| Arc::new(TaskRegistry::new()))
}

pub(crate) fn begin_task(
    kind: &str,
    title: impl Into<String>,
    cancel: Arc<AtomicBool>,
) -> TaskHandle {
    task_registry().register(kind, title, cancel)
}

/// A panic while holding a state mutex must not brick every later command:
/// recover the inner value (all critical writes are persisted before commit).
pub(crate) fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub struct AppState {
    pub paths: KotodamaPaths,
    pub settings: Mutex<Settings>,
    pub active_styles: Mutex<Vec<String>>,
    pub bypass_tm_read: Mutex<bool>,
    pub llm_client: LlmClient,
    pub llama_server: Arc<tokio::sync::Mutex<Option<LlamaServerProcess>>>,
    pub cancel_flag: Arc<AtomicBool>,
    /// Model downloads must be cancellable independently from translation runs.
    pub download_cancel_flag: Arc<AtomicBool>,
    /// True while a backend queue worker owns the queue and the pipeline guard.
    pub queue_running: Arc<AtomicBool>,
    /// At most one model download may own the shared .part files at a time.
    pub download_active: Arc<AtomicBool>,
    /// True while a translation run or preview owns the pipeline. Shared with task clones.
    #[cfg(not(test))]
    pub run_active: Arc<AtomicBool>,
    pub live_overlay: Arc<LiveOverlayController>,
}

/// Exclusivity token for long-running pipeline commands. The flag is released only
/// when the owning spawned task (and therefore this guard) is dropped.
pub(crate) struct RunGuard {
    active: Arc<AtomicBool>,
}

impl RunGuard {
    fn try_acquire(active: &Arc<AtomicBool>) -> Option<Self> {
        active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self { active: active.clone() })
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

#[cfg(test)]
fn test_run_active_flag() -> &'static Arc<AtomicBool> {
    static ACTIVE: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();
    ACTIVE.get_or_init(|| Arc::new(AtomicBool::new(false)))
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
        match kotodama_core::QueueManager::recover_interrupted(&resolved_paths.queue_path()) {
            Ok(recovered) if recovered > 0 => {
                tracing::warn!("Восстановлено прерванных задач очереди: {recovered}");
            }
            Ok(_) => {}
            Err(error) => tracing::warn!("Не удалось проверить очередь после запуска: {error}"),
        }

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
            download_cancel_flag: Arc::new(AtomicBool::new(false)),
            queue_running: Arc::new(AtomicBool::new(false)),
            download_active: Arc::new(AtomicBool::new(false)),
            #[cfg(not(test))]
            run_active: Arc::new(AtomicBool::new(false)),
            live_overlay: Arc::new(LiveOverlayController::new()),
        }
    }

    pub fn clone_for_task(&self) -> Self {
        Self {
            paths: self.paths.clone(),
            settings: Mutex::new(crate::lock_unpoisoned(&self.settings).clone()),
            active_styles: Mutex::new(crate::lock_unpoisoned(&self.active_styles).clone()),
            bypass_tm_read: Mutex::new(*crate::lock_unpoisoned(&self.bypass_tm_read)),
            llm_client: self.llm_client.clone(),
            llama_server: self.llama_server.clone(),
            cancel_flag: self.cancel_flag.clone(),
            download_cancel_flag: self.download_cancel_flag.clone(),
            queue_running: self.queue_running.clone(),
            download_active: self.download_active.clone(),
            #[cfg(not(test))]
            run_active: self.run_active.clone(),
            live_overlay: self.live_overlay.clone(),
        }
    }

    /// Atomically start an exclusive pipeline run or return `None` if one is active.
    pub(crate) fn try_begin_run(&self) -> Option<RunGuard> {
        #[cfg(not(test))]
        {
            RunGuard::try_acquire(&self.run_active)
        }
        #[cfg(test)]
        {
            // pipeline.rs' existing unit tests construct AppState literals without the
            // new field; they share one test-only flag so exclusivity is still covered.
            RunGuard::try_acquire(test_run_active_flag())
        }
    }

    /// At most one model download at a time: two tasks must never write the
    /// same `.part` file (a second writer could corrupt the resume tail).
    pub(crate) fn try_begin_download(&self) -> Option<RunGuard> {
        RunGuard::try_acquire(&self.download_active)
    }

    pub fn age_rating(&self) -> AgeRating {
        let st = crate::lock_unpoisoned(&self.settings);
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

fn spawn_live_panel_sync(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut last: Option<([i32; 4], bool)> = None;
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let Some(panel) = app.get_webview_window("live-panel") else {
                break;
            };
            let state = app.state::<AppState>();
            let (running, game_rect) = {
                let snap = crate::lock_unpoisoned(&state.live_overlay.snapshot);
                (snap.running, snap.game.as_ref().map(|g| g.rect))
            };
            let ready = state.live_overlay.panel_ready();
            let collapsed = state.live_overlay.panel_collapsed();
            let placement = if running && ready { game_rect } else { None };
            let key = placement.map(|rect| (rect, collapsed));
            if key == last {
                continue;
            }
            last = key;

            if let Some(rect) = placement {
                let scale = panel.scale_factor().unwrap_or(1.0);
                let (logical_w, logical_h) = if collapsed { (232.0, 48.0) } else { (360.0, 378.0) };
                let w = (logical_w * scale).round() as i32;
                let h = (logical_h * scale).round() as i32;
                let margin = (28.0 * scale).round() as i32;
                let [left, top, right, _bottom] = rect;
                let x = (right - w - margin).max(left + 4);
                let y = top + margin;
                let _ = panel.set_size(Size::Physical(PhysicalSize::new(w.max(1) as u32, h.max(1) as u32)));
                let _ = panel.set_position(Position::Physical(PhysicalPosition::new(x, y)));
                let _ = panel.show();
            } else {
                let _ = panel.hide();
            }
        }
    });
}

fn save_live_history(state: &AppState) -> bool {
    let _io_guard = LIVE_HISTORY_IO.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let recent = state
        .live_overlay
        .snapshot
        .lock()
        .map(|s| s.recent.clone())
        .unwrap_or_default();
    let path = state.paths.cache_dir.join("live_recent.json");
    if let Some(parent) = path.parent()
        && fs::create_dir_all(parent).is_err()
    {
        return false;
    }
    let Ok(bytes) = serde_json::to_vec_pretty(&recent) else {
        return false;
    };
    let tmp = path.with_extension("json.tmp");
    let written = fs::write(&tmp, bytes).is_ok()
        && fs::File::open(&tmp).is_ok_and(|file| file.sync_all().is_ok());
    if written && fs::rename(&tmp, &path).is_ok() {
        return true;
    }
    let _ = fs::remove_file(&tmp);
    false
}

fn load_live_history(app: &tauri::AppHandle) {
    let path = app.state::<AppState>().paths.cache_dir.join("live_recent.json");
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    let Ok(mut recent) = serde_json::from_str::<Vec<LivePhrase>>(&raw) else {
        return;
    };
    recent.truncate(12);
    if let Ok(mut snap) = app.state::<AppState>().live_overlay.snapshot.lock() {
        snap.recent = recent;
    }
}

fn spawn_live_history_save(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut last: Option<Vec<LivePhrase>> = None;
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let state = app.state::<AppState>();
            let recent = state
                .live_overlay
                .snapshot
                .lock()
                .map(|s| s.recent.clone())
                .unwrap_or_default();
            if last.as_ref() != Some(&recent) && save_live_history(&state) {
                last = Some(recent);
            }
        }
    });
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
            load_live_history(app.handle());
            spawn_live_history_save(app.handle().clone());
            let panel = WebviewWindowBuilder::new(
                app,
                "live-panel",
                WebviewUrl::App("live-control.html".into()),
            )
            .title("Kotodama Live")
            .inner_size(360.0, 378.0)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .closable(false)
            .focused(false)
            .focusable(false)
            .content_protected(true)
            .visible(false)
            .build();
            match panel {
                Ok(_) => spawn_live_panel_sync(app.handle().clone()),
                Err(e) => tracing::error!("Не удалось создать панель Kotodama Live: {e}"),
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
            save_live_history(&st);
            tauri::async_runtime::block_on(async {
                let mut guard = st.llama_server.lock().await;
                if let Some(mut srv) = guard.take() {
                    srv.stop().await;
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_guard_is_exclusive_until_dropped() {
        let active = Arc::new(AtomicBool::new(false));
        let first = RunGuard::try_acquire(&active).expect("first run should acquire the guard");
        assert!(RunGuard::try_acquire(&active).is_none(), "a second run must be rejected");
        drop(first);
        let second = RunGuard::try_acquire(&active).expect("guard must be reusable after drop");
        drop(second);
        assert!(!active.load(Ordering::Acquire));
    }

    #[test]
    fn task_registry_cancels_only_the_requested_task_and_cleans_up() {
        let registry = Arc::new(TaskRegistry::new());
        let first_cancel = Arc::new(AtomicBool::new(false));
        let second_cancel = Arc::new(AtomicBool::new(false));
        let first = registry.register("preview", "Preview", first_cancel.clone());
        let second = registry.register("download", "Download", second_cancel.clone());
        let first_id = first.id();
        assert_ne!(first.id(), second.id());
        assert_eq!(registry.snapshot().len(), 2);

        assert_eq!(registry.cancel(Some(first_id)), 1);
        assert!(first_cancel.load(Ordering::SeqCst));
        assert!(!second_cancel.load(Ordering::SeqCst));
        assert_eq!(registry.cancel(None), 2);
        assert!(second_cancel.load(Ordering::SeqCst));

        drop(first);
        let remaining = registry.snapshot();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, second.id());
        drop(second);
        assert!(registry.snapshot().is_empty());
    }

    #[test]
    fn poisoned_state_lock_is_recovered() {
        let mutex = Mutex::new(41);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = mutex.lock().unwrap();
            panic!("forced poison for recovery test");
        }));
        assert!(mutex.is_poisoned());
        let guard = lock_unpoisoned(&mutex);
        assert_eq!(*guard, 41);
    }
}
