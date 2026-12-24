use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use kotodama_core::{
    built_in_presets, built_in_providers, detect_hardware, BackupManager, FontFixer,
    GlossaryManager, GlossaryTerm, KotodamaPaths, LibraryScanner, LoreScanner, QueueManager, SaveSentinel,
    Settings, StandaloneExporter, TranslationProject,
};
use kotodama_engines::{detect_game, extract_entries, EngineKind};
use kotodama_llm::{build_styles_prompt, build_translation_system_prompt, AgeRating, LlmEndpoint};
use kotodama_mt::{check_opus_mt_status, opus_mt_onnx_specs, OpusMtTranslator};
use kotodama_ocr::{check_ocr_assets, LiveTranslateFn};
use kotodama_ocr::overlay::{Hotkey, DEFAULT_HOTKEYS};
use kotodama_tm::TranslationMemory;
use regex::RegexBuilder;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

use crate::pipeline::{
    apply_glossary_preserving_tags, build_refresh_preview, extract_project_only, reinject_project, resolve_llm_endpoint,
    restore_game_full, run_preview, run_translation_pipeline, studio_export_project_csv,
    studio_get_characters_and_glossary, studio_get_project_strings, studio_get_untranslated,
    studio_import_missed_strings, studio_import_project_csv, studio_save_characters_and_glossary,
    studio_save_manual_translations, studio_save_string, unload_llama_if_unused,
};
use crate::AppState;

async fn pick_folder_async(app: &AppHandle) -> Option<String> {
    let app_cl = app.clone();
    tokio::task::spawn_blocking(move || {
        app_cl.dialog().file().blocking_pick_folder().map(|p| p.to_string())
    })
    .await
    .ok()
    .flatten()
}

async fn pick_file_async(app: &AppHandle, filter_name: Option<&'static str>, exts: &'static [&'static str]) -> Option<String> {
    let app_cl = app.clone();
    tokio::task::spawn_blocking(move || {
        let mut builder = app_cl.dialog().file();
        if let Some(name) = filter_name {
            builder = builder.add_filter(name, exts);
        }
        builder.blocking_pick_file().map(|p| p.to_string())
    })
    .await
    .ok()
    .flatten()
}

/// Message dialogs block until the user answers. Keep them off Tokio worker
/// threads so the rest of the app stays responsive while the question is open.
async fn confirm_dialog_async(app: &AppHandle, title: String, message: String) -> bool {
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        app.dialog()
            .message(message)
            .title(title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::YesNo)
            .blocking_show()
    })
    .await
    .unwrap_or(false)
}

fn arg_str(args: &[Value], idx: usize) -> Option<String> {
    args.get(idx).and_then(|v| v.as_str()).map(String::from)
}

fn arg_bool(args: &[Value], idx: usize, default: bool) -> bool {
    args.get(idx).and_then(|v| v.as_bool()).unwrap_or(default)
}

fn arg_i64(args: &[Value], idx: usize, default: i64) -> i64 {
    args.get(idx).and_then(|v| v.as_i64()).unwrap_or(default)
}

fn arg_u64(args: &[Value], idx: usize, default: u64) -> u64 {
    args.get(idx)
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        })
        .unwrap_or(default)
}

fn game_task_title(prefix: &str, opts: &Value) -> String {
    opts.get("game_dir")
        .and_then(Value::as_str)
        .and_then(|path| Path::new(path).file_name())
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .map(|name| format!("{prefix}: {name}"))
        .unwrap_or_else(|| prefix.to_string())
}

/// Run a synchronous, potentially slow command implementation without
/// occupying one of Tokio's async worker threads.
///
/// Tauri uses Tokio's multi-threaded scheduler, where `block_in_place` hands
/// this worker's remaining tasks to another worker while the closure runs.
/// Single-threaded runtimes (used by some tests) do not support that, so they
/// keep the old inline behaviour.
fn run_blocking_io<T>(f: impl FnOnce() -> T) -> T {
    let on_async_worker = tokio::runtime::Handle::try_current()
        .map(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
        .unwrap_or(false)
        && tokio::task::try_id().is_some();
    if on_async_worker {
        tokio::task::block_in_place(f)
    } else {
        f()
    }
}

const RUN_BUSY_ERROR: &str =
    "Другая операция уже изменяет игру или проект. Дождитесь её завершения или остановите текущий запуск.";

/// Commands that synchronously change a translation project or game files.
/// They all share the same exclusive guard as preview/translation runs so an
/// editor save or a restore can never race the pipeline's checkpoint.
fn is_exclusive_mutation_method(method: &str) -> bool {
    matches!(
        method,
        "font_fix"
            | "font_restore"
            | "restore"
            | "import_project_csv"
            | "import_missed_strings"
            | "save_project_string"
            | "batch_replace_strings"
            | "glossary_apply_to_project"
            | "extract_project"
            | "project_glossary_add"
            | "project_glossary_replace"
            | "project_glossary_delete"
            | "project_glossary_clear"
            | "save_game_aes_key"
            | "save_manual_translations"
            | "save_characters_and_glossary"
            | "delete_translation"
            | "table_import"
            | "import_install"
            | "urm_toggle"
            | "localize_ui_images"
            | "restore_ui_images"
    )
}

fn mutation_busy_response() -> Value {
    json!({ "ok": false, "busy": true, "error": RUN_BUSY_ERROR })
}

/// Persist a Settings mutation as one transaction: if the file write fails,
/// restore the in-memory value so the UI never reports success with split state.
fn persist_settings(st: &mut Settings, path: &Path, previous: Settings) -> Result<(), String> {
    if let Err(error) = st.save(path) {
        *st = previous;
        return Err(format!("Не удалось сохранить настройки: {error}"));
    }
    Ok(())
}

fn open_in_shell(target: &str) -> Value {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;

        #[link(name = "shell32")]
        unsafe extern "system" {
            #[link_name = "ShellExecuteW"]
            fn shell_execute_w(
                hwnd: *mut core::ffi::c_void,
                operation: *const u16,
                file: *const u16,
                parameters: *const u16,
                directory: *const u16,
                show_command: i32,
            ) -> *mut core::ffi::c_void;
        }

        let target = target.trim();
        if target.is_empty() {
            return json!({ "ok": false, "error": "Пустая ссылка или путь" });
        }
        let operation: Vec<u16> = std::ffi::OsStr::new("open")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let file: Vec<u16> = std::ffi::OsStr::new(target)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let result = unsafe {
            shell_execute_w(
                std::ptr::null_mut(),
                operation.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                5, // SW_SHOWNORMAL
            )
        } as isize;
        if result > 32 {
            json!({ "ok": true })
        } else {
            json!({ "ok": false, "error": format!("Windows не смог открыть ссылку или путь (код {result})") })
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = target;
        json!({ "ok": false, "error": "Unsupported OS" })
    }
}

const DANGEROUS_EXTENSIONS: &[&str] = &[
    "exe", "dll", "bat", "cmd", "ps1", "psm1", "psd1", "scr", "com", "msi", "msp", "cpl",
    "hta", "vbs", "vbe", "js", "jse", "wsf", "wsh", "lnk", "pif", "sys", "ocx", "drv", "reg",
    "scf", "inf", "url", "application", "appref-ms", "jnlp", "jar",
    "msc", "chm", "docm", "xlsm", "pptm", "xll", "wll", "settingcontent-ms", "search-ms",
    // Engine-executed scripts and code-bearing packages. A localization patch can
    // inject game code through these even when it contains no PE executable.
    "rpy", "rpyc", "rpym", "rpymc", "py", "pyc", "pyo", "pyw", "gd", "gdc", "pck", "pak",
    "uasset", "umap", "uexp", "ucas", "utoc", "lua", "luac", "sh", "bash", "rpa",
];

fn is_dangerous_extension(extension: &str) -> bool {
    DANGEROUS_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
}

/// Extension after Windows' trailing-dot/space normalization.
fn entry_extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .trim_end_matches([' ', '.'])
        .to_ascii_lowercase()
}

/// Executable/script filename regardless of headers. Used to refuse handing
/// arbitrary files to ShellExecute.
fn has_dangerous_extension(path: &Path) -> bool {
    is_dangerous_extension(&entry_extension(path))
}

fn executable_magic(head: &[u8]) -> bool {
    head.starts_with(b"MZ") || head.starts_with(b"\x7fELF") || head.starts_with(b"#!")
}

fn read_magic(path: &Path) -> Vec<u8> {
    let mut head = [0u8; 8];
    match fs::File::open(path).and_then(|mut file| file.read(&mut head)) {
        Ok(n) => head[..n].to_vec(),
        Err(_) => Vec::new(),
    }
}

fn validated_http_url(target: &str) -> Result<String, String> {
    let raw = target.trim();
    let parsed = reqwest::Url::parse(raw).map_err(|_| "Некорректная ссылка".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("Разрешено открывать только http/https-ссылки без логина и пароля".into());
    }
    Ok(parsed.to_string())
}

fn open_url_in_shell(target: &str) -> Value {
    match validated_http_url(target) {
        Ok(url) => open_in_shell(&url),
        Err(error) => json!({ "ok": false, "error": error }),
    }
}

fn validate_open_file_target(target: &str) -> Result<(), String> {
    let raw = target.trim();
    if raw.is_empty() {
        return Err("Пустой путь".into());
    }
    let path = Path::new(raw);
    let meta = fs::metadata(path).map_err(|_| "Файл или папка не найдены".to_string())?;
    if meta.is_file() && (has_dangerous_extension(path) || executable_magic(&read_magic(path))) {
        return Err("Исполняемые файлы и скрипты нельзя открывать этой командой".into());
    }
    if !meta.is_file() && !meta.is_dir() {
        return Err("Поддерживаются только обычные файлы и папки".into());
    }
    Ok(())
}

fn open_file_in_shell(target: &str) -> Value {
    if let Err(error) = validate_open_file_target(target) {
        return json!({ "ok": false, "error": error });
    }
    open_in_shell(target.trim())
}

fn open_folder_in_shell(target: &str) -> Value {
    let raw = target.trim();
    match fs::metadata(raw) {
        Ok(meta) if meta.is_dir() => open_in_shell(raw),
        _ => json!({ "ok": false, "error": "Папка не найдена" }),
    }
}

fn emit_event(app: &AppHandle, payload: Value) {
    let _ = app.emit("backend-event", payload);
}

const KNOWN_IPC_METHODS: &[&str] = &[
    "apply_scanned_lore",
    "backup_saves",
    "batch_replace_preview",
    "batch_replace_strings",
    "bug_report",
    "cancel_task",
    "clear_memory",
    "close_action",
    "coverage_check",
    "coverage_last",
    "delete_model",
    "delete_translation",
    "desktop_shortcut",
    "detect",
    "download_local",
    "download_machine",
    "export_defaults",
    "export_package",
    "export_project_csv",
    "export_standalone_patch",
    "extract_project",
    "font_fix",
    "font_restore",
    "font_status",
    "game_cover",
    "generate_ai_variations",
    "get_age_rating",
    "get_available_projects",
    "get_characters_and_glossary",
    "get_game_aes_key",
    "get_project_strings",
    "get_stream_entries",
    "get_untranslated",
    "glossary_add",
    "glossary_apply_to_project",
    "glossary_clear",
    "glossary_delete",
    "glossary_edit",
    "glossary_export",
    "glossary_import",
    "glossary_list",
    "hardware",
    "import_check",
    "import_install",
    "import_local_model",
    "import_missed_strings",
    "import_open",
    "import_project_csv",
    "init",
    "library",
    "library_add",
    "library_add_folder",
    "library_cached",
    "library_cover",
    "library_folders",
    "library_forget",
    "library_hide",
    "library_remove_folder",
    "library_status",
    "library_unhide",
    "list_models",
    "localize_ui_images",
    "models_disk_delete",
    "models_disk_list",
    "models_overview",
    "open_data_folder",
    "open_download_log",
    "open_file",
    "open_folder",
    "open_url",
    "overlay_autostart",
    "overlay_cmd",
    "overlay_hotkeys_set",
    "overlay_install_ocr",
    "overlay_panel_collapse",
    "overlay_panel_open_settings",
    "overlay_panel_ready",
    "overlay_restart",
    "overlay_settings",
    "overlay_start",
    "overlay_status",
    "overlay_stop",
    "pick_export_dir",
    "pick_file",
    "pick_folder",
    "play_game",
    "preview",
    "progress_check",
    "project_glossary_add",
    "project_glossary_clear",
    "project_glossary_delete",
    "project_glossary_list",
    "project_glossary_replace",
    "project_progress",
    "queue_add",
    "queue_clear",
    "queue_get",
    "queue_remove",
    "queue_run",
    "queue_set_shutdown",
    "queue_update_status",
    "refresh_preview",
    "resources_verify",
    "restore",
    "restore_ui_images",
    "reveal",
    "run_start",
    "save_characters_and_glossary",
    "save_game_aes_key",
    "save_manual_translations",
    "save_project_string",
    "save_settings",
    "scan_lore",
    "scan_ui_images",
    "set_age_rating",
    "set_api_key",
    "set_styles",
    "start",
    "system_shutdown",
    "table_export",
    "table_import",
    "tasks_get",
    "test_cloud",
    "tm_clear_namespace",
    "tm_delete",
    "tm_search",
    "tm_stats",
    "tm_update",
    "translation_report",
    "update_check",
    "update_install",
    "urm_status",
    "urm_toggle",
];

#[tauri::command]
pub async fn api_dispatch(
    app: AppHandle,
    state: State<'_, AppState>,
    method: String,
    args: Vec<Value>,
) -> Result<Value, String> {
    if !KNOWN_IPC_METHODS.contains(&method.as_str()) {
        return Ok(json!({ "ok": false, "error": format!("Неизвестный метод API: {method}") }));
    }
    // Async pipeline commands take this guard inside their own arm and move it
    // into the spawned task. All synchronous writers are serialized right here.
    let mut mutation_guard = if is_exclusive_mutation_method(&method) {
        let Some(guard) = state.try_begin_run() else {
            return Ok(mutation_busy_response());
        };
        Some(guard)
    } else {
        None
    };

    let out = match method.as_str() {
        "init" => handle_init(&state),
        "close_action" => match arg_str(&args, 0).unwrap_or_default().as_str() {
            "tray" => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
                json!({ "ok": true })
            }
            "exit" => {
                // Graceful Tauri exit: WindowEvent::CloseRequested's tray gate is bypassed.
                app.exit(0);
                json!({ "ok": true })
            }
            _ => json!({ "ok": false, "error": "Неизвестное действие закрытия окна" }),
        },
        "hardware" => serde_json::to_value(run_blocking_io(detect_hardware))
            .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
        "detect" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let mut res = run_blocking_io(|| {
                let mut res = detect_game(Path::new(&path));
                if res.ok {
                    let mut st = crate::lock_unpoisoned(&state.settings);
                    let previous = st.clone();
                    st.game_dir = res.path.clone();
                    if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                        res.ok = false;
                        res.error = Some(error);
                    }
                }
                res
            });
            serde_json::to_value(&mut res)
                .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() }))
        }
        "update_check" => crate::updater::check_update().await,
        "update_install" => crate::updater::install_update(&app).await,
        "resources_verify" => {
            crate::updater::verify_resources(&state.paths.resources_dir).await
        }
        "save_settings" => run_blocking_io(|| {
            handle_save_settings(&state, args.first().cloned().unwrap_or(Value::Null))
        }),
        "set_styles" => {
            let list = args
                .first()
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let mut guard = crate::lock_unpoisoned(&state.active_styles);
            *guard = list;
            let rating = state.age_rating();
            let prompt_preview = build_styles_prompt(&guard, rating);
            json!({ "ok": true, "styles": *guard, "prompt_preview": prompt_preview })
        }
        "get_age_rating" => Value::String(state.age_rating().as_str().to_string()),
        "set_age_rating" => {
            let raw = arg_str(&args, 0).unwrap_or_else(|| "18+".into());
            let parsed = AgeRating::from_str_lossy(&raw);
            let mut st = crate::lock_unpoisoned(&state.settings);
            let previous = st.clone();
            st.age_rating = parsed.as_str().to_string();
            if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                return Ok(json!({ "ok": false, "error": error }));
            }
            json!({ "ok": true, "rating": parsed.as_str() })
        }
        "set_api_key" => run_blocking_io(|| handle_set_api_key(&state, &args)),
        "test_cloud" => handle_test_cloud(&state, &args).await,
        "list_models" => handle_list_models(&state, &args).await,
        "download_local" => {
            let _task = crate::begin_task(
                "download",
                "Загрузка локальной модели",
                state.download_cancel_flag.clone(),
            );
            run_blocking_io(|| handle_download_local(app.clone(), &state, &args))
        }
        "download_machine" => {
            let _task = crate::begin_task(
                "download",
                "Загрузка модели машинного перевода",
                state.download_cancel_flag.clone(),
            );
            run_blocking_io(|| handle_download_machine(app.clone(), &state))
        }
        "cancel_task" => {
            let task_id = args.first().and_then(Value::as_u64);
            let cancels_pipeline = match task_id {
                None => true,
                Some(id) => crate::task_registry().snapshot().into_iter().any(|task| {
                    task.id == id && matches!(task.kind.as_str(), "translation" | "preview" | "queue")
                }),
            };
            let cancelled = crate::task_registry().cancel(task_id);
            if task_id.is_none() {
                state.cancel_flag.store(true, Ordering::SeqCst);
                state.download_cancel_flag.store(true, Ordering::SeqCst);
            }
            if cancels_pipeline {
                unload_llama_if_unused(&state).await;
            }
            json!({ "ok": true, "cancelled": cancelled, "task_id": task_id })
        }
        "tasks_get" => json!({ "ok": true, "tasks": crate::task_registry().snapshot() }),
        "pick_folder" | "pick_export_dir" => {
            match pick_folder_async(&app).await {
                Some(p) => Value::String(p),
                None => Value::Null,
            }
        }
        "pick_file" => {
            let kind = arg_str(&args, 0).unwrap_or_default();
            let picked = match kind.as_str() {
                "font" => pick_file_async(&app, Some("Fonts"), &["ttf", "otf", "ttc"]).await,
                "gguf" => pick_file_async(&app, Some("GGUF Models"), &["gguf"]).await,
                _ => pick_file_async(&app, None, &[]).await,
            };
            match picked {
                Some(p) => Value::String(p),
                None => Value::Null,
            }
        }
        "open_data_folder" => open_in_shell(&state.paths.data_dir.display().to_string()),
        "open_folder" => {
            let target = arg_str(&args, 0).unwrap_or_else(|| state.paths.data_dir.display().to_string());
            open_folder_in_shell(&target)
        }
        "open_file" => open_file_in_shell(&arg_str(&args, 0).unwrap_or_default()),
        "open_url" => open_url_in_shell(&arg_str(&args, 0).unwrap_or_default()),
        "open_download_log" => open_in_shell(&state.paths.logs_dir.join("kotodama.log").display().to_string()),
        "reveal" => {
            let target = arg_str(&args, 0).unwrap_or_default();
            let _ = Command::new("explorer").args(["/select,", &target]).spawn();
            json!({ "ok": true })
        }
        "play_game" => handle_play_game(&args),
        "overlay_status" => {
            let ocr = check_ocr_assets(&state.paths.resources_dir);
            let st = crate::lock_unpoisoned(&state.settings).clone();
            let snap = crate::lock_unpoisoned(&state.live_overlay.snapshot).clone();
            json!({
                "windows": snap.windows,
                "running": snap.running,
                "paused": snap.paused,
                "count": snap.count,
                "capture": snap.capture,
                "capture_excluded": snap.capture_excluded,
                "verify_ru": snap.verify_ru,
                "game": snap.game,
                "last_game": snap.last_game,
                "busy_hotkeys": snap.busy_hotkeys,
                "panel_collapsed": state.live_overlay.panel_collapsed(),
                "speed": snap.speed,
                "recent": snap.recent,
                "last_error": snap.last_error,
                "ocr": {
                    "ok": snap.ocr_ok || ocr.models_present,
                    "name": snap.ocr_name,
                    "code": snap.ocr_code,
                },
                "ocr_ready": ocr.ocr_ready,
                "models_present": ocr.models_present,
                "autostart": st.live_autostart,
                "settings": st.frontend_json(),
            })
        }
        "overlay_start" | "overlay_restart" => handle_overlay_start(&state).await,
        "overlay_stop" => {
            state.live_overlay.stop();
            unload_llama_if_unused(&state).await;
            json!({ "ok": true })
        }
        "overlay_cmd" => {
            let cmd = arg_str(&args, 0).unwrap_or_default();
            if cmd.starts_with("mark?list=") {
                let mut st = crate::lock_unpoisoned(&state.settings);
                let previous = st.clone();
                if let Some(exe) = state
                    .live_overlay
                    .snapshot
                    .lock()
                    .ok()
                    .and_then(|s| s.game.as_ref().or(s.last_game.as_ref()).map(|g| g.exe.clone()))
                    && !exe.is_empty()
                {
                    if cmd.contains("never") && !st.live_never.contains(&exe) {
                        st.live_never.push(exe);
                    } else if cmd.contains("always") && !st.live_always.contains(&exe) {
                        st.live_always.push(exe);
                    }
                    if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                        return Ok(json!({ "ok": false, "error": error }));
                    }
                    json!({ "ok": true })
                } else {
                    json!({ "ok": false, "error": "Активное окно игры ещё не определено" })
                }
            } else {
                match state.live_overlay.command(&cmd) {
                    Ok(_) => json!({ "ok": true }),
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
        }
        "overlay_settings" => {
            let patch = args.first().cloned().unwrap_or(Value::Null);
            let res = run_blocking_io(|| handle_save_settings(&state, patch));
            let st = crate::lock_unpoisoned(&state.settings);
            state
                .live_overlay
                .update_visual_prefs(st.live_opacity, st.live_font_scale);
            res
        }
        "overlay_hotkeys_set" => {
            let patch = args.first().cloned().unwrap_or(Value::Null);
            match set_overlay_hotkeys(&state, &patch) {
                Ok(mut out) => {
                    let running = state
                        .live_overlay
                        .snapshot
                        .lock()
                        .map(|s| s.running)
                        .unwrap_or(false);
                    out["restarted"] = json!(false);
                    if running {
                        let restarted = handle_overlay_start(&state).await;
                        if restarted.get("ok").and_then(Value::as_bool) == Some(true) {
                            out["restarted"] = json!(true);
                        } else {
                            out["ok"] = json!(false);
                            out["error"] = json!(format!(
                                "Клавиши сохранены, но живой перевод не перезапустился: {}",
                                restarted.get("error").and_then(Value::as_str).unwrap_or("неизвестная ошибка")
                            ));
                        }
                    }
                    out
                }
                Err(err) => json!({ "ok": false, "error": err }),
            }
        }
        "overlay_autostart" => {
            let enabled = arg_bool(&args, 0, false);
            let mut st = crate::lock_unpoisoned(&state.settings);
            let previous = st.clone();
            st.live_autostart = enabled;
            if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                return Ok(json!({ "ok": false, "error": error }));
            }
            json!({ "ok": true })
        }
        "overlay_panel_ready" => {
            state.live_overlay.set_panel_ready();
            json!({ "ok": true })
        }
        "overlay_panel_collapse" => {
            let collapsed = arg_bool(&args, 0, false);
            state.live_overlay.set_panel_collapsed(collapsed);
            json!({ "ok": true, "collapsed": collapsed })
        }
        "overlay_panel_open_settings" => {
            crate::show_main_window(&app);
            emit_event(&app, json!({ "type": "live_settings" }));
            json!({ "ok": true })
        }
        "models_overview" => run_blocking_io(|| handle_models_overview(&state)),
        "models_disk_list" => run_blocking_io(|| handle_models_disk_list(&state)),
        "models_disk_delete" | "delete_model" => {
            run_blocking_io(|| handle_models_disk_delete(&state, &args))
        }
        "library_folders" => {
            let st = crate::lock_unpoisoned(&state.settings);
            json!(st.library_folders)
        }
        "library_add_folder" => {
            if let Some(s) = pick_folder_async(&app).await {
                let mut st = crate::lock_unpoisoned(&state.settings);
                if !st.library_folders.contains(&s) {
                    let previous = st.clone();
                    st.library_folders.push(s);
                    if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                        return Ok(json!({ "ok": false, "error": error }));
                    }
                }
                json!({ "ok": true })
            } else {
                json!({ "ok": false })
            }
        }
        "library_remove_folder" => {
            let target = arg_str(&args, 0).unwrap_or_default();
            let mut st = crate::lock_unpoisoned(&state.settings);
            let previous = st.clone();
            st.library_folders.retain(|x| x != &target);
            if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                return Ok(json!({ "ok": false, "error": error }));
            }
            json!({ "ok": true })
        }
        "library_cached" => {
            let cache_path = state.paths.cache_dir.join("library.json");
            if let Some(cached) = run_blocking_io(|| fs::read_to_string(&cache_path))
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            {
                json!({
                    "ok": true,
                    "games": cached.get("games").cloned().unwrap_or_else(|| json!([])),
                    "scanned_at": cached.get("scanned_at").cloned().unwrap_or_else(|| json!(0)),
                    "scanning": true
                })
            } else {
                json!({ "ok": false, "games": [], "scanned_at": 0, "scanning": true })
            }
        }
        "library" => {
            let st = crate::lock_unpoisoned(&state.settings).clone();
            let pdir = state.paths.projects_dir.clone();
            let games = tokio::task::spawn_blocking(move || {
                LibraryScanner::scan_with_projects(&st, Some(&pdir))
            })
            .await
            .unwrap_or_default();
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let cache_path = state.paths.cache_dir.join("library.json");
            if let Some(parent) = cache_path.parent() {
                let _ = run_blocking_io(|| fs::create_dir_all(parent));
            }
            if let Ok(encoded) = serde_json::to_string(&json!({ "scanned_at": now, "games": &games })) {
                let _ = run_blocking_io(|| fs::write(&cache_path, encoded));
            }
            json!({ "ok": true, "games": games, "scanned_at": now, "scanning": false })
        }
        "library_add" => {
            let mut raw_path = arg_str(&args, 0).unwrap_or_default();
            if raw_path.trim().is_empty()
                && let Some(folder) = pick_folder_async(&app).await
            {
                raw_path = folder;
            }
            if raw_path.trim().is_empty() {
                json!({ "ok": false })
            } else {
                match run_blocking_io(|| LibraryScanner::inspect_folder(Path::new(&raw_path), true)) {
                    None => json!({ "ok": false, "error": "В выбранной папке не найдены файлы игры или .exe." }),
                    Some(insp) => {
                        let mut st = crate::lock_unpoisoned(&state.settings);
                        if !st.library_manual.contains(&insp.path) {
                            let previous = st.clone();
                            st.library_manual.push(insp.path.clone());
                            if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                                return Ok(json!({ "ok": false, "error": error }));
                            }
                        }
                        json!({
                            "ok": true,
                            "game": {
                                "title": insp.title,
                                "name": insp.name,
                                "path": insp.path,
                                "engine": insp.engine,
                                "engine_title": insp.engine_title,
                                "supported": insp.supported,
                                "russified": insp.russified,
                                "hidden": false,
                                "can_export": insp.can_export,
                                "sources": ["manual"]
                            }
                        })
                    }
                }
            }
        }
        "library_hide" => {
            let p = arg_str(&args, 0).unwrap_or_default();
            let mut st = crate::lock_unpoisoned(&state.settings);
            if !st.library_hidden.contains(&p) {
                let previous = st.clone();
                st.library_hidden.push(p);
                if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                    return Ok(json!({ "ok": false, "error": error }));
                }
            }
            json!({ "ok": true })
        }
        "library_unhide" => {
            let p = arg_str(&args, 0).unwrap_or_default().to_lowercase();
            let mut st = crate::lock_unpoisoned(&state.settings);
            let previous = st.clone();
            st.library_hidden.retain(|x| x.to_lowercase() != p);
            if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                return Ok(json!({ "ok": false, "error": error }));
            }
            json!({ "ok": true })
        }
        "library_forget" => {
            let p = arg_str(&args, 0).unwrap_or_default().to_lowercase();
            let mut st = crate::lock_unpoisoned(&state.settings);
            let previous = st.clone();
            st.library_manual.retain(|x| x.to_lowercase() != p);
            st.library_hidden.retain(|x| x.to_lowercase() != p);
            if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                return Ok(json!({ "ok": false, "error": error }));
            }
            json!({ "ok": true })
        }
        "glossary_list" => {
            let terms = run_blocking_io(|| GlossaryManager::load(&state.paths.glossary_path()));
            json!({ "ok": true, "terms": terms })
        }
        "glossary_add" => {
            let src = arg_str(&args, 0).unwrap_or_default();
            let tgt = arg_str(&args, 1).unwrap_or_default();
            let cat = arg_str(&args, 2).unwrap_or_default();
            match run_blocking_io(|| GlossaryManager::add(&state.paths.glossary_path(), &src, &tgt, &cat)) {
                Ok(Some(term)) => {
                    let terms =
                        run_blocking_io(|| GlossaryManager::load(&state.paths.glossary_path()));
                    let id = term.id;
                    let total = terms.len();
                    json!({ "ok": true, "terms": terms, "term": term, "id": id, "total": total })
                }
                Ok(None) => json!({ "ok": false, "error": "Пустой термин или перевод" }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "glossary_edit" => {
            let id = arg_u64(&args, 0, 0);
            let src = arg_str(&args, 1).unwrap_or_default();
            let tgt = arg_str(&args, 2).unwrap_or_default();
            let cat = arg_str(&args, 3).unwrap_or_default();
            match run_blocking_io(|| {
                GlossaryManager::edit(&state.paths.glossary_path(), id, &src, &tgt, &cat)
            }) {
                Ok(true) => json!({ "ok": true, "terms": run_blocking_io(|| GlossaryManager::load(&state.paths.glossary_path())) }),
                Ok(false) => json!({ "ok": false, "error": format!("Термин с ID {id} не найден") }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "glossary_delete" => {
            let id = arg_u64(&args, 0, 0);
            let before =
                run_blocking_io(|| GlossaryManager::load(&state.paths.glossary_path())).len();
            match run_blocking_io(|| GlossaryManager::delete(&state.paths.glossary_path(), id)) {
                Ok(terms) if terms.len() < before => json!({ "ok": true, "terms": terms }),
                Ok(_) => json!({ "ok": false, "error": format!("Термин с ID {id} не найден") }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "glossary_clear" => match run_blocking_io(|| GlossaryManager::clear(&state.paths.glossary_path())) {
            Ok(_) => json!({ "ok": true, "terms": [] }),
            Err(e) => json!({ "ok": false, "error": e.to_string() }),
        },
        "glossary_import" => {
            let content = arg_str(&args, 0).unwrap_or_default();
            let fmt = arg_str(&args, 1).unwrap_or_else(|| "csv".into());
            match run_blocking_io(|| {
                GlossaryManager::import_content(&state.paths.glossary_path(), &content, &fmt)
            }) {
                Ok((added, terms)) => json!({ "ok": true, "added": added, "total": terms.len(), "terms": terms }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "glossary_export" => {
            let fmt = arg_str(&args, 0).unwrap_or_else(|| "csv".into());
            match run_blocking_io(|| GlossaryManager::export_content(&state.paths.glossary_path(), &fmt)) {
                Ok(content) => json!({ "ok": true, "content": content }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "queue_get" => {
            match run_blocking_io(|| QueueManager::load(&state.paths.queue_path())) {
                Ok(q) => json!({
                    "ok": true,
                    "queue": q,
                    "running": state.queue_running.load(Ordering::SeqCst)
                }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "queue_run" => {
            let Some(run_guard) = state.try_begin_run() else {
                return Ok(mutation_busy_response());
            };
            if state
                .queue_running
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Ok(json!({
                    "ok": false,
                    "busy": true,
                    "error": "Очередь уже выполняется."
                }));
            }
            state.cancel_flag.store(false, Ordering::SeqCst);
            let task = crate::begin_task("queue", "Очередь перевода", state.cancel_flag.clone());
            let app_clone = app.clone();
            tauri::async_runtime::spawn(async move {
                let _run_guard = run_guard;
                let _task = task;
                crate::queue_runner::run_queue(app_clone).await;
            });
            json!({ "ok": true })
        }
        "queue_add" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let mode = arg_str(&args, 1);
            let opts = args.get(2).cloned();
            match run_blocking_io(|| QueueManager::add(&state.paths.queue_path(), &path, mode.as_deref(), opts)) {
                Ok((added, q)) => json!({
                    "ok": true,
                    "message": if added { "Игра добавлена в очередь" } else { "Игра уже в очереди" },
                    "queue": q
                }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "queue_update_status" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let status = arg_str(&args, 1).unwrap_or_else(|| "pending".into());
            let err = arg_str(&args, 2).unwrap_or_default();
            match run_blocking_io(|| QueueManager::update_status(&state.paths.queue_path(), &path, &status, &err)) {
                Ok(q) => json!({ "ok": true, "queue": q }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "queue_remove" => {
            if state.queue_running.load(Ordering::SeqCst) {
                return Ok(json!({
                    "ok": false,
                    "busy": true,
                    "error": "Очередь выполняется — дождитесь завершения."
                }));
            }
            let path = arg_str(&args, 0).unwrap_or_default();
            match run_blocking_io(|| QueueManager::remove(&state.paths.queue_path(), &path)) {
                Ok(q) => json!({ "ok": true, "queue": q }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "queue_clear" => {
            if state.queue_running.load(Ordering::SeqCst) {
                return Ok(json!({
                    "ok": false,
                    "busy": true,
                    "error": "Очередь выполняется — дождитесь завершения."
                }));
            }
            match run_blocking_io(|| QueueManager::clear(&state.paths.queue_path())) {
                Ok(q) => json!({ "ok": true, "queue": q }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "queue_set_shutdown" => {
            let enabled = arg_bool(&args, 0, false);
            match run_blocking_io(|| QueueManager::set_shutdown(&state.paths.queue_path(), enabled)) {
                Ok(q) => json!({ "ok": true, "queue": q }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "backup_saves" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            match run_blocking_io(|| SaveSentinel::backup_saves(Path::new(&path))) {
                Ok((count, zip_path)) => json!({
                    "ok": true,
                    "count": count,
                    "path": zip_path.map(|p| p.display().to_string()),
                }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "scan_lore" => run_blocking_io(|| {
            let path = arg_str(&args, 0).unwrap_or_default();
            let det = detect_game(Path::new(&path));
            let extracted = if det.ok {
                extract_entries(Path::new(&det.path), det.engine_id).unwrap_or_default()
            } else {
                Vec::new()
            };
            let pairs: Vec<(&str, &str)> = extracted
                .iter()
                .map(|e| (e.speaker.as_deref().unwrap_or(""), e.source.as_str()))
                .collect();
            let terms = LoreScanner::scan_texts(&pairs);
            json!({ "ok": true, "terms": terms, "total": terms.len() })
        }),
        "font_fix" => run_blocking_io(|| {
            let path = arg_str(&args, 0).unwrap_or_default();
            let det = detect_game(Path::new(&path));
            let project_path = if det.ok { det.path } else { path.clone() };
            let project_dir = TranslationProject::find_project_dir(&state.paths.projects_dir, &project_path)
                .unwrap_or_else(|| {
                    TranslationProject::project_dir(&state.paths.projects_dir, Path::new(&project_path))
                });
            match FontFixer::fix_with_project(
                Path::new(&path),
                &state.paths.resources_dir,
                Some(&project_dir),
            ) {
                Ok(outcome) => json!({
                    "ok": true,
                    "applied": outcome.applied,
                    "backed_up": !outcome.modified_files.is_empty() || !outcome.added_files.is_empty(),
                    "message": "Кириллический шрифт PT Sans успешно внедрён!"
                }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }),
        "font_restore" => run_blocking_io(|| {
            let path = arg_str(&args, 0).unwrap_or_default();
            let det = detect_game(Path::new(&path));
            let project_path = if det.ok { det.path } else { path.clone() };
            let project_dir = TranslationProject::find_project_dir(&state.paths.projects_dir, &project_path)
                .unwrap_or_else(|| {
                    TranslationProject::project_dir(&state.paths.projects_dir, Path::new(&project_path))
                });
            match FontFixer::restore_with_project(Path::new(&path), &project_dir) {
                Ok(restored) => json!({
                    "ok": true,
                    "restored": restored,
                    "message": "Оригинальные настройки шрифтов восстановлены."
                }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }),
        "font_status" => run_blocking_io(|| {
            let path = arg_str(&args, 0).unwrap_or_default();
            let p = Path::new(&path);
            let mut found: Vec<String> = Vec::new();
            if p.join("BepInEx").join("Translation").join("ru").join("Fonts").join("PT_Sans.ttf").is_file() {
                found.push("Unity / BepInEx".into());
            }
            if p.join("game").join("zz_kotodama_font.rpy").is_file() {
                found.push("Ren'Py".into());
            }
            for fonts_sub in [p.join("fonts"), p.join("www").join("fonts")] {
                let css = fonts_sub.join("gamefont.css");
                if fonts_sub.join("PT_Sans.ttf").is_file()
                    && fs::read_to_string(&css).map(|t| t.contains("PT_Sans.ttf")).unwrap_or(false)
                {
                    found.push("RPG Maker".into());
                    break;
                }
            }
            if fs::read_to_string(p.join("override.cfg")).map(|t| t.contains("PT_Sans.ttf")).unwrap_or(false) {
                found.push("Godot".into());
            }
            if p.join("PT_Sans.ttf").is_file() {
                found.push("PT_Sans.ttf в корне игры".into());
            }
            json!({
                "ok": !path.is_empty() && p.is_dir(),
                "installed": !found.is_empty(),
                "applied": found,
            })
        }),
        "preview" => {
            let opts = args.first().cloned().unwrap_or(Value::Null);
            let Some(run_guard) = state.try_begin_run() else {
                return Ok(mutation_busy_response());
            };
            if let Err(error) = validate_pipeline_cloud_binding(&state, &opts) {
                return Ok(json!({ "ok": false, "error": error }));
            }
            state.cancel_flag.store(false, Ordering::SeqCst);
            let task = crate::begin_task(
                "preview",
                game_task_title("Пробный перевод", &opts),
                state.cancel_flag.clone(),
            );
            let app_clone = app.clone();
            let temp_state = state.clone_for_task();
            tauri::async_runtime::spawn(async move {
                let _run_guard = run_guard;
                let _task = task;
                if let Err(e) = run_preview(app_clone.clone(), &temp_state, opts).await {
                    unload_llama_if_unused(&temp_state).await;
                    emit_event(&app_clone, json!({ "type": "preview_done", "ok": false, "error": e.to_string() }));
                }
            });
            json!({ "ok": true })
        }
        "start" => {
            let opts = args.first().cloned().unwrap_or(Value::Null);
            let Some(run_guard) = state.try_begin_run() else {
                return Ok(mutation_busy_response());
            };
            if let Err(error) = validate_pipeline_cloud_binding(&state, &opts) {
                return Ok(json!({ "ok": false, "error": error }));
            }
            state.cancel_flag.store(false, Ordering::SeqCst);
            let task = crate::begin_task(
                "translation",
                game_task_title("Перевод", &opts),
                state.cancel_flag.clone(),
            );
            let app_clone = app.clone();
            let temp_state = state.clone_for_task();
            tauri::async_runtime::spawn(async move {
                let _run_guard = run_guard;
                let _task = task;
                if let Err(error) = run_translation_pipeline(app_clone, &temp_state, opts).await {
                    tracing::warn!("Translation run failed: {error}");
                }
            });
            json!({ "ok": true })
        }
        "refresh_preview" => {
            let opts = args.first().cloned().unwrap_or(Value::Null);
            run_blocking_io(|| build_refresh_preview(&state, &opts))
        }
        "restore" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            match run_blocking_io(|| restore_game_full(&state, &path)) {
                Ok(val) => val,
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "get_available_projects" => {
            let list: Vec<Value> = run_blocking_io(|| {
                TranslationProject::list_projects(&state.paths.projects_dir)
            })
                .into_iter()
                .map(|(dir, gdir, gname, eng, cnt)| {
                    json!({
                        "folder": dir.file_name().unwrap_or_default().to_string_lossy(),
                        "game_dir": gdir,
                        "name": gname,
                        "engine": eng,
                        "count": cnt,
                    })
                })
                .collect();
            json!({ "ok": true, "projects": list })
        }
        "get_project_strings" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            run_blocking_io(|| studio_get_project_strings(&state, &path))
        }
        "export_project_csv" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            run_blocking_io(|| studio_export_project_csv(&state, &path))
        }
        "import_project_csv" => {
            let project_path = arg_str(&args, 0).unwrap_or_default();
            let mut csv_path = arg_str(&args, 1).unwrap_or_default();
            if csv_path.trim().is_empty() {
                csv_path = pick_file_async(&app, Some("CSV таблица"), &["csv"]).await.unwrap_or_default();
            }
            run_blocking_io(|| studio_import_project_csv(&state, &project_path, &csv_path))
        }
        "import_missed_strings" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            run_blocking_io(|| studio_import_missed_strings(&state, &path))
        }
        "save_project_string" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let raw_id = arg_str(&args, 1).unwrap_or_default();
            let tr = arg_str(&args, 2).unwrap_or_default();
            run_blocking_io(|| studio_save_string(&state, &path, &raw_id, &tr))
        }
        "generate_ai_variations" => {
            let src = arg_str(&args, 0).unwrap_or_default();
            let cur = arg_str(&args, 1).unwrap_or_default();
            let spk = arg_str(&args, 2).unwrap_or_default();
            let st = crate::lock_unpoisoned(&state.settings).clone();
            if st.mode == "machine" {
                match run_blocking_io(|| {
                    OpusMtTranslator::load(&state.paths.models_dir, &state.paths.resources_dir)
                        .and_then(|mut mt| mt.translate_line(&src))
                }) {
                    Ok(tr) => json!({ "ok": true, "playful": tr.clone(), "literary": tr, "live": false }),
                    Err(e) => json!({ "ok": false, "error": format!("В машинном режиме AI-варианты недоступны: {e}") }),
                }
            } else {
                let opts = json!({ "mode": st.mode });
                if st.mode == "cloud" {
                    if let Err(error) = validate_cloud_endpoint_url(&st.cloud_base_url) {
                        return Ok(json!({ "ok": false, "error": error }));
                    }
                    if let Err(error) =
                        validate_saved_key_binding(&st, &st.cloud_provider, &st.cloud_base_url, "")
                    {
                        return Ok(json!({ "ok": false, "error": error }));
                    }
                }
                let out_var = match resolve_llm_endpoint(&state, &opts).await {
                    Ok(ep) => {
                        let styles = crate::lock_unpoisoned(&state.active_styles).clone();
                        let sys = build_translation_system_prompt(&styles, state.age_rating(), &[]);
                        let user_p = format!(
                            "Give 2 distinct Russian localization variants for game line (Speaker: {spk}, Current: {cur}):\n{src}\n\
                             Variant 1: conversational, playful/expressive Russian.\n\
                             Variant 2: natural literary Russian.\n\
                             Return STRICT JSON array of 2 strings."
                        );
                        match state.llm_client.chat(&ep, &sys, &user_p, 512).await {
                            Ok(raw) => {
                                let trimmed = raw.trim();
                                let slice = if let (Some(s), Some(e)) = (trimmed.find('['), trimmed.rfind(']'))
                                    && e > s
                                {
                                    &trimmed[s..=e]
                                } else {
                                    trimmed
                                };
                                let parsed: Vec<String> = serde_json::from_str::<Vec<String>>(slice)
                                    .unwrap_or_else(|_| {
                                        trimmed
                                            .lines()
                                            .map(|l| l.trim().trim_start_matches(['-', '*', '1', '2', '.', ' ']).trim().to_string())
                                            .filter(|l| !l.is_empty())
                                            .collect()
                                    });
                                let v1 = parsed.first().cloned().unwrap_or_else(|| raw.clone());
                                let v2 = parsed.get(1).cloned().unwrap_or_else(|| v1.clone());
                                json!({ "ok": true, "playful": v1, "literary": v2, "live": true })
                            }
                            Err(e) => json!({ "ok": false, "error": e.to_string() }),
                        }
                    }
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                };
                unload_llama_if_unused(&state).await;
                out_var
            }
        }
        "urm_status" => run_blocking_io(|| {
            let path = arg_str(&args, 0).unwrap_or_default();
            let det = detect_game(Path::new(&path));
            let supported = det.ok && det.engine_id == EngineKind::RenPy;
            let installed = supported && Path::new(&det.path).join("game").join("0x52_URM.rpa").is_file();
            json!({ "ok": true, "supported": supported, "installed": installed, "enabled": installed })
        }),
        "apply_scanned_lore" => {
            let items: Vec<(String, String, String)> = args
                .get(1)
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    let s = item.get("source").and_then(|v| v.as_str())?.trim().to_string();
                    let t = item.get("target").and_then(|v| v.as_str())?.trim().to_string();
                    let c = item.get("category").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                    Some((s, t, c))
                })
                .collect();
            match run_blocking_io(|| GlossaryManager::add_many(&state.paths.glossary_path(), &items)) {
                Ok((added, _)) => json!({ "ok": true, "added": added, "message": format!("Добавлено {added} терминов в глоссарий!") }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "export_defaults" => json!({
            "dir": state.paths.patches_dir.display().to_string(),
            "credit": true,
        }),
        "export_standalone_patch" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let author = arg_str(&args, 2).unwrap_or_else(|| "First_Unknown".into());
            let inc_fonts = arg_bool(&args, 3, true);
            let target_dir = arg_str(&args, 4)
                .map(PathBuf::from)
                .unwrap_or_else(|| state.paths.patches_dir.clone());
            let credit = arg_bool(&args, 5, true);
            match run_blocking_io(|| {
                StandaloneExporter::export_zip(
                    Path::new(&path),
                    &target_dir,
                    &author,
                    inc_fonts,
                    credit,
                )
            }) {
                Ok(res) => serde_json::to_value(res).unwrap_or(json!({ "ok": false })),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "export_package" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let target_dir = arg_str(&args, 1)
                .map(PathBuf::from)
                .unwrap_or_else(|| state.paths.patches_dir.clone());
            let credit = arg_bool(&args, 2, true);
            match run_blocking_io(|| {
                StandaloneExporter::export_zip(
                    Path::new(&path),
                    &target_dir,
                    "First_Unknown",
                    true,
                    credit,
                )
            }) {
                Ok(res) => serde_json::to_value(res).unwrap_or(json!({ "ok": false })),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "tm_stats" => match run_blocking_io(|| {
            TranslationMemory::open(&state.paths.tm_db_path()).and_then(|tm| tm.stats())
        }) {
            Ok(stats) => serde_json::to_value(stats).unwrap_or(json!({ "ok": false })),
            Err(e) => json!({ "ok": false, "error": e.to_string() }),
        },
        "tm_search" => {
            let q = arg_str(&args, 0).unwrap_or_default();
            let ns = arg_str(&args, 1).unwrap_or_default();
            let limit = arg_i64(&args, 2, 80);
            let offset = arg_i64(&args, 3, 0);
            match run_blocking_io(|| {
                TranslationMemory::open(&state.paths.tm_db_path()).and_then(|tm| {
                    let rows = tm.search(&q, &ns, limit, offset)?;
                    let total = tm.search_count(&q, &ns)?;
                    Ok((rows, total))
                })
            }) {
                Ok((rows, total)) => json!({ "ok": true, "rows": rows, "total": total }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "tm_update" => {
            let ns = arg_str(&args, 0).unwrap_or_default();
            let k = arg_str(&args, 1).unwrap_or_default();
            let dst = arg_str(&args, 2).unwrap_or_default();
            match run_blocking_io(|| {
                TranslationMemory::open(&state.paths.tm_db_path())
                    .and_then(|tm| tm.update_entry(&ns, &k, &dst))
            }) {
                Ok(n) => json!({ "ok": true, "updated": n }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "tm_delete" => {
            let ns = arg_str(&args, 0).unwrap_or_default();
            let k = arg_str(&args, 1).unwrap_or_default();
            match run_blocking_io(|| {
                TranslationMemory::open(&state.paths.tm_db_path())
                    .and_then(|tm| tm.delete_entry(&ns, &k))
            }) {
                Ok(n) => json!({ "ok": true, "deleted": n }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "tm_clear_namespace" => {
            let ns = arg_str(&args, 0).unwrap_or_default();
            match run_blocking_io(|| {
                TranslationMemory::open(&state.paths.tm_db_path())
                    .and_then(|tm| tm.clear_namespace(&ns))
            }) {
                Ok(n) => json!({ "ok": true, "deleted": n }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "clear_memory" => run_blocking_io(|| {
            let clear_projects = arg_bool(&args, 0, false);
            let mut res = match TranslationMemory::open(&state.paths.tm_db_path())
                .and_then(|tm| tm.clear_all())
            {
                Ok(_) => json!({ "ok": true }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            };
            if clear_projects && state.paths.projects_dir.is_dir() {
                if let Ok(entries) = fs::read_dir(&state.paths.projects_dir) {
                    for entry in entries.flatten() {
                        // Only remove actual Kotodama projects (directories with project.json).
                        if entry.path().join("project.json").is_file()
                            && let Err(e) = fs::remove_dir_all(entry.path())
                        {
                            tracing::warn!("Failed to remove project {:?}: {e}", entry.path());
                        }
                    }
                }
                res["projects_cleared"] = Value::Bool(true);
            }
            res
        }),
        "batch_replace_preview" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let find_text = arg_str(&args, 1).unwrap_or_default();
            let replace_text = arg_str(&args, 2).unwrap_or_default();
            let match_case = arg_bool(&args, 3, false);
            if find_text.is_empty() {
                json!({ "ok": false, "error": "Пустой запрос поиска" })
            } else if let Some(proj_dir) =
                run_blocking_io(|| TranslationProject::find_project_dir(&state.paths.projects_dir, &path))
                && let Ok(proj) = run_blocking_io(|| TranslationProject::load(&proj_dir))
            {
                let hits = plan_batch_replace(&proj, &find_text, &replace_text, match_case);
                batch_replace_preview_json(&hits)
            } else {
                json!({ "ok": false, "error": "Проект не найден" })
            }
        }
        "batch_replace_strings" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let find_text = arg_str(&args, 1).unwrap_or_default();
            let replace_text = arg_str(&args, 2).unwrap_or_default();
            let apply_to_game = arg_bool(&args, 3, true);
            let match_case = arg_bool(&args, 4, false);
            let confirmed = arg_bool(&args, 5, false);
            let expected_count = args.get(6).and_then(Value::as_i64);
            if find_text.is_empty() {
                json!({ "ok": false, "error": "Пустой запрос поиска" })
            } else if !confirmed {
                json!({
                    "ok": false,
                    "requires_confirmation": true,
                    "error": "Сначала покажите предварительный просмотр и подтвердите замену."
                })
            } else if let Some(proj_dir) =
                run_blocking_io(|| TranslationProject::find_project_dir(&state.paths.projects_dir, &path))
                && let Ok(mut proj) = run_blocking_io(|| TranslationProject::load(&proj_dir))
            {
                let hits = plan_batch_replace(&proj, &find_text, &replace_text, match_case);
                if let Some(expected) = expected_count
                    && expected != hits.len() as i64
                {
                    return Ok(json!({
                        "ok": false,
                        "stale": true,
                        "replaced_count": hits.len(),
                        "error": "Проект изменился после предварительного просмотра. Покажите замену ещё раз."
                    }));
                }
                if hits.is_empty() {
                    return Ok(json!({ "ok": true, "replaced_count": 0, "replaced": 0 }));
                }
                for hit in &hits {
                    let e = &mut proj.entries[hit.index];
                    e.translation = hit.after.clone();
                    e.status = if e.translation.trim().is_empty() {
                            "empty".into()
                        } else {
                            "manual".into()
                        };
                }
                let count = hits.len();
                if let Err(err) = run_blocking_io(|| proj.save(&proj_dir)) {
                    return Ok(json!({ "ok": false, "error": err.to_string() }));
                }
                if apply_to_game
                    && count > 0
                    && let Err(err) = run_blocking_io(|| reinject_project(&state, &proj_dir, &proj))
                {
                    return Ok(json!({
                        "ok": false,
                        "error": format!("Заменено {count} строк в проекте, но внедрение в игру не удалось: {err}")
                    }));
                }
                json!({
                    "ok": true,
                    "replaced_count": count,
                    "replaced": count,
                    "manual_affected": hits.iter().filter(|hit| hit.was_manual).count()
                })
            } else {
                json!({ "ok": false, "error": "Проект не найден" })
            }
        }
        "glossary_apply_to_project" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            if let Some(proj_dir) =
                run_blocking_io(|| TranslationProject::find_project_dir(&state.paths.projects_dir, &path))
                && let Ok(mut proj) = run_blocking_io(|| TranslationProject::load(&proj_dir))
            {
                let mut terms =
                    run_blocking_io(|| GlossaryManager::load(&state.paths.glossary_path()));
                terms.extend(proj.forced_glossary.iter().map(|(source, target)| GlossaryTerm {
                    id: 0,
                    source: source.clone(),
                    target: target.clone(),
                    category: "Игра".into(),
                }));
                let rules = GlossaryManager::compile_replacements(&terms);
                let mut count = 0usize;
                for e in &mut proj.entries {
                    if e.translation.trim().is_empty() {
                        continue;
                    }
                    let next_tr = apply_glossary_preserving_tags(&e.translation, &rules);
                    if next_tr != e.translation {
                        e.translation = next_tr;
                        count += 1;
                    }
                }
                if let Err(err) = run_blocking_io(|| proj.save(&proj_dir)) {
                    return Ok(json!({
                        "ok": false,
                        "error": format!("Не удалось сохранить project.json: {err}")
                    }));
                }
                if count > 0
                    && let Err(err) = run_blocking_io(|| reinject_project(&state, &proj_dir, &proj))
                {
                    return Ok(json!({
                        "ok": false,
                        "error": format!("Глоссарий применён к {count} строкам, но внедрение не удалось: {err}")
                    }));
                }
                json!({ "ok": true, "applied": count, "message": format!("Глоссарий применён к {count} строкам!") })
            } else {
                json!({ "ok": false, "error": "Проект перевода не найден" })
            }
        }
        "project_progress" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let project = run_blocking_io(|| studio_get_project_strings(&state, &path));
            json!({
                "ok": project["ok"].as_bool().unwrap_or(false),
                "counts": project.get("counts").cloned().unwrap_or_else(|| json!({})),
                "error": project.get("error").cloned().unwrap_or_else(|| json!("")),
            })
        }
        "extract_project" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            state.cancel_flag.store(false, Ordering::SeqCst);
            let title = if path.trim().is_empty() {
                "Извлечение текста".to_string()
            } else {
                let name = Path::new(&path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(path.as_str());
                format!("Извлечение: {name}")
            };
            let _task = crate::begin_task("extract", title, state.cancel_flag.clone());
            match run_blocking_io(|| extract_project_only(&state, &path)) {
                Ok(result) => result,
                Err(err) => json!({ "ok": false, "error": err.to_string() }),
            }
        }
        "project_glossary_list" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            if let Some(proj_dir) =
                run_blocking_io(|| TranslationProject::find_project_dir(&state.paths.projects_dir, &path))
                && let Ok(proj) = run_blocking_io(|| TranslationProject::load(&proj_dir))
            {
                let mut pairs: Vec<(String, String)> = proj.forced_glossary.into_iter().collect();
                pairs.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
                let terms: Vec<Value> = pairs
                    .into_iter()
                    .enumerate()
                    .map(|(i, (source, target))| {
                        json!({ "id": i + 1, "source": source, "target": target, "category": "Игра" })
                    })
                    .collect();
                json!({ "ok": true, "terms": terms })
            } else {
                json!({ "ok": false, "terms": [], "error": "Проект перевода для этой игры ещё не создан." })
            }
        }
        "project_glossary_add" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let source = arg_str(&args, 1).unwrap_or_default().trim().to_string();
            let target = arg_str(&args, 2).unwrap_or_default().trim().to_string();
            if source.is_empty() || target.is_empty() {
                json!({ "ok": false, "error": "Заполните оригинал и перевод." })
            } else if let Some(proj_dir) =
                run_blocking_io(|| TranslationProject::find_project_dir(&state.paths.projects_dir, &path))
                && let Ok(mut proj) = run_blocking_io(|| TranslationProject::load(&proj_dir))
            {
                proj.forced_glossary.insert(source, target);
                match run_blocking_io(|| proj.save(&proj_dir)) {
                    Ok(_) => json!({ "ok": true, "message": "Термин для этой игры добавлен." }),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            } else {
                json!({ "ok": false, "error": "Проект перевода для этой игры ещё не создан." })
            }
        }
        "project_glossary_replace" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let old_source = arg_str(&args, 1).unwrap_or_default();
            let source = arg_str(&args, 2).unwrap_or_default().trim().to_string();
            let target = arg_str(&args, 3).unwrap_or_default().trim().to_string();
            if source.is_empty() || target.is_empty() {
                json!({ "ok": false, "error": "Заполните оригинал и перевод." })
            } else if let Some(proj_dir) =
                run_blocking_io(|| TranslationProject::find_project_dir(&state.paths.projects_dir, &path))
                && let Ok(mut proj) = run_blocking_io(|| TranslationProject::load(&proj_dir))
            {
                if !old_source.is_empty() {
                    proj.forced_glossary.remove(&old_source);
                }
                proj.forced_glossary.insert(source, target);
                match run_blocking_io(|| proj.save(&proj_dir)) {
                    Ok(_) => json!({ "ok": true, "message": "Термин для этой игры обновлён." }),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            } else {
                json!({ "ok": false, "error": "Проект перевода для этой игры ещё не создан." })
            }
        }
        "project_glossary_delete" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let source = arg_str(&args, 1).unwrap_or_default();
            if let Some(proj_dir) =
                run_blocking_io(|| TranslationProject::find_project_dir(&state.paths.projects_dir, &path))
                && let Ok(mut proj) = run_blocking_io(|| TranslationProject::load(&proj_dir))
            {
                proj.forced_glossary.remove(&source);
                match run_blocking_io(|| proj.save(&proj_dir)) {
                    Ok(_) => json!({ "ok": true, "message": "Термин удалён из словаря этой игры." }),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            } else {
                json!({ "ok": false, "error": "Проект перевода для этой игры ещё не создан." })
            }
        }
        "project_glossary_clear" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            if let Some(proj_dir) =
                run_blocking_io(|| TranslationProject::find_project_dir(&state.paths.projects_dir, &path))
                && let Ok(mut proj) = run_blocking_io(|| TranslationProject::load(&proj_dir))
            {
                proj.forced_glossary.clear();
                match run_blocking_io(|| proj.save(&proj_dir)) {
                    Ok(_) => json!({ "ok": true, "message": "Словарь этой игры очищен." }),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            } else {
                json!({ "ok": false, "error": "Проект перевода для этой игры ещё не создан." })
            }
        }
        "get_stream_entries" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let limit = arg_i64(&args, 1, 60).max(0) as usize;
            if let Some(proj_dir) =
                run_blocking_io(|| TranslationProject::find_project_dir(&state.paths.projects_dir, &path))
                && let Ok(proj) = run_blocking_io(|| TranslationProject::load(&proj_dir))
            {
                let entries: Vec<Value> = proj
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| !e.translation.trim().is_empty())
                    .rev()
                    .take(limit)
                    .map(|(idx, e)| {
                        json!({
                            "id": format!("#{}", idx + 1),
                            "raw_id": e.id,
                            "speaker": e.speaker.clone().unwrap_or_else(|| "Диалог".into()),
                            "source": e.source,
                            "translation": e.translation,
                            "status": match e.status.as_str() {
                                "memory" => "Кэш",
                                "manual" => "Вручную",
                                "error" => "Ошибка",
                                _ => "ИИ",
                            },
                        })
                    })
                    .collect();
                json!({ "ok": true, "entries": entries })
            } else {
                json!({ "ok": true, "entries": [] })
            }
        }
        "save_game_aes_key" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let aes_key = arg_str(&args, 1).unwrap_or_default().trim().to_string();
            let p = PathBuf::from(&path);
            if p.is_dir() && !aes_key.is_empty() {
                match run_blocking_io(|| fs::write(p.join("aes_key.txt"), &aes_key)) {
                    Ok(_) => json!({ "ok": true, "message": "AES-ключ сохранён" }),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            } else {
                json!({ "ok": false, "error": "Укажите папку игры и AES-ключ" })
            }
        }
        "get_game_aes_key" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let key_file = PathBuf::from(&path).join("aes_key.txt");
            let aes_key = run_blocking_io(|| fs::read_to_string(key_file))
                .unwrap_or_default()
                .trim()
                .to_string();
            json!({ "ok": true, "key": aes_key, "aes_key": aes_key })
        }
        "get_untranslated" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            run_blocking_io(|| studio_get_untranslated(&state, &path))
        }
        "save_manual_translations" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let updates = args.get(1).and_then(|v| v.as_array()).cloned().unwrap_or_default();
            run_blocking_io(|| studio_save_manual_translations(&state, &path, &updates))
        }
        "get_characters_and_glossary" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            run_blocking_io(|| studio_get_characters_and_glossary(&state, &path))
        }
        "save_characters_and_glossary" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            run_blocking_io(|| studio_save_characters_and_glossary(&state, &path, &args))
        }
        "delete_translation" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let det = run_blocking_io(|| detect_game(Path::new(&path)));
            let norm_path = if det.ok { det.path } else { path };
            let res = run_blocking_io(|| restore_game_full(&state, &norm_path));
            match res {
                Ok(v) => {
                    if let Some(proj_dir) = run_blocking_io(|| {
                        TranslationProject::find_project_dir(&state.paths.projects_dir, &norm_path)
                    })
                        && let Err(e) = run_blocking_io(|| fs::remove_dir_all(&proj_dir))
                    {
                        return Ok(json!({
                            "ok": false,
                            "error": format!("Игра восстановлена, но не удалось удалить проект перевода: {e}")
                        }));
                    }
                    v
                }
                Err(e) => json!({ "ok": false, "error": format!("Не удалось удалить перевод: {e}") }),
            }
        }
        "run_start" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let mode = arg_str(&args, 1).unwrap_or_else(|| "local".into());
            let mut opts = match args.get(2) {
                Some(Value::Object(m)) => Value::Object(m.clone()),
                _ => json!({}),
            };
            if let Value::Object(ref mut m) = opts {
                m.insert("game_dir".into(), Value::String(path));
                m.insert("mode".into(), Value::String(mode));
            }
            let Some(run_guard) = state.try_begin_run() else {
                return Ok(mutation_busy_response());
            };
            if let Err(error) = validate_pipeline_cloud_binding(&state, &opts) {
                return Ok(json!({ "ok": false, "error": error }));
            }
            state.cancel_flag.store(false, Ordering::SeqCst);
            let app_clone = app.clone();
            let temp_state = state.clone_for_task();
            tauri::async_runtime::spawn(async move {
                let _run_guard = run_guard;
                if let Err(error) = run_translation_pipeline(app_clone, &temp_state, opts).await {
                    tracing::warn!("Translation run failed: {error}");
                }
            });
            json!({ "ok": true })
        }
        "table_export" => run_blocking_io(|| {
            let path = arg_str(&args, 0).unwrap_or_default();
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(proj) = TranslationProject::load(&proj_dir)
            {
                let raw_name = if proj.game_name.trim().is_empty() {
                    "game"
                } else {
                    proj.game_name.trim()
                };
                let safe_name: String = raw_name
                    .chars()
                    .map(|c| {
                        if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
                            || c.is_control()
                        {
                            '_'
                        } else {
                            c
                        }
                    })
                    .collect();
                let safe_name = safe_name.trim_end_matches([' ', '.']);
                let safe_name = if safe_name.is_empty() { "game" } else { safe_name };
                let out_csv = state
                    .paths
                    .patches_dir
                    .join(format!("{safe_name}_table.csv"));
                let _ = fs::create_dir_all(&state.paths.patches_dir);
                let mut rows_cnt = 0usize;
                if let Ok(mut wtr) = csv::Writer::from_path(&out_csv) {
                    let _ = wtr.write_record(["ID", "Speaker", "Original", "Translation", "Scene"]);
                    for e in &proj.entries {
                        let _ = wtr.write_record([
                            &e.id,
                            e.speaker.as_deref().unwrap_or(""),
                            &e.source,
                            &e.translation,
                            &e.scene,
                        ]);
                        rows_cnt += 1;
                    }
                }
                let terms = GlossaryManager::load(&state.paths.glossary_path());
                json!({
                    "ok": true,
                    "rows": rows_cnt,
                    "terms": terms.len(),
                    "table": out_csv.display().to_string(),
                })
            } else {
                json!({ "ok": false, "error": "Проект перевода не найден." })
            }
        }),
        "table_import" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let Some(csv_file) = pick_file_async(&app, Some("Таблица (CSV / TSV)"), &["csv", "tsv", "txt"]).await else {
                return Ok(json!({ "ok": false, "cancelled": true }));
            };
            if let Some(proj_dir) =
                run_blocking_io(|| TranslationProject::find_project_dir(&state.paths.projects_dir, &path))
                && let Ok(mut proj) = run_blocking_io(|| TranslationProject::load(&proj_dir))
                && let Ok(raw_csv) = run_blocking_io(|| fs::read_to_string(&csv_file))
            {
                let clean = raw_csv.strip_prefix('\u{FEFF}').unwrap_or(&raw_csv);
                let first_line = clean.lines().next().unwrap_or("");
                let delim = if first_line.contains('\t') {
                    b'\t'
                } else if first_line.matches(';').count() > first_line.matches(',').count() {
                    b';'
                } else {
                    b','
                };
                let mut rdr = csv::ReaderBuilder::new().delimiter(delim).from_reader(clean.as_bytes());
                let mut by_id = HashMap::new();
                for rec in rdr.records().flatten() {
                    if rec.len() >= 4 {
                        by_id.insert(rec[0].to_string(), rec[3].to_string());
                    }
                }
                let mut updated = 0usize;
                for e in &mut proj.entries {
                    if let Some(tr) = by_id.get(&e.id)
                        && !tr.trim().is_empty()
                    {
                        e.translation = tr.clone();
                        e.status = "manual".into();
                        updated += 1;
                    }
                }
                if updated > 0 {
                    if let Err(e) = run_blocking_io(|| proj.save(&proj_dir)) {
                        return Ok(json!({
                            "ok": false,
                            "translations": updated,
                            "error": format!("Не удалось сохранить project.json: {e}")
                        }));
                    }
                }
                if updated > 0
                    && let Err(e) = run_blocking_io(|| reinject_project(&state, &proj_dir, &proj))
                {
                    return Ok(json!({
                        "ok": false,
                        "translations": updated,
                        "error": format!("Строки загружены ({updated}), но не удалось внедрить в игру: {e}")
                    }));
                }
                json!({
                    "ok": true,
                    "translations": updated,
                    "terms": 0,
                    "broken": 0,
                    "applied": updated,
                    "message": format!("Загружено строк: {updated}")
                })
            } else {
                json!({ "ok": false, "error": "Не удалось импортировать CSV таблицу." })
            }
        }
        "translation_report" => run_blocking_io(|| {
            let path = arg_str(&args, 0).unwrap_or_default();
            let det = detect_game(Path::new(&path));
            let mut text = format!("Kotodama v5.0 Localization Report\nИгра: {}\nДвижок: {}\nПуть: {}\n", det.name, det.engine, det.path);
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(proj) = TranslationProject::load(&proj_dir)
            {
                let done = proj.entries.iter().filter(|e| !e.translation.trim().is_empty()).count();
                text.push_str(&format!("Строк всего: {}\nПереведено: {done}\n", proj.entries.len()));
            }
            json!({ "ok": true, "text": text })
        }),
        "bug_report" => run_blocking_io(|| {
            let hw = detect_hardware();
            let log_tail = fs::read_to_string(state.paths.logs_dir.join("kotodama.log"))
                .unwrap_or_default()
                .lines()
                .rev()
                .take(40)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            let text = format!(
                "Kotodama v{}-rust Bug Report\nRAM: {:.1} GB | GPUs: {:?}\nDataDir: {}\n\nRecent logs:\n{}",
                env!("CARGO_PKG_VERSION"),
                hw.ram_gb,
                hw.gpus,
                state.paths.data_dir.display(),
                log_tail
            );
            json!({ "ok": true, "text": text })
        }),
        "system_shutdown" => {
            let confirmed = confirm_dialog_async(
                &app,
                "Kotodama — подтверждение выключения".to_string(),
                "Выключить компьютер через 60 секунд? Сохраните работу в играх и документах.".to_string(),
            )
            .await;
            if !confirmed {
                return Ok(json!({
                    "ok": false,
                    "cancelled": true,
                    "error": "Выключение компьютера отменено."
                }));
            }
            match Command::new("shutdown").args(["/s", "/t", "60"]).spawn() {
                Ok(_) => json!({ "ok": true, "seconds": 60 }),
                Err(error) => json!({ "ok": false, "error": format!("Не удалось запланировать выключение: {error}") }),
            }
        }
        "import_local_model" => {
            let preset_id = arg_str(&args, 0).unwrap_or_default();
            let Some(picked) = pick_file_async(&app, Some("GGUF"), &["gguf"]).await else {
                return Ok(json!({ "ok": false }));
            };
            let presets = run_blocking_io(|| built_in_presets(&state.paths.models_dir));
            if let Some(p) = presets.into_iter().find(|x| x.id == preset_id) {
                let dst = state.paths.models_dir.join("gguf").join(&p.filename);
                if let Some(par) = dst.parent() {
                    let _ = run_blocking_io(|| fs::create_dir_all(par));
                }
                match run_blocking_io(|| fs::copy(&picked, &dst)) {
                    Ok(_) => json!({ "ok": true, "message": format!("Модель {} подключена!", p.title) }),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            } else {
                let mut st = crate::lock_unpoisoned(&state.settings);
                let previous = st.clone();
                st.local_custom_model = picked;
                if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                    return Ok(json!({ "ok": false, "error": error }));
                }
                json!({ "ok": true, "custom_model": st.local_custom_model, "message": "Пользовательская GGUF-модель выбрана!" })
            }
        }
        "import_open" => {
            let mut raw = arg_str(&args, 0).unwrap_or_default();
            if raw.trim().is_empty()
                && let Some(f) = pick_file_async(&app, Some("ZIP Patch"), &["zip"]).await
            {
                raw = f;
            }
            if raw.trim().is_empty() {
                json!({ "ok": false })
            } else {
                run_blocking_io(|| {
                    let mut title = Path::new(&raw)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Патч Kotodama")
                        .replace("_Kotodama_Patch", "")
                        .replace('_', " ");
                    let mut engine = String::from("Автоопределение");
                    if let Ok(file) = fs::File::open(&raw)
                        && let Ok(mut arch) = zip::ZipArchive::new(file)
                        && let Ok(mut readme) = arch.by_name("README_RUS.txt")
                    {
                        let mut buf = String::new();
                        if std::io::Read::read_to_string(&mut readme, &mut buf).is_ok() {
                            for line in buf.lines() {
                                if let Some(rest) = line.strip_prefix("Русификатор для игры:") {
                                    title = rest.trim().to_string();
                                } else if let Some(rest) = line.strip_prefix("Движок игры:") {
                                    engine = rest.trim().to_string();
                                }
                            }
                        }
                    }
                    let saved_game = crate::lock_unpoisoned(&state.settings).game_dir.clone();
                    let game_exists = !saved_game.is_empty() && Path::new(&saved_game).is_dir();
                    json!({
                        "ok": true,
                        "path": raw,
                        "title": title,
                        "engine": engine,
                        "game": if game_exists { saved_game } else { String::new() },
                        "exact": game_exists,
                        "check": if game_exists { "Патч готов к установке в выбранную игру." } else { "Выберите папку игры для установки." }
                    })
                })
            }
        }
        "import_check" => {
            let zip_path = arg_str(&args, 0).unwrap_or_default();
            let game_dir = arg_str(&args, 1).unwrap_or_default();
            if Path::new(&zip_path).is_file() && Path::new(&game_dir).is_dir() {
                json!({ "ok": true, "exact": true, "message": "Архив готов к установке в выбранную игру." })
            } else {
                json!({ "ok": false, "error": "Выберите корректный ZIP-архив и папку игры." })
            }
        }
        "import_install" => {
            let zip_path = arg_str(&args, 0).unwrap_or_default();
            let game_dir = arg_str(&args, 1).unwrap_or_default();
            // Validate input before spawning so the UI gets a synchronous error.
            if !Path::new(&zip_path).is_file() {
                return Ok(json!({ "ok": false, "error": "ZIP-архив не найден." }));
            }
            if !Path::new(&game_dir).is_dir() {
                return Ok(json!({ "ok": false, "error": "Папка игры не найдена." }));
            }
            // Never unpack an archive into the Kotodama installation/data directory itself
            // or into a drive root: a missing/incorrect game folder could damage the tool.
            let canonical_game = run_blocking_io(|| {
                Path::new(&game_dir).canonicalize().unwrap_or_else(|_| PathBuf::from(&game_dir))
            });
            let canonical_data = run_blocking_io(|| {
                state.paths.data_dir.canonicalize().unwrap_or_else(|_| state.paths.data_dir.clone())
            });
            let canonical_root = run_blocking_io(|| {
                state.paths.app_root.canonicalize().unwrap_or_else(|_| state.paths.app_root.clone())
            });
            if canonical_game.parent().is_none()
                || canonical_game.starts_with(&canonical_data)
                || canonical_game.starts_with(&canonical_root)
                || canonical_data.starts_with(&canonical_game)
                || canonical_root.starts_with(&canonical_game)
            {
                return Ok(json!({ "ok": false, "error": "Нельзя устанавливать патч в корень диска или в папку Kotodama." }));
            }
            // Engine compatibility check: the patch archive must not be applied to an unrelated game.
            let det = run_blocking_io(|| detect_game(Path::new(&game_dir)));
            if !det.ok {
                return Ok(json!({ "ok": false, "error": "Движок игры не распознан — установка патча отменена." }));
            }
            // Read the declared engine from README_RUS.txt if present. Archive
            // reads are blocking I/O and must stay off Tokio worker threads.
            let declared_engine = run_blocking_io(|| -> Option<String> {
                let file = fs::File::open(&zip_path).ok()?;
                let mut arch = zip::ZipArchive::new(file).ok()?;
                let mut readme = arch.by_name("README_RUS.txt").ok()?;
                let mut buf = String::new();
                std::io::Read::read_to_string(&mut readme, &mut buf).ok()?;
                for line in buf.lines() {
                    if let Some(rest) = line.strip_prefix("Движок игры:") {
                        let declared = rest.trim();
                        if !declared.is_empty() {
                            return Some(declared.to_string());
                        }
                    }
                }
                None
            });
            if let Some(declared) = declared_engine
                && !declared.eq_ignore_ascii_case("Универсальный")
                && !det.engine.to_lowercase().contains(
                    &declared.to_lowercase().split(' ').next().unwrap_or("").to_lowercase(),
                )
            {
                return Ok(json!({
                    "ok": false,
                    "error": format!("Патч собран для другого движка ({declared}), а игра определена как {} — установка отменена.", det.engine)
                }));
            }
            let (staged_import, archive_plan, staged_sha256) =
                match run_blocking_io(|| stage_import_archive(Path::new(&zip_path))) {
                    Ok(staged) => staged,
                    Err(e) => return Ok(json!({ "ok": false, "error": e.to_string() })),
                };
            let total_files = archive_plan
                .entries
                .iter()
                .filter(|entry| !entry.is_dir)
                .count();
            // Treat every patch as code. A blocklist can never cover every file type
            // that a game engine understands, so every install gets a native warning.
            let details = if archive_plan.executables.is_empty() {
                let samples: Vec<String> = archive_plan
                    .entries
                    .iter()
                    .filter(|entry| !entry.is_dir)
                    .take(8)
                    .map(|entry| import_rel_display(&entry.rel))
                    .collect();
                format!(
                    "Файлов в архиве: {total_files}.\n\
                     Известных исполняемых/скриптовых файлов не найдено, но патч может содержать \
                     файлы, которые игра исполняет как код (сценарии, пакеты, ресурсы движка).\n\
                     Примеры файлов:\n{}",
                    samples.join("\n")
                )
            } else {
                let shown: Vec<&str> = archive_plan
                    .executables
                    .iter()
                    .take(12)
                    .map(String::as_str)
                    .collect();
                let more = archive_plan.executables.len().saturating_sub(shown.len());
                format!(
                    "Файлов в архиве: {total_files}.\n\
                     Потенциально исполняемых/скриптовых файлов: {}:\n{}{}",
                    archive_plan.executables.len(),
                    shown.join("\n"),
                    if more > 0 { format!("\n…и ещё {more}") } else { String::new() },
                )
            };
            let message = format!(
                "{details}\n\n\
                 Патч может заменить или добавить программы и код, которые исполняет игра. \
                 Устанавливайте только патч из доверенного источника.\n\nПродолжить установку?"
            );
            let confirmed = confirm_dialog_async(
                &app,
                "Kotodama — подтверждение установки патча".to_string(),
                message,
            )
            .await;
            if !confirmed {
                return Ok(json!({
                    "ok": false,
                    "cancelled": true,
                    "total_files": total_files,
                    "executables": archive_plan.executables,
                    "needs_executable_opt_in": !archive_plan.executables.is_empty(),
                    "error": "Установка отменена: патч может изменить код игры. Требуется явное подтверждение."
                }));
            }
            let project_dir = run_blocking_io(|| {
                TranslationProject::find_project_dir(&state.paths.projects_dir, &det.path)
                    .or_else(|| Some(TranslationProject::project_dir(&state.paths.projects_dir, Path::new(&det.path))))
            });
            let app_clone = app.clone();
            let progress_app = app_clone.clone();
            let game_root = canonical_game.clone();
            let Some(run_guard) = mutation_guard.take() else {
                return Ok(mutation_busy_response());
            };
            tauri::async_runtime::spawn(async move {
                let _mutation_guard = run_guard;
                let res = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
                    install_import_archive(
                        &staged_import.path,
                        &game_root,
                        project_dir.as_deref(),
                        true,
                        Some(&staged_sha256),
                        |done, total| {
                            let frac = done as f64 / total as f64;
                            emit_event(&progress_app, json!({
                                "type": "import",
                                "done": done,
                                "total": total,
                                "fraction": frac,
                                "message": format!("Распаковка {done}/{total}...")
                            }));
                        },
                    )
                }).await.unwrap_or_else(|e| Err(anyhow::anyhow!(e.to_string())));
                match res {
                    Ok(_) => emit_event(&app, json!({ "type": "import_done", "ok": true, "game": game_dir, "message": "Патч установлен!" })),
                    Err(e) => emit_event(&app, json!({ "type": "import_done", "ok": false, "error": e.to_string() })),
                }
            });
            json!({ "ok": true })
        }
        "library_status" => run_blocking_io(|| {
            let path = arg_str(&args, 0).unwrap_or_default();
            if let Some(insp) = LibraryScanner::inspect_folder(Path::new(&path), true) {
                let proj_stats = TranslationProject::find_project_dir(&state.paths.projects_dir, &insp.path)
                    .and_then(|d| TranslationProject::load(&d).ok())
                    .map(|pr| {
                        let tr = pr.entries.iter().filter(|e| !e.translation.trim().is_empty()).count();
                        (pr.entries.len(), tr)
                    });
                let mut payload = json!({
                    "title": insp.title,
                    "name": insp.name,
                    "path": insp.path,
                    "engine": insp.engine,
                    "engine_title": insp.engine_title,
                    "supported": insp.supported,
                    "russified": insp.russified,
                    "can_export": insp.can_export,
                });
                if let Some((tot, tr)) = proj_stats {
                    payload["total"] = json!(tot);
                    payload["translated"] = json!(tr);
                }
                emit_event(
                    &app,
                    json!({
                        "type": "game_status",
                        "game": payload
                    }),
                );
            }
            json!({ "ok": true })
        }),
        "library_cover" => {
            let game_path = arg_str(&args, 0).unwrap_or_default();
            let reset = arg_bool(&args, 1, false);
            if reset {
                let mut st = crate::lock_unpoisoned(&state.settings);
                let previous = st.clone();
                st.library_covers.remove(&game_path);
                if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                    return Ok(json!({ "ok": false, "error": error }));
                }
                json!({ "ok": true })
            } else if let Some(img) = pick_file_async(&app, Some("Images"), &["png", "jpg", "jpeg", "webp"]).await {
                let mut st = crate::lock_unpoisoned(&state.settings);
                let previous = st.clone();
                st.library_covers.insert(game_path, img);
                if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
                    return Ok(json!({ "ok": false, "error": error }));
                }
                json!({ "ok": true })
            } else {
                json!({ "ok": false })
            }
        }
        "game_cover" => {
            let appid = arg_str(&args, 0).unwrap_or_default();
            run_blocking_io(|| Value::String(
                LibraryScanner::find_steam_cover_data_url(&appid).unwrap_or_default(),
            ))
        }
        "desktop_shortcut" => run_blocking_io(|| {
            let path = arg_str(&args, 0).unwrap_or_default();
            let p = Path::new(&path);
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("Game");
            let exe = fs::read_dir(p)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .find(|f| f.is_file() && f.extension().and_then(|x| x.to_str()) == Some("exe"));
            if let Some(target_exe) = exe {
                // Pass paths through environment variables, not string interpolation, so
                // quotes/backticks/percent signs in folder names cannot alter PowerShell code.
                let ps = "$ws = New-Object -ComObject WScript.Shell; $desc = [Environment]::GetFolderPath('Desktop'); $lnk = Join-Path $desc ($env:KOTO_SHORTCUT_NAME + '.lnk'); $s = $ws.CreateShortcut($lnk); $s.TargetPath = $env:KOTO_SHORTCUT_EXE; $s.WorkingDirectory = $env:KOTO_SHORTCUT_DIR; $s.Save()";
                let clean_name: String = name
                    .chars()
                    .filter(|c| !matches!(c, '\'' | '"' | '`' | '\r' | '\n' | '\\' | '/' | ':' | '*' | '?' | '<' | '>' | '|'))
                    .collect();
                let _ = Command::new("powershell")
                    .args(["-NoProfile", "-Command", ps])
                    .env("KOTO_SHORTCUT_NAME", if clean_name.trim().is_empty() { "Game" } else { &clean_name })
                    .env("KOTO_SHORTCUT_EXE", target_exe.display().to_string())
                    .env("KOTO_SHORTCUT_DIR", p.display().to_string())
                    .status();
                json!({ "ok": true, "name": name })
            } else {
                json!({ "ok": false, "error": "Не найден .exe файл игры" })
            }
        }),
        "coverage_last" => run_blocking_io(|| {
            let path = arg_str(&args, 0).unwrap_or_default();
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(proj) = TranslationProject::load(&proj_dir)
            {
                let rep = build_coverage_report(&proj);
                let missed = rep.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
                json!({ "ok": true, "report": rep, "missed": missed })
            } else {
                json!({ "ok": true, "report": Value::Null, "missed": 0 })
            }
        }),
        "coverage_check" => run_blocking_io(|| {
            let path = arg_str(&args, 0).unwrap_or_default();
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(proj) = TranslationProject::load(&proj_dir)
            {
                let rep = build_coverage_report(&proj);
                json!({ "ok": true, "report": rep })
            } else {
                json!({ "ok": false, "error": "Сначала выполните перевод или пробный перевод игры." })
            }
        }),
        "urm_toggle" => run_blocking_io(|| {
            let path = arg_str(&args, 0).unwrap_or_default();
            let enable = arg_bool(&args, 1, true);
            let det = detect_game(Path::new(&path));
            let game_root = if det.ok { PathBuf::from(&det.path) } else { PathBuf::from(&path) };
            let dst = game_root.join("game").join("0x52_URM.rpa");
            let src = state.paths.tools_dir.join("urm").join("0x52_URM.rpa");
            if enable {
                if src.is_file() && fs::copy(&src, &dst).is_ok() {
                    if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &game_root.display().to_string()) {
                        let _ = BackupManager::record_added_file(&proj_dir, &game_root, "game/0x52_URM.rpa");
                    }
                    json!({ "ok": true, "installed": true, "message": "Чит-меню URM установлено (Alt+M в игре)." })
                } else {
                    json!({ "ok": false, "error": "Архив 0x52_URM.rpa не найден в KotodamaData/tools/urm/" })
                }
            } else {
                let _ = fs::remove_file(&dst);
                json!({ "ok": true, "installed": false, "message": "Чит-меню URM удалено из игры." })
            }
        }),
        "scan_ui_images" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let images = run_blocking_io(|| scan_game_ui_images(Path::new(&path)));
            json!({ "ok": true, "images": images })
        }
        "localize_ui_images" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let selected = args.get(1).and_then(|v| v.as_array()).cloned().unwrap_or_default();
            run_blocking_io(|| localize_game_ui_images(Path::new(&path), &selected))
        }
        "restore_ui_images" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            run_blocking_io(|| restore_game_ui_images(Path::new(&path)))
        }
        "overlay_install_ocr" => {
            let _ = Command::new("powershell")
                .args(["-NoExit", "-Command", "Add-WindowsCapability -Online -Name Language.OCR~~~en-US~0.0.1.0; Write-Host 'Готово'"])
                .spawn();
            json!({ "ok": true })
        }
        "progress_check" => run_blocking_io(|| {
            let opts = args.first().cloned().unwrap_or(Value::Null);
            let game_dir = opts.get("game_dir").and_then(|v| v.as_str()).unwrap_or("");
            let new_mode = opts.get("mode").and_then(|v| v.as_str()).unwrap_or("local");
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, game_dir)
                && let Ok(proj) = TranslationProject::load(&proj_dir)
            {
                let total = proj.entries.len();
                let done = proj.entries.iter().filter(|e| !e.translation.trim().is_empty()).count();
                if done > 0 && done < total && proj.mode != new_mode {
                    let mode_label = |m: &str| match m {
                        "cloud" => "Облачный API",
                        "machine" => "Машинный перевод",
                        _ => "Локальная нейросеть",
                    };
                    json!({
                        "ask": true,
                        "done": done,
                        "total": total,
                        "old": mode_label(&proj.mode),
                        "new": mode_label(new_mode)
                    })
                } else {
                    json!({ "ask": false })
                }
            } else {
                json!({ "ask": false })
            }
        }),
        _ => json!({
            "ok": false,
            "error": format!("Команда «{method}» будет подключена на этапах движков (Этапы 3–5).")
        }),
    };

    Ok(out)
}

#[derive(Debug)]
struct BatchReplaceHit {
    index: usize,
    id: String,
    before: String,
    after: String,
    was_manual: bool,
}

fn plan_batch_replace(
    project: &TranslationProject,
    find_text: &str,
    replace_text: &str,
    match_case: bool,
) -> Vec<BatchReplaceHit> {
    if find_text.is_empty() {
        return Vec::new();
    }
    let re_opt = if match_case {
        None
    } else {
        RegexBuilder::new(&regex::escape(find_text))
            .case_insensitive(true)
            .build()
            .ok()
    };
    let mut hits = Vec::new();
    for (index, entry) in project.entries.iter().enumerate() {
        let updated = if match_case {
            entry
                .translation
                .contains(find_text)
                .then(|| entry.translation.replace(find_text, replace_text))
        } else if let Some(re) = re_opt.as_ref()
            && re.is_match(&entry.translation)
        {
            Some(
                re.replace_all(&entry.translation, regex::NoExpand(replace_text))
                    .into_owned(),
            )
        } else {
            None
        };
        if let Some(after) = updated {
            hits.push(BatchReplaceHit {
                index,
                id: entry.id.clone(),
                before: entry.translation.clone(),
                after,
                was_manual: entry.status == "manual",
            });
        }
    }
    hits
}

fn preview_excerpt(text: &str, limit: usize) -> String {
    let mut excerpt: String = text.chars().take(limit).collect();
    if text.chars().count() > limit {
        excerpt.push('…');
    }
    excerpt
}

fn batch_replace_preview_json(hits: &[BatchReplaceHit]) -> Value {
    let samples: Vec<Value> = hits
        .iter()
        .take(5)
        .map(|hit| {
            json!({
                "number": hit.index + 1,
                "id": hit.id,
                "before": preview_excerpt(&hit.before, 180),
                "after": preview_excerpt(&hit.after, 180),
                "manual": hit.was_manual,
            })
        })
        .collect();
    json!({
        "ok": true,
        "replaced_count": hits.len(),
        "manual_affected": hits.iter().filter(|hit| hit.was_manual).count(),
        "samples": samples,
        "truncated": hits.len() > samples.len()
    })
}

const MAX_IMPORT_ENTRIES: usize = 20_000;
const MAX_IMPORT_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
static IMPORT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct ImportEntryPlan {
    index: usize,
    rel: PathBuf,
    is_dir: bool,
    size: u64,
}

struct ImportArchivePlan {
    entries: Vec<ImportEntryPlan>,
    executables: Vec<String>,
}

struct ImportRollbackEntry {
    rel: PathBuf,
    existed: bool,
    previous: Option<PathBuf>,
}

fn import_rel_display(rel: &Path) -> String {
    rel.to_string_lossy().replace('\\', "/")
}

fn is_reserved_windows_name(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or(part)
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.as_bytes()[3].is_ascii_digit()
}

fn validate_import_relative(rel: &Path) -> anyhow::Result<()> {
    if rel.as_os_str().is_empty() {
        anyhow::bail!("Пустое имя файла в архиве");
    }
    for component in rel.components() {
        let std::path::Component::Normal(part) = component else {
            anyhow::bail!("Архив содержит недопустимый путь: {}", rel.display());
        };
        let name = part.to_string_lossy();
        // ':' would create an NTFS alternate data stream; trailing dots/spaces alias
        // other names on Windows; reserved device names are not regular files.
        if name.is_empty()
            || name.contains(':')
            || name.ends_with([' ', '.'])
            || is_reserved_windows_name(&name)
        {
            anyhow::bail!("Архив содержит недопустимое имя файла: {}", rel.display());
        }
    }
    Ok(())
}

fn inspect_import_archive(zip_path: &Path) -> anyhow::Result<ImportArchivePlan> {
    let file = fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    if archive.len() > MAX_IMPORT_ENTRIES {
        anyhow::bail!("Слишком много файлов в архиве (лимит {MAX_IMPORT_ENTRIES}).");
    }
    let mut entries = Vec::with_capacity(archive.len());
    let mut executables = Vec::new();
    let mut total_bytes: u64 = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let displayed_name = entry
            .name()
            .map(|name| name.into_owned())
            .unwrap_or_else(|_| "<нечитаемое имя>".to_string());
        let Some(rel) = entry.enclosed_name() else {
            anyhow::bail!("Архив содержит путь, выходящий за папку игры: {displayed_name}");
        };
        validate_import_relative(&rel)?;
        let is_dir = entry.is_dir();
        let size = entry.size();
        if !is_dir {
            total_bytes = total_bytes.saturating_add(size);
            if total_bytes > MAX_IMPORT_ARCHIVE_BYTES {
                anyhow::bail!("Архив слишком большой при распаковке (лимит 4 ГБ).");
            }
            let mut head = [0u8; 8];
            let read = entry.read(&mut head)?;
            if has_dangerous_extension(&rel) || executable_magic(&head[..read]) {
                executables.push(import_rel_display(&rel));
            }
        }
        entries.push(ImportEntryPlan {
            index,
            rel,
            is_dir,
            size,
        });
    }
    Ok(ImportArchivePlan {
        entries,
        executables,
    })
}

struct StagedImportArchive {
    dir: PathBuf,
    path: PathBuf,
}

impl Drop for StagedImportArchive {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn sha256_file(path: &Path) -> anyhow::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn verify_model_sha256(path: &Path, expected: &str) -> Result<(), String> {
    if expected.len() != 64 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("Ожидаемая SHA-256 модели отсутствует или повреждена.".to_string());
    }
    let actual = sha256_file(path).map_err(|e| format!("Не удалось прочитать загруженный файл: {e}"))?;
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(format!(
            "SHA-256 загруженного файла не совпала с ожидаемой (получено {actual})."
        ))
    }
}

/// Copy the user's ZIP once into a private staging directory. Inspection and
/// extraction both use this snapshot, so replacing the original file after the
/// warning dialog cannot change what gets installed.
fn stage_import_archive(
    zip_path: &Path,
) -> anyhow::Result<(StagedImportArchive, ImportArchivePlan, String)> {
    let dir = unique_import_journal_dir()?;
    let staged_path = dir.join("patch.zip");
    let result = (|| -> anyhow::Result<(ImportArchivePlan, String)> {
        let mut source = fs::File::open(zip_path)?;
        let mut target = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged_path)?;
        let mut limited = Read::take(&mut source, MAX_IMPORT_ARCHIVE_BYTES + 1);
        let copied = std::io::copy(&mut limited, &mut target)?;
        if copied > MAX_IMPORT_ARCHIVE_BYTES {
            anyhow::bail!("ZIP-архив слишком большой (лимит 4 ГБ).");
        }
        target.sync_all()?;
        drop(target);
        let sha256 = sha256_file(&staged_path)?;
        let plan = inspect_import_archive(&staged_path)?;
        Ok((plan, sha256))
    })();
    match result {
        Ok((plan, sha256)) => Ok((
            StagedImportArchive {
                dir,
                path: staged_path,
            },
            plan,
            sha256,
        )),
        Err(error) => {
            let _ = fs::remove_dir_all(&dir);
            Err(error)
        }
    }
}

/// Resolve a destination below the canonical game root, rejecting symlinks/junctions
/// that escape it as well as non-regular files. Missing components are allowed.
fn ensure_import_destination(root: &Path, rel: &Path) -> anyhow::Result<PathBuf> {
    let out = root.join(rel);
    let mut probe = Some(out.as_path());
    while let Some(path) = probe {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                let canonical = path.canonicalize().map_err(|e| {
                    anyhow::anyhow!("Не удалось проверить путь {}: {e}", path.display())
                })?;
                if !canonical.starts_with(root) {
                    anyhow::bail!(
                        "Путь {} выходит за папку игры через ссылку или junction",
                        rel.display()
                    );
                }
                if path == out.as_path() {
                    if meta.file_type().is_symlink() {
                        anyhow::bail!("Нельзя заменять символическую ссылку: {}", rel.display());
                    }
                    if !meta.is_file() && !meta.is_dir() {
                        anyhow::bail!("Необычный тип файла в папке игры: {}", rel.display());
                    }
                } else if !meta.is_dir() {
                    anyhow::bail!("Родительский путь не является папкой: {}", rel.display());
                }
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                probe = path.parent();
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(out)
}

fn unique_import_tmp(out: &Path) -> PathBuf {
    let seq = IMPORT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    out.with_file_name(format!(
        ".kotodama_import_{}_{}.tmp",
        std::process::id(),
        seq
    ))
}

fn unique_import_journal_dir() -> anyhow::Result<PathBuf> {
    let seq = IMPORT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "kotodama_import_journal_{}_{}_{}",
        std::process::id(),
        seq,
        nonce
    ));
    fs::create_dir(&dir)?;
    Ok(dir)
}

fn prune_empty_import_dirs(root: &Path, start: Option<&Path>) {
    let mut current = start;
    while let Some(dir) = current {
        if dir == root || !dir.starts_with(root) {
            break;
        }
        let empty = fs::read_dir(dir)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(false);
        if !empty || fs::remove_dir(dir).is_err() {
            break;
        }
        current = dir.parent();
    }
}

fn rollback_import_entries(
    game_root: &Path,
    entries: &[ImportRollbackEntry],
    project_dir: Option<&Path>,
) -> Vec<String> {
    let mut errors = Vec::new();
    let mut removed_new: Vec<String> = Vec::new();
    for entry in entries.iter().rev() {
        let destination = game_root.join(&entry.rel);
        if entry.existed {
            let result = match entry.previous.as_ref() {
                Some(previous) => fs::copy(previous, &destination).map(|_| ()),
                None => Err(std::io::Error::other("нет снимка предыдущего файла")),
            };
            if let Err(error) = result {
                errors.push(format!("не восстановлен {}: {error}", entry.rel.display()));
            }
        } else {
            match fs::remove_file(&destination) {
                Ok(()) => {
                    prune_empty_import_dirs(game_root, destination.parent());
                    removed_new.push(import_rel_display(&entry.rel));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    // The write never landed, but the write-ahead record did.
                    removed_new.push(import_rel_display(&entry.rel));
                }
                Err(error) => {
                    errors.push(format!("не удалён новый файл {}: {error}", entry.rel.display()));
                }
            }
        }
    }
    // A rolled-back new file must not stay listed as Kotodama-created: if the user
    // later creates a file at that path, restore must not delete their file.
    if let Some(project_dir) = project_dir
        && !removed_new.is_empty()
    {
        match BackupManager::try_load_manifest(project_dir, game_root) {
            Ok(mut manifest) => {
                let before = manifest.added_files.len();
                manifest
                    .added_files
                    .retain(|rel| !removed_new.iter().any(|removed| removed == rel));
                if manifest.added_files.len() != before
                    && let Err(error) = BackupManager::save_manifest(project_dir, &manifest)
                {
                    errors.push(format!("не удалось очистить манифест после отката: {error}"));
                }
            }
            Err(error) => errors.push(format!("не удалось прочитать манифест после отката: {error}")),
        }
    }
    errors
}

/// Install a patch ZIP transactionally. Every existing destination is snapshotted
/// and recorded in the backup manifest before it is replaced; every new file is
/// recorded before it is created. Any failure rolls back all earlier writes in
/// this invocation (new files are removed, replaced files restored).
fn install_import_archive(
    zip_path: &Path,
    game_root: &Path,
    project_dir: Option<&Path>,
    allow_executables: bool,
    expected_sha256: Option<&str>,
    mut progress: impl FnMut(usize, usize),
) -> anyhow::Result<()> {
    if let Some(expected_sha256) = expected_sha256 {
        let actual = sha256_file(zip_path)?;
        if !actual.eq_ignore_ascii_case(expected_sha256) {
            anyhow::bail!("ZIP-архив изменился после подтверждения — установка отменена.");
        }
    }
    let plan = inspect_import_archive(zip_path)?;
    if !allow_executables && !plan.executables.is_empty() {
        anyhow::bail!(
            "Архив содержит исполняемые файлы или скрипты ({}). Для установки требуется явное подтверждение.",
            plan.executables.len()
        );
    }
    let canonical_root = game_root
        .canonicalize()
        .map_err(|e| anyhow::anyhow!("Не удалось открыть папку игры {}: {e}", game_root.display()))?;
    let journal_dir = unique_import_journal_dir()?;
    let mut rollback: Vec<ImportRollbackEntry> = Vec::new();

    let result = (|| -> anyhow::Result<()> {
        let file = fs::File::open(zip_path)?;
        let mut archive = zip::ZipArchive::new(file)?;
        let total = plan.entries.len().max(1);
        for (position, item) in plan.entries.iter().enumerate() {
            let mut entry = archive.by_index(item.index)?;
            let Some(rel) = entry.enclosed_name() else {
                anyhow::bail!("Архив содержит недопустимый путь");
            };
            validate_import_relative(&rel)?;
            if rel != item.rel || entry.is_dir() != item.is_dir || entry.size() != item.size {
                anyhow::bail!("ZIP-архив изменился во время установки — операция отменена.");
            }
            if item.is_dir {
                // Directory entries are only validated; file writes create their parents.
                // This also means rollback never leaves empty archive-created directories.
                progress(position + 1, total);
                continue;
            }
            let out_path = ensure_import_destination(&canonical_root, &rel)?;
            let existed = match fs::symlink_metadata(&out_path) {
                Ok(meta) if meta.is_file() => true,
                Ok(_) => anyhow::bail!("Нельзя заменить папку или специальный файл: {}", rel.display()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
            let rel_text = import_rel_display(&rel);

            // Write-ahead step: snapshot + manifest record before touching the target.
            let previous = if existed {
                let previous_path = journal_dir.join(format!("{position}.bak"));
                fs::copy(&out_path, &previous_path)?;
                if let Some(project_dir) = project_dir {
                    BackupManager::snapshot_file(project_dir, &canonical_root, &rel_text)?;
                }
                Some(previous_path)
            } else {
                if let Some(project_dir) = project_dir {
                    BackupManager::record_added_file(project_dir, &canonical_root, &rel_text)?;
                }
                None
            };
            rollback.push(ImportRollbackEntry {
                rel: rel.clone(),
                existed,
                previous,
            });

            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let tmp_path = unique_import_tmp(&out_path);
            let write_result = (|| -> anyhow::Result<()> {
                let mut out_file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp_path)?;
                if let Err(error) = std::io::copy(&mut entry, &mut out_file) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(error.into());
                }
                out_file.sync_all()?;
                drop(out_file);
                fs::rename(&tmp_path, &out_path)?;
                Ok(())
            })();
            if let Err(error) = write_result {
                let _ = fs::remove_file(&tmp_path);
                return Err(error);
            }
            progress(position + 1, total);
        }
        Ok(())
    })();

    match result {
        Ok(()) => {
            let _ = fs::remove_dir_all(&journal_dir);
            Ok(())
        }
        Err(error) => {
            let rollback_errors = rollback_import_entries(&canonical_root, &rollback, project_dir);
            let _ = fs::remove_dir_all(&journal_dir);
            if rollback_errors.is_empty() {
                Err(error)
            } else {
                Err(anyhow::anyhow!(
                    "{error}; откат выполнен не полностью: {}",
                    rollback_errors.join("; ")
                ))
            }
        }
    }
}

fn handle_init(state: &AppState) -> Value {
    let settings = crate::lock_unpoisoned(&state.settings).clone();
    let presets = built_in_presets(&state.paths.models_dir);
    let providers = built_in_providers();
    let machine = check_opus_mt_status(&state.paths.models_dir);

    let mut saved_keys: HashMap<String, bool> = HashMap::new();
    for p in &providers {
        let has_key = settings
            .cloud_keys
            .get(&p.id)
            .map(|k| !k.trim().is_empty())
            .unwrap_or(false);
        saved_keys.insert(p.id.clone(), has_key);
    }

    json!({
        "version": format!("{}-rust", env!("CARGO_PKG_VERSION")),
        "settings": settings.frontend_json(),
        "presets": presets,
        "providers": providers,
        "saved_keys": saved_keys,
        "machine": machine,
        "data_dir": state.paths.data_dir.display().to_string(),
    })
}

fn handle_save_settings(state: &AppState, patch: Value) -> Value {
    let mut st = crate::lock_unpoisoned(&state.settings);
    let data_dir_patch = patch.get("data_dir").and_then(|v| v.as_str()).map(String::from);
    let mut updated = st.clone();
    if let Value::Object(map) = patch {
        let Ok(mut base) = serde_json::to_value(&*st) else {
            return json!({ "ok": false, "error": "Не удалось подготовить настройки к сохранению" });
        };
        if let Value::Object(ref mut base_map) = base {
            for (k, v) in map {
                base_map.insert(k, v);
            }
        }
        match serde_json::from_value::<Settings>(base) {
            Ok(parsed) => updated = parsed,
            Err(e) => return json!({ "ok": false, "error": format!("Некорректный формат настроек: {e}") }),
        }
    }
    let mut anchor_rollback: Option<(PathBuf, Settings)> = None;
    if let Some(new_dd) = &data_dir_patch {
        let anchor_path = KotodamaPaths::resolve(None).settings_path();
        if anchor_path != state.paths.settings_path() {
            let mut anchor_st = Settings::load(&anchor_path);
            let previous_anchor = anchor_st.clone();
            anchor_st.data_dir = new_dd.clone();
            if let Err(error) = anchor_st.save(&anchor_path) {
                return json!({ "ok": false, "error": format!("Не удалось сохранить путь данных: {error}") });
            }
            anchor_rollback = Some((anchor_path, previous_anchor));
        }
    }
    if let Err(error) = updated.save(&state.paths.settings_path()) {
        let rollback_error = anchor_rollback
            .as_ref()
            .and_then(|(path, previous)| previous.save(path).err());
        let suffix = rollback_error
            .map(|e| format!("; путь данных тоже не удалось откатить: {e}"))
            .unwrap_or_default();
        return json!({ "ok": false, "error": format!("Не удалось сохранить настройки: {error}{suffix}") });
    }
    *st = updated;
    json!({ "ok": true, "restart_required": data_dir_patch.is_some() })
}

fn handle_set_api_key(state: &AppState, args: &[Value]) -> Value {
    let provider = arg_str(args, 0).unwrap_or_default();
    let key = arg_str(args, 1).unwrap_or_default();
    let remember = arg_bool(args, 2, true);
    if !built_in_providers().iter().any(|p| p.id == provider) {
        return json!({ "ok": false, "error": "Неизвестный облачный провайдер" });
    }
    let mut st = crate::lock_unpoisoned(&state.settings);
    let saved = if remember && !key.trim().is_empty() {
        let previous = st.clone();
        st.cloud_keys.insert(provider, key.trim().to_string());
        if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
            return json!({ "ok": false, "error": error });
        }
        true
    } else if !remember {
        let previous = st.clone();
        st.cloud_keys.remove(&provider);
        if let Err(error) = persist_settings(&mut st, &state.paths.settings_path(), previous) {
            return json!({ "ok": false, "error": error });
        }
        false
    } else {
        st.cloud_keys.contains_key(&provider)
    };
    json!({ "ok": true, "saved": saved })
}

fn cloud_endpoint_identity(url: &str) -> Option<(String, String, Option<u16>)> {
    let parsed = reqwest::Url::parse(url.trim()).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    Some((parsed.scheme().to_string(), host, parsed.port_or_known_default()))
}

pub(crate) fn validate_cloud_endpoint_url(base_url: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(base_url.trim())
        .map_err(|_| "Некорректный Endpoint URL облачного API".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("Endpoint URL должен быть http/https-адресом без логина и пароля".into());
    }
    if parsed.scheme() == "http" {
        let is_loopback = parsed.host_str().is_some_and(|host| {
            let host = host
                .strip_prefix('[')
                .and_then(|value| value.strip_suffix(']'))
                .unwrap_or(host);
            host.eq_ignore_ascii_case("localhost")
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        });
        if !is_loopback {
            return Err(
                "Небезопасный Endpoint: открытый HTTP разрешён только для localhost. Для удалённого API используйте HTTPS."
                    .into(),
            );
        }
    }
    Ok(())
}

/// A saved key may only be sent to the scheme/host/port of its built-in provider.
/// A custom endpoint remains usable, but it must receive an explicitly entered key.
fn saved_key_allowed_for_endpoint(provider: &str, base_url: &str) -> bool {
    let Some(provider_config) = built_in_providers().into_iter().find(|p| p.id == provider) else {
        return false;
    };
    let (Some(saved), Some(candidate)) = (
        cloud_endpoint_identity(&provider_config.base_url),
        cloud_endpoint_identity(base_url),
    ) else {
        return false;
    };
    saved == candidate
}

pub(crate) fn validate_saved_key_binding(
    settings: &Settings,
    provider: &str,
    base_url: &str,
    explicit_key: &str,
) -> Result<(), String> {
    if !explicit_key.trim().is_empty() {
        return Ok(());
    }
    let has_saved_key = settings
        .cloud_keys
        .get(provider)
        .is_some_and(|key| !key.trim().is_empty());
    if !has_saved_key || saved_key_allowed_for_endpoint(provider, base_url) {
        return Ok(());
    }
    Err(format!(
        "Сохранённый ключ провайдера «{provider}» нельзя отправлять на произвольный Endpoint. \
         Укажите стандартный адрес провайдера или введите ключ вручную для этого адреса."
    ))
}

/// Mirror the cloud part of pipeline::resolve_llm_endpoint so a caller cannot
/// make the pipeline send a saved key to an arbitrary base_url supplied in opts.
fn validate_pipeline_cloud_binding(state: &AppState, opts: &Value) -> Result<(), String> {
    let settings = crate::lock_unpoisoned(&state.settings).clone();
    let mode = opts
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or(&settings.mode);
    if mode != "cloud" {
        return Ok(());
    }
    let provider = opts
        .get("cloud_provider")
        .and_then(Value::as_str)
        .unwrap_or(&settings.cloud_provider);
    let base_url = opts
        .get("cloud_base_url")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(&settings.cloud_base_url);
    validate_cloud_endpoint_url(base_url)?;
    let explicit_key = opts
        .get("api_key")
        .and_then(Value::as_str)
        .unwrap_or("");
    validate_saved_key_binding(&settings, provider, base_url, explicit_key)
}

async fn handle_test_cloud(state: &AppState, args: &[Value]) -> Value {
    let provider_id = arg_str(args, 0).unwrap_or_default();
    let base_url = arg_str(args, 1).unwrap_or_default();
    let model = arg_str(args, 2).unwrap_or_default();
    let mut key = arg_str(args, 3).unwrap_or_default();
    if let Err(error) = validate_cloud_endpoint_url(&base_url) {
        return json!({ "ok": false, "error": error });
    }
    if key.trim().is_empty() {
        let st = crate::lock_unpoisoned(&state.settings);
        if let Err(error) = validate_saved_key_binding(&st, &provider_id, &base_url, &key) {
            return json!({ "ok": false, "error": error });
        }
        key = st.cloud_keys.get(&provider_id).cloned().unwrap_or_default();
    }
    let ep = LlmEndpoint {
        base_url,
        model,
        api_key: key,
    };
    match state.llm_client.test_connection(&ep).await {
        Ok(sample) => json!({ "ok": true, "sample": sample }),
        Err(e) => json!({ "ok": false, "error": e.to_string() }),
    }
}

async fn handle_list_models(state: &AppState, args: &[Value]) -> Value {
    let provider_id = arg_str(args, 0).unwrap_or_default();
    let base_url = arg_str(args, 1).unwrap_or_default();
    let mut key = arg_str(args, 2).unwrap_or_default();
    if let Err(error) = validate_cloud_endpoint_url(&base_url) {
        return json!({ "ok": false, "error": error });
    }
    if key.trim().is_empty() {
        let st = crate::lock_unpoisoned(&state.settings);
        if let Err(error) = validate_saved_key_binding(&st, &provider_id, &base_url, &key) {
            return json!({ "ok": false, "error": error });
        }
        key = st.cloud_keys.get(&provider_id).cloned().unwrap_or_default();
    }
    match state.llm_client.list_models(&base_url, &key).await {
        Ok(models) => json!({ "ok": true, "models": models }),
        Err(e) => json!({ "ok": false, "error": e.to_string() }),
    }
}

fn build_coverage_report(proj: &TranslationProject) -> Value {
    let items: Vec<Value> = proj
        .entries
        .iter()
        .filter(|e| e.translation.trim().is_empty())
        .map(|e| {
            json!({
                "kind": "untranslated",
                "text": e.source,
                "where": e.scene,
                "note": e.speaker.clone().unwrap_or_default(),
            })
        })
        .collect();
    let total = items.len();
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    let date = format!(
        "{:02}.{:02}.{:04} {:02}:{:02}",
        now.day(),
        u8::from(now.month()),
        now.year(),
        now.hour(),
        now.minute()
    );
    json!({
        "total": total,
        "date": date,
        "file": Value::Null,
        "kinds": {
            "untranslated": {
                "title": "Непереведённые строки",
                "about": "Строки проекта без перевода — их можно перевести в «Уточнение перевода»."
            }
        },
        "counts": { "untranslated": total },
        "items": items
    })
}

fn scan_game_ui_images(root: &Path) -> Vec<Value> {
    if !root.is_dir() {
        return Vec::new();
    }
    let keywords = [
        ("start", "Начать"),
        ("new_game", "Новая игра"),
        ("newgame", "Новая игра"),
        ("continue", "Продолжить"),
        ("load", "Загрузить"),
        ("save", "Сохранить"),
        ("options", "Настройки"),
        ("settings", "Настройки"),
        ("config", "Настройки"),
        ("quit", "Выход"),
        ("exit", "Выход"),
        ("back", "Назад"),
    ];
    let mut out = Vec::new();
    for entry in walkdir::WalkDir::new(root).max_depth(5).into_iter().flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
            continue;
        }
        let rel = p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/");
        let rel_low = rel.to_ascii_lowercase();
        // Skip CG art, character sprites, and structural background/frame/bar textures
        if [
            "/characters/", "/cg/", "/scenes/", "/gallery/", "/sprites/", "/actors/", "/enemies/",
            "/tilesets/", "/parallaxes/", "/faces/", "/pictures/", "/gui/bar/", "/gui/scrollbar/",
            "/gui/slider/", "/gui/overlay/", "/gui/phone/scrollbar/", "/gui/phone/slider/",
        ]
        .iter()
        .any(|d| rel_low.contains(d))
        {
            continue;
        }
        let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let stem_low = Path::new(fname)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let tokens: Vec<&str> = stem_low
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|t| !t.is_empty())
            .collect();
        if tokens.iter().any(|t| {
            matches!(
                *t,
                "background" | "bg" | "frame" | "panel" | "border" | "mask" | "shadow" | "overlay" | "thumb" | "bar"
            )
        }) {
            continue;
        }
        let matched = keywords.iter().find(|(k, _)| {
            tokens.iter().any(|t| *t == *k)
                || (k.contains('_') && k.split('_').collect::<Vec<_>>().windows(2).any(|w| tokens.windows(2).any(|tw| tw == w)))
        });
        if let Some((kw, ru_def)) = matched {
            let has_backup = p.with_extension(format!("{ext}.bak")).is_file();
            out.push(json!({
                "name": fname,
                "rel_path": rel,
                "keyword": kw,
                "ru_text": ru_def,
                "has_backup": has_backup
            }));
            if out.len() >= 150 {
                break;
            }
        }
    }
    out
}

fn is_safe_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && !Path::new(rel).components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
}

fn localize_game_ui_images(root: &Path, selected: &[Value]) -> Value {
    if !root.is_dir() {
        return json!({ "ok": false, "error": "Папка игры не найдена" });
    }
    if selected.is_empty() {
        return json!({ "ok": false, "error": "Не выбрано ни одного изображения" });
    }

    let mut manifest_items = Vec::new();
    let mut skipped_webp = 0usize;
    for item in selected {
        let Some(rel) = item.get("rel_path").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(ru_text) = item
            .get("ru_text")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !is_safe_rel_path(rel) {
            continue;
        }
        let img_path = root.join(rel);
        if !img_path.is_file() {
            continue;
        }
        let ext = img_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "webp" {
            skipped_webp += 1;
            continue;
        }
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
            continue;
        }
        let bak_path = img_path.with_extension(format!("{ext}.bak"));
        if !bak_path.is_file() {
            if let Err(e) = fs::copy(&img_path, &bak_path) {
                return json!({
                    "ok": false,
                    "error": format!("Не удалось создать бэкап {}: {e}", img_path.display())
                });
            }
        }
        manifest_items.push(json!({
            "src": bak_path.to_string_lossy().into_owned(),
            "dst": img_path.to_string_lossy().into_owned(),
            "ext": ext,
            "text": ru_text
        }));
    }

    if manifest_items.is_empty() {
        let msg = if skipped_webp > 0 {
            "Формат WebP пока не поддерживается для перерисовки; выберите PNG или JPG кнопки"
        } else {
            "Не найдено подходящих изображений (PNG/JPG) для локализации"
        };
        return json!({ "ok": false, "error": msg });
    }

    let nonce = time::OffsetDateTime::now_utc().unix_timestamp_nanos();
    let manifest_path = std::env::temp_dir().join(format!("kotodama_img_{nonce}.json"));
    if let Err(e) = fs::write(
        &manifest_path,
        serde_json::to_string(&manifest_items).unwrap_or_default(),
    ) {
        return json!({ "ok": false, "error": format!("Ошибка записи временного манифеста: {e}") });
    }

    let ps_script = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Drawing
$items = Get-Content -LiteralPath $env:KOTODAMA_IMG_MANIFEST -Raw -Encoding UTF8 | ConvertFrom-Json
if ($items -isnot [System.Array]) { $items = @($items) }
$okCount = 0
foreach ($it in $items) {
    $src = [string]$it.src
    $dst = [string]$it.dst
    $ext = ([string]$it.ext).ToLowerInvariant()
    $txt = [string]$it.text
    if (-not (Test-Path -LiteralPath $src) -or [string]::IsNullOrWhiteSpace($txt)) { continue }
    $fs = [System.IO.File]::OpenRead($src)
    $orig = [System.Drawing.Image]::FromStream($fs)
    $bmp = New-Object System.Drawing.Bitmap($orig.Width, $orig.Height, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $orig.Dispose()
    $fs.Dispose()
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try {
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
        $srcImg = [System.Drawing.Image]::FromFile($src)
        $g.DrawImage($srcImg, 0, 0, $bmp.Width, $bmp.Height)
        $srcImg.Dispose()

        $w = [float]$bmp.Width
        $h = [float]$bmp.Height
        $pw = [Math]::Max(36.0, $w * 0.88)
        $ph = [Math]::Max(20.0, $h * 0.62)
        $px = ($w - $pw) / 2.0
        $py = ($h - $ph) / 2.0
        $rect = New-Object System.Drawing.RectangleF($px, $py, $pw, $ph)

        $bgBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(218, 15, 18, 30))
        $pen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(190, 130, 100, 255), [Math]::Max(1.0, $h * 0.03))
        $g.FillRectangle($bgBrush, $rect)
        $g.DrawRectangle($pen, $px, $py, $pw, $ph)
        $bgBrush.Dispose()
        $pen.Dispose()

        $sf = New-Object System.Drawing.StringFormat
        $sf.Alignment = [System.Drawing.StringAlignment]::Center
        $sf.LineAlignment = [System.Drawing.StringAlignment]::Center
        $sf.Trimming = [System.Drawing.StringTrimming]::EllipsisWord

        $fontSize = [Math]::Max(9.0, [Math]::Min($ph * 0.56, $pw / [Math]::Max(2.0, $txt.Length * 0.68)))
        $font = New-Object System.Drawing.Font("Segoe UI", [float]$fontSize, [System.Drawing.FontStyle]::Bold, [System.Drawing.GraphicsUnit]::Pixel)
        $fgBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 245, 247, 255))
        $g.DrawString($txt, $font, $fgBrush, $rect, $sf)
        $fgBrush.Dispose()
        $font.Dispose()
        $sf.Dispose()

        $tmpOut = "$dst.koto_tmp"
        $fmt = if ($ext -eq "png") { [System.Drawing.Imaging.ImageFormat]::Png } else { [System.Drawing.Imaging.ImageFormat]::Jpeg }
        $bmp.Save($tmpOut, $fmt)
        [System.IO.File]::Copy($tmpOut, $dst, $true)
        Remove-Item -LiteralPath $tmpOut -Force -ErrorAction SilentlyContinue
        $okCount++
    } finally {
        $g.Dispose()
        $bmp.Dispose()
    }
}
Write-Output "KOTO_OK:$okCount"
"#;

    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", ps_script])
        .env("KOTODAMA_IMG_MANIFEST", &manifest_path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let res = cmd.output();
    let _ = fs::remove_file(&manifest_path);

    match res {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let done_count = stdout
                .lines()
                .find_map(|l| l.strip_prefix("KOTO_OK:"))
                .and_then(|n| n.trim().parse::<usize>().ok())
                .unwrap_or(manifest_items.len());
            let extra = if skipped_webp > 0 {
                format!(" (пропущено WebP: {skipped_webp})")
            } else {
                String::new()
            };
            json!({
                "ok": true,
                "count": done_count,
                "message": format!("Локализовано кнопок: {done_count}{extra}. Оригиналы сохранены в .bak")
            })
        }
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            json!({
                "ok": false,
                "error": format!("Ошибка обработки изображений: {}", if err.is_empty() { "неизвестная ошибка GDI+".to_string() } else { err })
            })
        }
        Err(e) => json!({ "ok": false, "error": format!("Не удалось запустить обработчик изображений: {e}") }),
    }
}

fn restore_game_ui_images(root: &Path) -> Value {
    if !root.is_dir() {
        return json!({ "ok": false, "error": "Папка игры не найдена" });
    }
    let mut restored = 0usize;
    let mut errors = Vec::new();
    for entry in walkdir::WalkDir::new(root).max_depth(5).into_iter().flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let low = name.to_ascii_lowercase();
        let is_img_bak = low.ends_with(".png.bak")
            || low.ends_with(".jpg.bak")
            || low.ends_with(".jpeg.bak")
            || low.ends_with(".webp.bak");
        if !is_img_bak {
            continue;
        }
        let orig_name = &name[..name.len() - 4];
        let orig_path = p.with_file_name(orig_name);
        match fs::copy(p, &orig_path) {
            Ok(_) => {
                let _ = fs::remove_file(p);
                restored += 1;
            }
            Err(e) => errors.push(format!("{orig_name}: {e}")),
        }
    }
    if !errors.is_empty() && restored == 0 {
        return json!({ "ok": false, "error": errors.join("; ") });
    }
    let message = if restored == 0 {
        "Резервные копии UI-кнопок (.bak) не найдены".to_string()
    } else {
        format!("Восстановлено оригинальных кнопок: {restored}")
    };
    json!({ "ok": true, "restored": restored, "message": message })
}

fn handle_download_local(app: AppHandle, state: &AppState, args: &[Value]) -> Value {
    let preset_id = arg_str(args, 0).unwrap_or_default();
    let presets = built_in_presets(&state.paths.models_dir);
    let Some(preset) = presets.into_iter().find(|p| p.id == preset_id) else {
        return json!({ "ok": false, "error": format!("Неизвестный пресет: {preset_id}") });
    };
    let Some(download_guard) = state.try_begin_download() else {
        return json!({
            "ok": false,
            "busy": true,
            "error": "Загрузка модели уже выполняется. Дождитесь её завершения."
        });
    };
    let gguf_dir = state.paths.models_dir.join("gguf");
    let final_path = gguf_dir.join(&preset.filename);
    let part_path = gguf_dir.join(format!("{}.part", preset.filename));
    let log_path = state.paths.logs_dir.join("kotodama.log").display().to_string();
    let task_key = format!("local:{}", preset.id);
    let cancel = state.download_cancel_flag.clone();
    cancel.store(false, Ordering::SeqCst);

    tauri::async_runtime::spawn(async move {
        let _download_guard = download_guard;
        let _ = fs::create_dir_all(&gguf_dir);
        let mut existing = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
        let client = reqwest::Client::builder()
            .user_agent("Kotodama/5.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let mut req = client.get(&preset.url);
        if existing > 0 {
            req = req.header("Range", format!("bytes={existing}-"));
        }
        let mut send_err: Option<String> = None;
        let mut resp_opt = match req.send().await {
            Ok(r) => Some(r),
            Err(e) => {
                send_err = Some(e.to_string());
                None
            }
        };
        if let Some(ref resp) = resp_opt
            && resp.status().as_u16() == 416
        {
            // Check remote file length via HEAD before deleting: partial may already be complete
            let remote_len = client
                .head(&preset.url)
                .send()
                .await
                .ok()
                .and_then(|r| r.content_length())
                .unwrap_or(0);
            if remote_len > 0 && existing >= remote_len {
                if let Err(error) = verify_model_sha256(&part_path, &preset.sha256) {
                    let _ = fs::remove_file(&part_path);
                    emit_event(&app, json!({
                        "type": "download",
                        "task": task_key,
                        "urls": [&preset.url],
                        "log": log_path,
                        "error": format!("Скачанный файл не прошёл проверку SHA-256: {error}")
                    }));
                    return;
                }
                if fs::rename(&part_path, &final_path).is_ok() {
                    emit_event(&app, json!({
                        "type": "download",
                        "task": task_key,
                        "fraction": 1.0,
                        "done": true,
                        "message": format!("Модель {} готова!", preset.title)
                    }));
                    return;
                }
            }
            let _ = fs::remove_file(&part_path);
            existing = 0;
            resp_opt = match client.get(&preset.url).send().await {
                Ok(r) => Some(r),
                Err(e) => {
                    send_err = Some(e.to_string());
                    None
                }
            };
        }
        match resp_opt {
            Some(mut resp) if resp.status().is_success() => {
                let is_partial = resp.status().as_u16() == 206;
                let base_offset = if is_partial { existing } else { 0 };
                let content_len = resp.content_length().unwrap_or(0);
                let total = if content_len > 0 { content_len + base_offset } else { 0 };
                if let Ok(mut file) = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .append(is_partial)
                    .truncate(!is_partial)
                    .open(&part_path)
                {
                    let mut downloaded = base_offset;
                    let mut last_emit = std::time::Instant::now();
                    let mut stream_err: Option<String> = None;
                    loop {
                        if cancel.load(Ordering::SeqCst) {
                            let _ = file.flush();
                            emit_event(&app, json!({
                                "type": "download",
                                "task": task_key,
                                "cancelled": true,
                                "partial": downloaded,
                                "urls": [&preset.url],
                                "log": &log_path,
                                "error": "Загрузка остановлена пользователем"
                            }));
                            return;
                        }
                        match resp.chunk().await {
                            Ok(Some(chunk)) => {
                                if file.write_all(&chunk).is_err() {
                                    emit_event(&app, json!({
                                        "type": "download",
                                        "task": task_key,
                                        "partial": downloaded,
                                        "urls": [&preset.url],
                                        "log": &log_path,
                                        "error": "Ошибка записи файла на диск"
                                    }));
                                    return;
                                }
                                downloaded += chunk.len() as u64;
                                if last_emit.elapsed().as_millis() >= 250 || (total > 0 && downloaded >= total) {
                                    last_emit = std::time::Instant::now();
                                    let frac = if total > 0 { (downloaded as f64 / total as f64).clamp(0.0, 1.0) } else { 0.0 };
                                    let dl_gb = downloaded as f64 / 1_073_741_824.0;
                                    let tot_gb = total as f64 / 1_073_741_824.0;
                                    emit_event(&app, json!({
                                        "type": "download",
                                        "task": task_key,
                                        "fraction": frac,
                                        "done": false,
                                        "message": if total > 0 {
                                            format!("{dl_gb:.2} / {tot_gb:.2} ГБ ({:.0}%)", frac * 100.0)
                                        } else {
                                            format!("{dl_gb:.2} ГБ...")
                                        }
                                    }));
                                }
                            }
                            Ok(None) => break,
                            Err(e) => {
                                stream_err = Some(e.to_string());
                                break;
                            }
                        }
                    }
                    let _ = file.flush();
                    drop(file);
                    let complete = stream_err.is_none() && (total == 0 || downloaded >= total) && downloaded > 0;
                    let magic_ok = if complete {
                        let mut magic = [0u8; 4];
                        fs::File::open(&part_path)
                            .and_then(|mut f| f.read_exact(&mut magic).map(|_| magic))
                            .map(|m| &m == b"GGUF")
                            .unwrap_or(false)
                    } else {
                        false
                    };
                    if complete && !magic_ok {
                        emit_event(&app, json!({
                            "type": "download",
                            "task": task_key,
                            "partial": downloaded,
                            "urls": [&preset.url],
                            "log": log_path,
                            "error": "Скачанный файл повреждён (нет сигнатуры GGUF). Удалите .part и попробуйте снова."
                        }));
                        return;
                    }
                    if complete
                        && let Err(error) = verify_model_sha256(&part_path, &preset.sha256)
                    {
                        let _ = fs::remove_file(&part_path);
                        emit_event(&app, json!({
                            "type": "download",
                            "task": task_key,
                            "urls": [&preset.url],
                            "log": log_path,
                            "error": format!("Скачанный файл не прошёл проверку SHA-256: {error}")
                        }));
                        return;
                    }
                    if complete && fs::rename(&part_path, &final_path).is_ok() {
                        emit_event(&app, json!({
                            "type": "download",
                            "task": task_key,
                            "fraction": 1.0,
                            "done": true,
                            "message": format!("Модель {} скачана!", preset.title)
                        }));
                        return;
                    }
                    if let Some(err) = stream_err {
                        emit_event(&app, json!({
                            "type": "download",
                            "task": task_key,
                            "partial": downloaded,
                            "urls": [&preset.url],
                            "log": log_path,
                            "error": format!("Обрыв загрузки ({err}). Нажмите «Продолжить» для докачки.")
                        }));
                        return;
                    }
                }
            }
            Some(resp) => {
                let status = resp.status();
                emit_event(&app, json!({
                    "type": "download",
                    "task": task_key,
                    "urls": [&preset.url],
                    "log": log_path,
                    "error": format!(
                        "Не удалось скачать модель: сервер ответил HTTP {status}. Ссылка модели устарела или недоступна — обновите Kotodama или скачайте файл вручную."
                    )
                }));
                return;
            }
            None => {
                let why = send_err.unwrap_or_else(|| "нет соединения с сервером".to_string());
                emit_event(&app, json!({
                    "type": "download",
                    "task": task_key,
                    "urls": [&preset.url],
                    "log": log_path,
                    "error": format!("Не удалось подключиться к серверу модели: {why}")
                }));
                return;
            }
        }
        let partial = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
        emit_event(&app, json!({
            "type": "download",
            "task": task_key,
            "partial": partial,
            "urls": [&preset.url],
            "log": log_path,
            "error": "Не удалось скачать модель. Проверьте интернет или скачайте вручную."
        }));
    });

    json!({ "ok": true })
}

fn handle_download_machine(app: AppHandle, state: &AppState) -> Value {
    let Some(download_guard) = state.try_begin_download() else {
        return json!({
            "ok": false,
            "busy": true,
            "error": "Загрузка модели уже выполняется. Дождитесь её завершения."
        });
    };
    let target_dir = state.paths.models_dir.join("opus-mt-en-ru-onnx");
    let cancel = state.download_cancel_flag.clone();
    cancel.store(false, Ordering::SeqCst);

    tauri::async_runtime::spawn(async move {
        let _download_guard = download_guard;
        let _ = fs::create_dir_all(&target_dir);
        let client = reqwest::Client::new();
        let specs = opus_mt_onnx_specs();
        let total_files = specs.len();

        for (idx, (fname, url, expected_sha256)) in specs.into_iter().enumerate() {
            let dst = target_dir.join(fname);
            if dst.is_file() && fs::metadata(&dst).map(|m| m.len()).unwrap_or(0) > 1024 {
                if let Err(error) = verify_model_sha256(&dst, expected_sha256) {
                    emit_event(&app, json!({
                        "type": "download",
                        "task": "machine",
                        "error": format!(
                            "Файл {fname} не прошёл проверку SHA-256: {error} Удалите его и повторите загрузку."
                        )
                    }));
                    return;
                }
                continue;
            }
            let tmp = target_dir.join(format!("{fname}.part"));
            match client.get(url).send().await {
                Ok(mut resp) if resp.status().is_success() => {
                    let f_total = resp.content_length().unwrap_or(0);
                    let mut file = match OpenOptions::new().create(true).write(true).truncate(true).open(&tmp) {
                        Ok(f) => f,
                        Err(e) => {
                            emit_event(&app, json!({
                                "type": "download",
                                "task": "machine",
                                "error": format!("Ошибка создания файла {fname}: {e}")
                            }));
                            return;
                        }
                    };
                    let mut done = 0u64;
                    let mut last_emit = std::time::Instant::now();
                    let mut stream_err: Option<String> = None;
                    loop {
                        if cancel.load(Ordering::SeqCst) {
                            emit_event(&app, json!({
                                "type": "download",
                                "task": "machine",
                                "cancelled": true,
                                "error": "Отменено"
                            }));
                            return;
                        }
                        match resp.chunk().await {
                            Ok(Some(chunk)) => {
                                if file.write_all(&chunk).is_err() {
                                    emit_event(&app, json!({
                                        "type": "download",
                                        "task": "machine",
                                        "error": "Ошибка записи файла"
                                    }));
                                    return;
                                }
                                done += chunk.len() as u64;
                                if last_emit.elapsed().as_millis() >= 200 || (f_total > 0 && done >= f_total) {
                                    last_emit = std::time::Instant::now();
                                    let file_frac = if f_total > 0 { done as f64 / f_total as f64 } else { 0.0 };
                                    let overall = ((idx as f64 + file_frac) / total_files.max(1) as f64).clamp(0.0, 1.0);
                                    emit_event(&app, json!({
                                        "type": "download",
                                        "task": "machine",
                                        "fraction": overall,
                                        "done": false,
                                        "message": format!("OPUS-MT ({}/{total_files}): {fname} ({:.0}%)", idx + 1, file_frac * 100.0)
                                    }));
                                }
                            }
                            Ok(None) => break,
                            Err(e) => {
                                stream_err = Some(e.to_string());
                                break;
                            }
                        }
                    }
                    let _ = file.flush();
                    drop(file);
                    if let Some(err) = stream_err {
                        emit_event(&app, json!({
                            "type": "download",
                            "task": "machine",
                            "error": format!("Обрыв загрузки {fname}: {err}")
                        }));
                        return;
                    }
                    if f_total > 0 && done < f_total {
                        emit_event(&app, json!({
                            "type": "download",
                            "task": "machine",
                            "error": format!("Файл {fname} загружен не полностью ({done}/{f_total})")
                        }));
                        return;
                    }
                    if let Err(error) = verify_model_sha256(&tmp, expected_sha256) {
                        let _ = fs::remove_file(&tmp);
                        emit_event(&app, json!({
                            "type": "download",
                            "task": "machine",
                            "error": format!("Файл {fname} не прошёл проверку SHA-256: {error}")
                        }));
                        return;
                    }
                    if let Err(e) = fs::rename(&tmp, &dst) {
                        emit_event(&app, json!({
                            "type": "download",
                            "task": "machine",
                            "error": format!("Ошибка сохранения {fname}: {e}")
                        }));
                        return;
                    }
                }
                _ => {
                    emit_event(&app, json!({
                        "type": "download",
                        "task": "machine",
                        "error": format!("Не удалось скачать {fname}")
                    }));
                    return;
                }
            }
        }
        emit_event(&app, json!({
            "type": "download",
            "task": "machine",
            "fraction": 1.0,
            "done": true,
            "message": "Машинный переводчик (OPUS-MT EN→RU) скачан!"
        }));
    });

    json!({ "ok": true })
}

pub(crate) async fn handle_overlay_start(state: &AppState) -> Value {
    let st = crate::lock_unpoisoned(&state.settings).clone();
    let effective_mode = if st.live_mode == "auto" {
        st.mode.as_str()
    } else {
        st.live_mode.as_str()
    };
    if effective_mode == "cloud" {
        if let Err(error) = validate_cloud_endpoint_url(&st.cloud_base_url) {
            return json!({ "ok": false, "error": error });
        }
        if let Err(error) =
            validate_saved_key_binding(&st, &st.cloud_provider, &st.cloud_base_url, "")
        {
            return json!({ "ok": false, "error": error });
        }
    }

    let translator: LiveTranslateFn = if effective_mode == "machine" {
        let mt = match OpusMtTranslator::load(&state.paths.models_dir, &state.paths.resources_dir) {
            Ok(mt) => std::sync::Arc::new(std::sync::Mutex::new(mt)),
            Err(e) => return json!({ "ok": false, "error": e.to_string() }),
        };
        std::sync::Arc::new(move |src: &str| {
            mt.lock()
                .map_err(|_| "MT lock error".to_string())?
                .translate_line(src)
                .map_err(|e| e.to_string())
        })
    } else {
        let opts = json!({ "mode": if effective_mode == "cloud" { "cloud" } else { "local" } });
        let ep = match resolve_llm_endpoint(state, &opts).await {
            Ok(ep) => ep,
            Err(e) => return json!({ "ok": false, "error": e.to_string() }),
        };
        let styles = crate::lock_unpoisoned(&state.active_styles).clone();
        let sys = build_translation_system_prompt(&styles, state.age_rating(), &[]);
        let client = state.llm_client.clone();
        let rt_handle = tokio::runtime::Handle::current();
        std::sync::Arc::new(move |src: &str| {
            rt_handle
                .block_on(client.chat(&ep, &sys, src, 256))
                .map_err(|e| e.to_string())
        })
    };

    state
        .live_overlay
        .start(
            st.live_interval,
            st.live_opacity,
            st.live_font_scale,
            translator,
            live_hotkeys_from_settings(&st),
            state.paths.resources_dir.clone(),
        );
    json!({ "ok": true })
}

fn live_hotkeys_from_settings(st: &Settings) -> [Hotkey; 3] {
    let configured = [
        st.live_hotkey_toggle.as_str(),
        st.live_hotkey_now.as_str(),
        st.live_hotkey_region.as_str(),
    ];
    let mut out = DEFAULT_HOTKEYS;
    for (slot, value) in out.iter_mut().zip(configured) {
        if let Ok(parsed) = Hotkey::parse(value) {
            *slot = parsed;
        }
    }
    out
}

fn set_overlay_hotkeys(state: &AppState, patch: &Value) -> Result<Value, String> {
    let mut st = state.settings.lock().map_err(|_| "Не удалось получить настройки".to_string())?;
    let actions = ["toggle", "now", "region"];
    let mut labels = [
        st.live_hotkey_toggle.clone(),
        st.live_hotkey_now.clone(),
        st.live_hotkey_region.clone(),
    ];
    for (i, action) in actions.iter().enumerate() {
        if let Some(value) = patch
            .get(*action)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            labels[i] = value.to_string();
        }
    }
    let mut specs = DEFAULT_HOTKEYS;
    for i in 0..3 {
        specs[i] = Hotkey::parse(&labels[i])?;
        labels[i] = specs[i].label();
    }
    if specs[0] == specs[1] || specs[0] == specs[2] || specs[1] == specs[2] {
        return Err("Одно и то же сочетание назначено нескольким действиям. Выберите разные.".into());
    }
    let previous = st.clone();
    st.live_hotkey_toggle = labels[0].clone();
    st.live_hotkey_now = labels[1].clone();
    st.live_hotkey_region = labels[2].clone();
    persist_settings(&mut st, &state.paths.settings_path(), previous)?;
    Ok(json!({
        "ok": true,
        "hotkeys": {
            "toggle": labels[0],
            "now": labels[1],
            "region": labels[2],
        }
    }))
}

fn handle_play_game(args: &[Value]) -> Value {
    let path = PathBuf::from(arg_str(args, 0).unwrap_or_default());
    if !path.is_dir() {
        return json!({ "ok": false, "error": "Папка игры не найдена" });
    }
    let game_root = match path.canonicalize() {
        Ok(root) => root,
        Err(_) => return json!({ "ok": false, "error": "Папка игры недоступна" }),
    };
    // Prefer the main game executable: the one matching the game folder name.
    let folder_name = game_root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if let Ok(entries) = fs::read_dir(&game_root) {
        let candidates: Vec<(PathBuf, PathBuf)> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|x| x.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                    && {
                        let n = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                        !n.contains("unins") && !n.contains("crash") && !n.contains("setup")
                    }
            })
            .filter_map(|p| {
                let canonical = p.canonicalize().ok()?;
                // The executable must still be a regular file directly inside the
                // canonical game directory, not a link elsewhere.
                if canonical.is_file() && canonical.parent() == Some(game_root.as_path()) {
                    Some((p, canonical))
                } else {
                    None
                }
            })
            .collect();
        let ordered = candidates
            .iter()
            .filter(|(_, canonical)| canonical.file_stem().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()).as_deref() == Some(folder_name.as_str()))
            .chain(candidates.iter().filter(|(_, canonical)| canonical.file_stem().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()).as_deref() != Some(folder_name.as_str())))
            .collect::<Vec<_>>();
        for (_, executable) in ordered {
            if Command::new(executable).current_dir(&game_root).spawn().is_ok() {
                return json!({ "ok": true });
            }
        }
    }
    open_in_shell(&game_root.display().to_string())
}

fn handle_models_overview(state: &AppState) -> Value {
    let tm_bytes = fs::metadata(state.paths.tm_db_path())
        .map(|m| m.len())
        .unwrap_or(0);
    let machine = check_opus_mt_status(&state.paths.models_dir);
    let mut items = vec![json!({
        "kind": "machine",
        "id": "opus-mt",
        "title": "Машинный перевод (OPUS-MT EN→RU)",
        "installed": machine.installed,
        "bytes": machine.size_mb * 1_048_576,
        "download_gb": (machine.download_mb as f64) / 1024.0,
    })];
    for p in built_in_presets(&state.paths.models_dir) {
        items.push(json!({
            "kind": "local",
            "id": p.id,
            "title": p.title,
            "installed": p.installed,
            "bytes": p.bytes,
            "download_gb": p.size_gb,
        }));
    }
    json!({
        "ok": true,
        "data_dir": state.paths.data_dir.display().to_string(),
        "memory_bytes": tm_bytes,
        "items": items,
    })
}

fn handle_models_disk_list(state: &AppState) -> Value {
    let gguf_dir = state.paths.models_dir.join("gguf");
    let mut files = Vec::new();
    let mut total_bytes = 0u64;
    if let Ok(entries) = fs::read_dir(&gguf_dir) {
        for entry in entries.flatten() {
            let p: PathBuf = entry.path();
            if p.is_file() {
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
                let size_bytes = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                total_bytes += size_bytes;
                let size_gb = format!("{:.1}", size_bytes as f64 / 1_000_000_000.0);
                let partial = name.ends_with(".part");
                files.push(json!({
                    "name": name,
                    "bytes": size_bytes,
                    "size_gb": size_gb,
                    "partial": partial
                }));
            }
        }
    }
    let total_gb = format!("{:.1}", total_bytes as f64 / 1_000_000_000.0);
    json!({ "ok": true, "files": files.clone(), "total_gb": total_gb, "models": files })
}

fn handle_models_disk_delete(state: &AppState, args: &[Value]) -> Value {
    let filename = if args.len() >= 2 {
        let kind = arg_str(args, 0).unwrap_or_default();
        let id = arg_str(args, 1).unwrap_or_default();
        if kind == "machine" {
            let onnx_dir = state.paths.models_dir.join("opus-mt-en-ru-onnx");
            if onnx_dir.is_dir() {
                let _ = fs::remove_dir_all(&onnx_dir);
            }
            return json!({ "ok": true, "message": "Машинный переводчик удалён с диска" });
        } else if kind == "local" {
            built_in_presets(&state.paths.models_dir)
                .into_iter()
                .find(|p| p.id == id)
                .map(|p| p.filename)
                .unwrap_or(id)
        } else {
            return json!({ "ok": false, "error": "Удаление этого типа модели не поддерживается" });
        }
    } else {
        arg_str(args, 0).unwrap_or_default()
    };
    if filename.is_empty() || filename.contains('/') || filename.contains('\\') || filename.contains("..") {
        return json!({ "ok": false, "error": "Недопустимое имя файла" });
    }
    let target = state.paths.models_dir.join("gguf").join(&filename);
    match fs::remove_file(&target) {
        Ok(_) => json!({ "ok": true, "message": format!("Файл «{filename}» удалён") }),
        Err(e) => json!({ "ok": false, "error": e.to_string() }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_ui_images_ignores_backgrounds_and_cg_art() {
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("kotodama_ui_scan_{uniq}"));
        fs::create_dir_all(root.join("game/gui/button")).unwrap();
        fs::create_dir_all(root.join("game/images")).unwrap();

        fs::write(root.join("game/gui/button/choice_idle_background.png"), b"png").unwrap();
        fs::write(root.join("game/gui/button/quick_idle_background.png"), b"png").unwrap();
        fs::write(root.join("game/images/boardstart.jpg"), b"jpg").unwrap();
        fs::write(root.join("game/gui/button/btn_back.png"), b"png").unwrap();
        fs::write(root.join("game/gui/button/start_idle.png"), b"png").unwrap();
        fs::write(root.join("game/gui/button/new_game.png"), b"png").unwrap();

        let found = scan_game_ui_images(&root);
        let _ = fs::remove_dir_all(&root);

        let names: Vec<&str> = found
            .iter()
            .filter_map(|v| v.get("name").and_then(|x| x.as_str()))
            .collect();
        assert!(!names.contains(&"choice_idle_background.png"), "{names:?}");
        assert!(!names.contains(&"quick_idle_background.png"), "{names:?}");
        assert!(!names.contains(&"boardstart.jpg"), "{names:?}");
        assert!(names.contains(&"btn_back.png"), "{names:?}");
        assert!(names.contains(&"start_idle.png"), "{names:?}");
        assert!(names.contains(&"new_game.png"), "{names:?}");
    }

    fn unique_test_dir(tag: &str) -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "kotodama_{tag}_{}_{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn write_test_zip(zip_path: &Path, files: &[(&str, &[u8])]) {
        let file = fs::File::create(zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in files {
            writer.start_file(*name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn import_paths_reject_traversal_ads_devices_and_trailing_aliases() {
        assert!(validate_import_relative(Path::new("BepInEx/plugins/Mod.dll")).is_ok());
        for bad in ["../outside.txt", "a:stream", "CON.txt", "dir/trailing. ", "/abs.txt"] {
            assert!(
                validate_import_relative(Path::new(bad)).is_err(),
                "path should be rejected: {bad:?}"
            );
        }
    }

    #[test]
    fn engine_scripts_and_packages_are_classified_as_code() {
        for name in [
            "game/script.rpy",
            "game/script.rpyc",
            "game/plugin.py",
            "game/plugin.gd",
            "game/plugin.gdc",
            "game/data.pck",
            "game/data.pak",
            "content/asset.uasset",
        ] {
            assert!(
                has_dangerous_extension(Path::new(name)),
                "engine-executed file should be classified as risky: {name}"
            );
        }
    }

    #[test]
    fn staged_import_snapshot_isolated_from_changes_to_original_zip() {
        let root = unique_test_dir("import_stage");
        let zip_path = root.join("patch.zip");
        write_test_zip(&zip_path, &[("original.txt", b"from staged snapshot")]);
        let (staged, plan, expected_sha) = stage_import_archive(&zip_path).unwrap();
        assert!(plan.executables.is_empty());
        assert_eq!(sha256_file(&staged.path).unwrap(), expected_sha);
        let staged_dir = staged.dir.clone();

        // Replacing the source path after confirmation must not change the install.
        write_test_zip(&zip_path, &[("replacement.txt", b"swapped after staging")]);
        let game = root.join("game");
        fs::create_dir_all(&game).unwrap();
        install_import_archive(
            &staged.path,
            &game,
            None,
            true,
            Some(&expected_sha),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(
            fs::read(game.join("original.txt")).unwrap(),
            b"from staged snapshot"
        );
        assert!(!game.join("replacement.txt").exists());
        drop(staged);
        assert!(!staged_dir.exists(), "the staging directory must be cleaned up");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn patch_import_classifies_executables_and_requires_opt_in() {
        let root = unique_test_dir("import_exec");
        let zip_path = root.join("patch.zip");
        write_test_zip(
            &zip_path,
            &[
                ("BepInEx/plugins/Mod.dll", b"MZfake dll"),
                ("payload.txt", b"MZ disguised executable"),
                ("README_RUS.txt", b"localization notes"),
                ("data.txt", b"ordinary data"),
            ],
        );
        let plan = inspect_import_archive(&zip_path).unwrap();
        assert!(plan.executables.contains(&"BepInEx/plugins/Mod.dll".to_string()));
        assert!(plan.executables.contains(&"payload.txt".to_string()));
        assert!(!plan.executables.contains(&"data.txt".to_string()));

        let game = root.join("game");
        fs::create_dir_all(&game).unwrap();
        let error =
            install_import_archive(&zip_path, &game, None, false, None, |_, _| {}).unwrap_err();
        assert!(error.to_string().contains("исполняемые"));
        assert!(!game.join("BepInEx/plugins/Mod.dll").exists());
        assert!(!game.join("payload.txt").exists());

        // The explicit opt-in keeps the legitimate Unity/BepInEx patch flow available.
        install_import_archive(&zip_path, &game, None, true, None, |_, _| {}).unwrap();
        assert!(game.join("BepInEx/plugins/Mod.dll").is_file());
        assert_eq!(fs::read(game.join("data.txt")).unwrap(), b"ordinary data");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn patch_import_rolls_back_and_journals_each_write_before_writing() {
        let root = unique_test_dir("import_tx");
        let game = root.join("game");
        let project = root.join("proj");
        fs::create_dir_all(game.join("blocked")).unwrap();
        fs::write(game.join("replace.txt"), b"original").unwrap();
        let zip_path = root.join("patch.zip");
        write_test_zip(
            &zip_path,
            &[
                ("replace.txt", b"replacement"),
                ("new.txt", b"brand new"),
                ("blocked", b"cannot replace a directory"),
            ],
        );

        let canonical_game = game.canonicalize().unwrap();
        let mut saw_write_ahead_manifest = false;
        let error =
            install_import_archive(&zip_path, &game, Some(&project), true, None, |done, _| {
                if done == 2 {
                    let manifest =
                        BackupManager::try_load_manifest(&project, &canonical_game).unwrap();
                    saw_write_ahead_manifest = manifest
                        .modified_files
                        .iter()
                        .any(|rel| rel == "replace.txt")
                        && manifest
                            .added_files
                            .iter()
                            .any(|rel| rel == "new.txt");
                }
            })
            .unwrap_err();
        assert!(!error.to_string().is_empty());
        assert_eq!(fs::read(game.join("replace.txt")).unwrap(), b"original");
        assert!(!game.join("new.txt").exists());
        assert!(game.join("blocked").is_dir());
        assert!(
            saw_write_ahead_manifest,
            "both paths must be in the manifest before the failing third file starts"
        );

        let manifest = BackupManager::try_load_manifest(&project, &canonical_game).unwrap();
        assert!(manifest.modified_files.contains(&"replace.txt".to_string()));
        assert!(
            !manifest.added_files.contains(&"new.txt".to_string()),
            "a rolled-back new file must not stay marked as Kotodama-created"
        );
        assert!(
            BackupManager::backup_root(&project)
                .join("files/replace.txt")
                .is_file(),
            "the pre-import snapshot must survive rollback for a later restore"
        );

        // Removing the obstacle lets the same archive complete after the rollback.
        fs::remove_dir(game.join("blocked")).unwrap();
        install_import_archive(&zip_path, &game, Some(&project), true, None, |_, _| {}).unwrap();
        assert_eq!(fs::read(game.join("replace.txt")).unwrap(), b"replacement");
        assert_eq!(fs::read(game.join("new.txt")).unwrap(), b"brand new");
        assert_eq!(fs::read(game.join("blocked")).unwrap(), b"cannot replace a directory");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn open_url_accepts_only_http_and_https() {
        assert_eq!(
            validated_http_url(" https://example.com/release ").unwrap(),
            "https://example.com/release"
        );
        assert!(validated_http_url("http://example.com/help").is_ok());
        for bad in [
            "file:///C:/Windows/System32/calc.exe",
            "javascript:alert(1)",
            "ms-settings:privacy",
            "https://user:password@example.com/",
        ] {
            assert!(validated_http_url(bad).is_err(), "URL should be rejected: {bad}");
        }
    }

    #[test]
    fn open_file_rejects_executables_and_disguised_binaries() {
        let root = unique_test_dir("open_file");
        fs::write(root.join("report.csv"), b"id,text\n1,hello\n").unwrap();
        fs::write(root.join("run.bat"), b"@echo off\ncalc.exe\n").unwrap();
        fs::write(root.join("disguised.txt"), b"MZ fake executable").unwrap();
        assert!(validate_open_file_target(root.join("report.csv").to_str().unwrap()).is_ok());
        assert!(validate_open_file_target(root.to_str().unwrap()).is_ok());
        assert!(validate_open_file_target(root.join("run.bat").to_str().unwrap()).is_err());
        assert!(validate_open_file_target(root.join("disguised.txt").to_str().unwrap()).is_err());
        assert!(validate_open_file_target(root.join("missing.txt").to_str().unwrap()).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn saved_api_key_is_bound_to_its_builtin_endpoint() {
        let mut settings = Settings::default();
        settings
            .cloud_keys
            .insert("deepseek".into(), "saved-secret".into());
        assert!(saved_key_allowed_for_endpoint("deepseek", "https://api.deepseek.com/v1"));
        assert!(saved_key_allowed_for_endpoint("deepseek", "https://api.deepseek.com/"));
        assert!(!saved_key_allowed_for_endpoint("deepseek", "https://evil.example/v1"));
        assert!(!saved_key_allowed_for_endpoint("deepseek", "http://api.deepseek.com/v1"));
        assert!(!saved_key_allowed_for_endpoint("deepseek", "http://api.deepseek.com:443/v1"));
        assert!(!saved_key_allowed_for_endpoint("deepseek", "https://api.deepseek.com:8443/v1"));
        assert!(!saved_key_allowed_for_endpoint("unknown", "https://api.deepseek.com/v1"));

        assert!(
            validate_saved_key_binding(&settings, "deepseek", "https://api.deepseek.com/v1", "")
                .is_ok()
        );
        assert!(
            validate_saved_key_binding(&settings, "deepseek", "https://evil.example/v1", "")
                .is_err()
        );
        // An explicitly entered ephemeral key can still be used with a custom endpoint.
        assert!(
            validate_saved_key_binding(
                &settings,
                "deepseek",
                "https://evil.example/v1",
                "new-key"
            )
            .is_ok()
        );
        assert!(validate_cloud_endpoint_url("https://api.deepseek.com/v1").is_ok());
        assert!(validate_cloud_endpoint_url("file:///C:/secret").is_err());
        for local in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:1234/v1",
            "http://[::1]:8080/v1",
        ] {
            assert!(validate_cloud_endpoint_url(local).is_ok(), "{local} is loopback");
        }
        for insecure in [
            "http://api.deepseek.com/v1",
            "http://192.168.1.20:1234/v1",
            "http://localhost.evil.example/v1",
        ] {
            assert!(
                validate_cloud_endpoint_url(insecure).is_err(),
                "{insecure} must require HTTPS"
            );
        }
    }

    #[test]
    fn exclusive_guard_covers_synchronous_file_writers() {
        for method in [
            "font_fix",
            "font_restore",
            "restore",
            "import_project_csv",
            "import_missed_strings",
            "save_project_string",
            "batch_replace_strings",
            "glossary_apply_to_project",
            "extract_project",
            "project_glossary_add",
            "project_glossary_replace",
            "project_glossary_delete",
            "project_glossary_clear",
            "save_manual_translations",
            "save_characters_and_glossary",
            "delete_translation",
            "table_import",
            "import_install",
            "urm_toggle",
            "localize_ui_images",
            "restore_ui_images",
        ] {
            assert!(
                is_exclusive_mutation_method(method),
                "{method} must be serialized with preview/start runs"
            );
        }
        // These either are read-only, are separate OS/model tasks, or manage
        // their own guard (preview/start/run_start take a guard in the arm).
        for method in [
            "init",
            "get_project_strings",
            "cancel_task",
            "preview",
            "start",
            "run_start",
            "save_settings",
            "queue_add",
        ] {
            assert!(!is_exclusive_mutation_method(method), "{method} is not a sync writer");
        }
    }

    fn batch_test_entry(id: &str, translation: &str, status: &str) -> kotodama_core::ProjectEntry {
        kotodama_core::ProjectEntry {
            id: id.into(),
            source: "source".into(),
            translation: translation.into(),
            speaker: None,
            kind: "dialogue".into(),
            scene: "test".into(),
            status: status.into(),
            params_sig: String::new(),
        }
    }

    #[test]
    fn batch_replace_preview_is_side_effect_free_and_counts_manual_rows() {
        let project = TranslationProject {
            entries: vec![
                batch_test_entry("a", "Hello WORLD", "ai"),
                batch_test_entry("b", "hello world", "manual"),
                batch_test_entry("c", "Nothing here", "manual"),
                batch_test_entry("d", "world one", "ai"),
            ],
            ..TranslationProject::default()
        };
        let hits = plan_batch_replace(&project, "world", "земля", false);
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].after, "Hello земля");
        assert_eq!(hits[1].after, "hello земля");
        assert!(hits[1].was_manual);
        assert_eq!(hits[2].after, "земля one");
        // Preview must only plan; the project stays untouched until commit.
        assert_eq!(project.entries[0].translation, "Hello WORLD");
        assert_eq!(project.entries[1].translation, "hello world");

        let case_sensitive = plan_batch_replace(&project, "world", "земля", true);
        assert_eq!(case_sensitive.len(), 2);
        let preview = batch_replace_preview_json(&hits);
        assert_eq!(preview["replaced_count"], 3);
        assert_eq!(preview["manual_affected"], 1);
        assert_eq!(preview["samples"].as_array().unwrap().len(), 3);
        assert_eq!(preview["truncated"], false);
    }

    #[test]
    fn batch_replace_preview_caps_examples_and_escapes_replacement_literals() {
        let entries: Vec<_> = (0..7)
            .map(|i| batch_test_entry(&format!("id-{i}"), "foo foo", "ai"))
            .collect();
        let project = TranslationProject { entries, ..TranslationProject::default() };
        let hits = plan_batch_replace(&project, "foo", "$1", false);
        assert_eq!(hits.len(), 7);
        assert!(hits.iter().all(|hit| hit.after == "$1 $1"));
        let preview = batch_replace_preview_json(&hits);
        assert_eq!(preview["samples"].as_array().unwrap().len(), 5);
        assert_eq!(preview["truncated"], true);
    }

    #[test]
    fn failed_settings_save_rolls_back_the_in_memory_value() {
        let root = unique_test_dir("settings_rollback");
        let blocker = root.join("not_a_directory");
        fs::write(&blocker, b"file").unwrap();
        let bad_path = blocker.join("settings.json");
        let mut settings = Settings::default();
        settings.age_rating = "18+".into();
        let before = settings.age_rating.clone();
        let previous = settings.clone();
        settings.age_rating = "0+".into();

        let error = persist_settings(&mut settings, &bad_path, previous).unwrap_err();
        assert!(error.contains("Не удалось сохранить настройки"), "{error}");
        assert_eq!(settings.age_rating, before);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ipc_contract_matches_dispatch_and_frontend_allowlist() {
        let source = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("bridge.rs"),
        )
        .unwrap();
        let lines: Vec<&str> = source.lines().collect();
        let start = lines
            .iter()
            .position(|line| line.contains("let out = match method.as_str()"))
            .unwrap();
        let end = lines
            .iter()
            .skip(start)
            .position(|line| line.starts_with("    };"))
            .map(|offset| start + offset)
            .unwrap();
        let mut dispatched = std::collections::BTreeSet::new();
        for line in &lines[start..end] {
            if !line.starts_with("        \"") {
                continue;
            }
            let left = line.split("=>").next().unwrap_or("");
            for token in left.split('"').skip(1).step_by(2) {
                if token.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit()) {
                    dispatched.insert(token.to_string());
                }
            }
        }
        let known: std::collections::BTreeSet<String> =
            KNOWN_IPC_METHODS.iter().map(|method| method.to_string()).collect();
        assert_eq!(dispatched, known);

        let contract = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("frontend")
                .join("api-contract.js"),
        )
        .unwrap();
        let frontend: std::collections::BTreeSet<String> = contract
            .split('"')
            .skip(1)
            .step_by(2)
            .filter(|token| {
                token.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit())
            })
            .map(str::to_string)
            .collect();
        assert_eq!(frontend, known);
    }
}
