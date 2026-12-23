use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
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
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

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

fn emit_event(app: &AppHandle, payload: Value) {
    let _ = app.emit("backend-event", payload);
}

#[tauri::command]
pub async fn api_dispatch(
    app: AppHandle,
    state: State<'_, AppState>,
    method: String,
    args: Vec<Value>,
) -> Result<Value, String> {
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
        "hardware" => serde_json::to_value(detect_hardware())
            .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() })),
        "detect" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let mut res = detect_game(Path::new(&path));
            if res.ok {
                let mut st = state.settings.lock().expect("settings lock");
                st.game_dir = res.path.clone();
                let _ = st.save(&state.paths.settings_path());
            }
            serde_json::to_value(&mut res)
                .unwrap_or_else(|e| json!({ "ok": false, "error": e.to_string() }))
        }
        "update_check" => crate::updater::check_update().await,
        "update_install" => crate::updater::install_update(&app).await,
        "save_settings" => handle_save_settings(&state, args.first().cloned().unwrap_or(Value::Null)),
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
            let mut guard = state.active_styles.lock().expect("styles lock");
            *guard = list;
            let rating = state.age_rating();
            let prompt_preview = build_styles_prompt(&guard, rating);
            json!({ "ok": true, "styles": *guard, "prompt_preview": prompt_preview })
        }
        "get_age_rating" => Value::String(state.age_rating().as_str().to_string()),
        "set_age_rating" => {
            let raw = arg_str(&args, 0).unwrap_or_else(|| "18+".into());
            let parsed = AgeRating::from_str_lossy(&raw);
            let mut st = state.settings.lock().expect("settings lock");
            st.age_rating = parsed.as_str().to_string();
            let _ = st.save(&state.paths.settings_path());
            json!({ "ok": true, "rating": parsed.as_str() })
        }
        "set_api_key" => handle_set_api_key(&state, &args),
        "test_cloud" => handle_test_cloud(&state, &args).await,
        "list_models" => handle_list_models(&state, &args).await,
        "download_local" => handle_download_local(app.clone(), &state, &args),
        "download_machine" => handle_download_machine(app.clone(), &state),
        "cancel_task" => {
            state.cancel_flag.store(true, Ordering::SeqCst);
            unload_llama_if_unused(&state).await;
            json!({ "ok": true })
        }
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
            open_in_shell(&target)
        }
        "open_file" | "open_url" => open_in_shell(&arg_str(&args, 0).unwrap_or_default()),
        "open_download_log" => open_in_shell(&state.paths.logs_dir.join("kotodama.log").display().to_string()),
        "reveal" => {
            let target = arg_str(&args, 0).unwrap_or_default();
            let _ = Command::new("explorer").args(["/select,", &target]).spawn();
            json!({ "ok": true })
        }
        "play_game" => handle_play_game(&args),
        "overlay_status" => {
            let ocr = check_ocr_assets(&state.paths.resources_dir);
            let st = state.settings.lock().expect("settings lock").clone();
            let snap = state.live_overlay.snapshot.lock().expect("snap lock").clone();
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
                "ocr": {
                    "ok": snap.ocr_ok || ocr.models_present,
                    "name": snap.ocr_name,
                    "code": snap.ocr_code,
                },
                "ocr_ready": ocr.ocr_ready,
                "models_present": ocr.models_present,
                "autostart": st.live_autostart,
                "settings": st,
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
                let mut st = state.settings.lock().expect("settings lock");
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
                    let _ = st.save(&state.paths.settings_path());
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
            let res = handle_save_settings(&state, patch);
            let st = state.settings.lock().expect("settings lock");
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
            let mut st = state.settings.lock().expect("settings lock");
            st.live_autostart = enabled;
            let _ = st.save(&state.paths.settings_path());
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
        "models_overview" => handle_models_overview(&state),
        "models_disk_list" => handle_models_disk_list(&state),
        "models_disk_delete" | "delete_model" => handle_models_disk_delete(&state, &args),
        "library_folders" => {
            let st = state.settings.lock().expect("settings lock");
            json!(st.library_folders)
        }
        "library_add_folder" => {
            if let Some(s) = pick_folder_async(&app).await {
                let mut st = state.settings.lock().expect("settings lock");
                if !st.library_folders.contains(&s) {
                    st.library_folders.push(s);
                    let _ = st.save(&state.paths.settings_path());
                }
                json!({ "ok": true })
            } else {
                json!({ "ok": false })
            }
        }
        "library_remove_folder" => {
            let target = arg_str(&args, 0).unwrap_or_default();
            let mut st = state.settings.lock().expect("settings lock");
            st.library_folders.retain(|x| x != &target);
            let _ = st.save(&state.paths.settings_path());
            json!({ "ok": true })
        }
        "library_cached" => {
            let cache_path = state.paths.cache_dir.join("library.json");
            if let Some(cached) = fs::read_to_string(&cache_path)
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
            let st = state.settings.lock().expect("settings lock").clone();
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
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(encoded) = serde_json::to_string(&json!({ "scanned_at": now, "games": &games })) {
                let _ = fs::write(&cache_path, encoded);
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
                match LibraryScanner::inspect_folder(Path::new(&raw_path), true) {
                    None => json!({ "ok": false, "error": "В выбранной папке не найдены файлы игры или .exe." }),
                    Some(insp) => {
                        let mut st = state.settings.lock().expect("settings lock");
                        if !st.library_manual.contains(&insp.path) {
                            st.library_manual.push(insp.path.clone());
                            let _ = st.save(&state.paths.settings_path());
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
            let mut st = state.settings.lock().expect("settings lock");
            if !st.library_hidden.contains(&p) {
                st.library_hidden.push(p);
                let _ = st.save(&state.paths.settings_path());
            }
            json!({ "ok": true })
        }
        "library_unhide" => {
            let p = arg_str(&args, 0).unwrap_or_default().to_lowercase();
            let mut st = state.settings.lock().expect("settings lock");
            st.library_hidden.retain(|x| x.to_lowercase() != p);
            let _ = st.save(&state.paths.settings_path());
            json!({ "ok": true })
        }
        "library_forget" => {
            let p = arg_str(&args, 0).unwrap_or_default().to_lowercase();
            let mut st = state.settings.lock().expect("settings lock");
            st.library_manual.retain(|x| x.to_lowercase() != p);
            st.library_hidden.retain(|x| x.to_lowercase() != p);
            let _ = st.save(&state.paths.settings_path());
            json!({ "ok": true })
        }
        "glossary_list" => {
            let terms = GlossaryManager::load(&state.paths.glossary_path());
            json!({ "ok": true, "terms": terms })
        }
        "glossary_add" => {
            let src = arg_str(&args, 0).unwrap_or_default();
            let tgt = arg_str(&args, 1).unwrap_or_default();
            let cat = arg_str(&args, 2).unwrap_or_default();
            match GlossaryManager::add(&state.paths.glossary_path(), &src, &tgt, &cat) {
                Ok(Some(term)) => {
                    let terms = GlossaryManager::load(&state.paths.glossary_path());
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
            match GlossaryManager::edit(&state.paths.glossary_path(), id, &src, &tgt, &cat) {
                Ok(true) => json!({ "ok": true, "terms": GlossaryManager::load(&state.paths.glossary_path()) }),
                Ok(false) => json!({ "ok": false, "error": format!("Термин с ID {id} не найден") }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "glossary_delete" => {
            let id = arg_u64(&args, 0, 0);
            let before = GlossaryManager::load(&state.paths.glossary_path()).len();
            match GlossaryManager::delete(&state.paths.glossary_path(), id) {
                Ok(terms) if terms.len() < before => json!({ "ok": true, "terms": terms }),
                Ok(_) => json!({ "ok": false, "error": format!("Термин с ID {id} не найден") }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "glossary_clear" => match GlossaryManager::clear(&state.paths.glossary_path()) {
            Ok(_) => json!({ "ok": true, "terms": [] }),
            Err(e) => json!({ "ok": false, "error": e.to_string() }),
        },
        "glossary_import" => {
            let content = arg_str(&args, 0).unwrap_or_default();
            let fmt = arg_str(&args, 1).unwrap_or_else(|| "csv".into());
            match GlossaryManager::import_content(&state.paths.glossary_path(), &content, &fmt) {
                Ok((added, terms)) => json!({ "ok": true, "added": added, "total": terms.len(), "terms": terms }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "glossary_export" => {
            let fmt = arg_str(&args, 0).unwrap_or_else(|| "csv".into());
            match GlossaryManager::export_content(&state.paths.glossary_path(), &fmt) {
                Ok(content) => json!({ "ok": true, "content": content }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "queue_get" => {
            let q = QueueManager::load(&state.paths.queue_path());
            json!({ "ok": true, "queue": q })
        }
        "queue_add" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let mode = arg_str(&args, 1);
            let opts = args.get(2).cloned();
            match QueueManager::add(&state.paths.queue_path(), &path, mode.as_deref(), opts) {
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
            match QueueManager::update_status(&state.paths.queue_path(), &path, &status, &err) {
                Ok(q) => json!({ "ok": true, "queue": q }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "queue_remove" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            match QueueManager::remove(&state.paths.queue_path(), &path) {
                Ok(q) => json!({ "ok": true, "queue": q }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "queue_clear" => match QueueManager::clear(&state.paths.queue_path()) {
            Ok(q) => json!({ "ok": true, "queue": q }),
            Err(e) => json!({ "ok": false, "error": e.to_string() }),
        },
        "queue_set_shutdown" => {
            let enabled = arg_bool(&args, 0, false);
            match QueueManager::set_shutdown(&state.paths.queue_path(), enabled) {
                Ok(q) => json!({ "ok": true, "queue": q }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "backup_saves" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            match SaveSentinel::backup_saves(Path::new(&path)) {
                Ok((count, zip_path)) => json!({
                    "ok": true,
                    "count": count,
                    "path": zip_path.map(|p| p.display().to_string()),
                }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "scan_lore" => {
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
        }
        "font_fix" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            match FontFixer::fix(Path::new(&path), &state.paths.resources_dir) {
                Ok(applied) => json!({
                    "ok": true,
                    "applied": applied,
                    "message": "Кириллический шрифт PT Sans успешно внедрён!"
                }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "font_restore" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            match FontFixer::restore(Path::new(&path)) {
                Ok(restored) => json!({
                    "ok": true,
                    "restored": restored,
                    "message": "Оригинальные настройки шрифтов восстановлены."
                }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "font_status" => {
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
        }
        "preview" => {
            state.cancel_flag.store(false, Ordering::SeqCst);
            let opts = args.first().cloned().unwrap_or(Value::Null);
            let app_clone = app.clone();
            let temp_state = state.clone_for_task();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = run_preview(app_clone.clone(), &temp_state, opts).await {
                    unload_llama_if_unused(&temp_state).await;
                    emit_event(&app_clone, json!({ "type": "preview_done", "ok": false, "error": e.to_string() }));
                }
            });
            json!({ "ok": true })
        }
        "start" => {
            state.cancel_flag.store(false, Ordering::SeqCst);
            let opts = args.first().cloned().unwrap_or(Value::Null);
            let app_clone = app.clone();
            let temp_state = state.clone_for_task();
            tauri::async_runtime::spawn(async move {
                run_translation_pipeline(app_clone, &temp_state, opts).await;
            });
            json!({ "ok": true })
        }
        "refresh_preview" => {
            let opts = args.first().cloned().unwrap_or(Value::Null);
            build_refresh_preview(&state, &opts)
        }
        "restore" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            match restore_game_full(&state, &path) {
                Ok(val) => val,
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "get_available_projects" => {
            let list: Vec<Value> = TranslationProject::list_projects(&state.paths.projects_dir)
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
            studio_get_project_strings(&state, &path)
        }
        "export_project_csv" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            studio_export_project_csv(&state, &path)
        }
        "import_project_csv" => {
            let project_path = arg_str(&args, 0).unwrap_or_default();
            let mut csv_path = arg_str(&args, 1).unwrap_or_default();
            if csv_path.trim().is_empty() {
                csv_path = pick_file_async(&app, Some("CSV таблица"), &["csv"]).await.unwrap_or_default();
            }
            studio_import_project_csv(&state, &project_path, &csv_path)
        }
        "import_missed_strings" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            studio_import_missed_strings(&state, &path)
        }
        "save_project_string" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let raw_id = arg_str(&args, 1).unwrap_or_default();
            let tr = arg_str(&args, 2).unwrap_or_default();
            studio_save_string(&state, &path, &raw_id, &tr)
        }
        "generate_ai_variations" => {
            state.cancel_flag.store(false, Ordering::SeqCst);
            let src = arg_str(&args, 0).unwrap_or_default();
            let cur = arg_str(&args, 1).unwrap_or_default();
            let spk = arg_str(&args, 2).unwrap_or_default();
            let st = state.settings.lock().expect("settings lock").clone();
            if st.mode == "machine" {
                match OpusMtTranslator::load(&state.paths.models_dir, &state.paths.resources_dir)
                    .and_then(|mut mt| mt.translate_line(&src))
                {
                    Ok(tr) => json!({ "ok": true, "playful": tr.clone(), "literary": tr, "live": false }),
                    Err(e) => json!({ "ok": false, "error": format!("В машинном режиме AI-варианты недоступны: {e}") }),
                }
            } else {
                let opts = json!({ "mode": st.mode });
                let out_var = match resolve_llm_endpoint(&state, &opts).await {
                    Ok(ep) => {
                        let styles = state.active_styles.lock().expect("styles lock").clone();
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
        "urm_status" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let det = detect_game(Path::new(&path));
            let supported = det.ok && det.engine_id == EngineKind::RenPy;
            let installed = supported && Path::new(&det.path).join("game").join("0x52_URM.rpa").is_file();
            json!({ "ok": true, "supported": supported, "installed": installed, "enabled": installed })
        }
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
            match GlossaryManager::add_many(&state.paths.glossary_path(), &items) {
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
            match StandaloneExporter::export_zip(Path::new(&path), &target_dir, &author, inc_fonts, credit) {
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
            match StandaloneExporter::export_zip(Path::new(&path), &target_dir, "First_Unknown", true, credit) {
                Ok(res) => serde_json::to_value(res).unwrap_or(json!({ "ok": false })),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "tm_stats" => match TranslationMemory::open(&state.paths.tm_db_path()).and_then(|tm| tm.stats()) {
            Ok(stats) => serde_json::to_value(stats).unwrap_or(json!({ "ok": false })),
            Err(e) => json!({ "ok": false, "error": e.to_string() }),
        },
        "tm_search" => {
            let q = arg_str(&args, 0).unwrap_or_default();
            let ns = arg_str(&args, 1).unwrap_or_default();
            let limit = arg_i64(&args, 2, 80);
            let offset = arg_i64(&args, 3, 0);
            match TranslationMemory::open(&state.paths.tm_db_path()).and_then(|tm| {
                let rows = tm.search(&q, &ns, limit, offset)?;
                let total = tm.search_count(&q, &ns)?;
                Ok((rows, total))
            }) {
                Ok((rows, total)) => json!({ "ok": true, "rows": rows, "total": total }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "tm_update" => {
            let ns = arg_str(&args, 0).unwrap_or_default();
            let k = arg_str(&args, 1).unwrap_or_default();
            let dst = arg_str(&args, 2).unwrap_or_default();
            match TranslationMemory::open(&state.paths.tm_db_path())
                .and_then(|tm| tm.update_entry(&ns, &k, &dst))
            {
                Ok(n) => json!({ "ok": true, "updated": n }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "tm_delete" => {
            let ns = arg_str(&args, 0).unwrap_or_default();
            let k = arg_str(&args, 1).unwrap_or_default();
            match TranslationMemory::open(&state.paths.tm_db_path())
                .and_then(|tm| tm.delete_entry(&ns, &k))
            {
                Ok(n) => json!({ "ok": true, "deleted": n }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "tm_clear_namespace" => {
            let ns = arg_str(&args, 0).unwrap_or_default();
            match TranslationMemory::open(&state.paths.tm_db_path())
                .and_then(|tm| tm.clear_namespace(&ns))
            {
                Ok(n) => json!({ "ok": true, "deleted": n }),
                Err(e) => json!({ "ok": false, "error": e.to_string() }),
            }
        }
        "clear_memory" => {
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
        }
        "batch_replace_strings" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let find_text = arg_str(&args, 1).unwrap_or_default();
            let replace_text = arg_str(&args, 2).unwrap_or_default();
            let apply_to_game = arg_bool(&args, 3, true);
            let match_case = arg_bool(&args, 4, false);
            if find_text.is_empty() {
                json!({ "ok": false, "error": "Пустой запрос поиска" })
            } else if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(mut proj) = TranslationProject::load(&proj_dir)
            {
                let re_opt = if match_case {
                    None
                } else {
                    RegexBuilder::new(&regex::escape(&find_text))
                        .case_insensitive(true)
                        .build()
                        .ok()
                };
                let mut count = 0usize;
                for e in &mut proj.entries {
                    let updated = if match_case {
                        if e.translation.contains(&find_text) {
                            Some(e.translation.replace(&find_text, &replace_text))
                        } else {
                            None
                        }
                    } else if let Some(ref re) = re_opt
                        && re.is_match(&e.translation)
                    {
                        Some(
                            re.replace_all(&e.translation, regex::NoExpand(replace_text.as_str()))
                                .into_owned(),
                        )
                    } else {
                        None
                    };
                    if let Some(new_tr) = updated {
                        e.translation = new_tr;
                        e.status = if e.translation.trim().is_empty() {
                            "empty".into()
                        } else {
                            "manual".into()
                        };
                        count += 1;
                    }
                }
                if let Err(err) = proj.save(&proj_dir) {
                    return Ok(json!({ "ok": false, "error": err.to_string() }));
                }
                if apply_to_game
                    && count > 0
                    && let Err(err) = reinject_project(&state, &proj_dir, &proj)
                {
                    return Ok(json!({
                        "ok": false,
                        "error": format!("Заменено {count} строк в проекте, но внедрение в игру не удалось: {err}")
                    }));
                }
                json!({ "ok": true, "replaced_count": count, "replaced": count })
            } else {
                json!({ "ok": false, "error": "Проект не найден" })
            }
        }
        "glossary_apply_to_project" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(mut proj) = TranslationProject::load(&proj_dir)
            {
                let mut terms = GlossaryManager::load(&state.paths.glossary_path());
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
                let _ = proj.save(&proj_dir);
                if count > 0
                    && let Err(err) = reinject_project(&state, &proj_dir, &proj)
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
            let project = studio_get_project_strings(&state, &path);
            json!({
                "ok": project["ok"].as_bool().unwrap_or(false),
                "counts": project.get("counts").cloned().unwrap_or_else(|| json!({})),
                "error": project.get("error").cloned().unwrap_or_else(|| json!("")),
            })
        }
        "extract_project" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            match extract_project_only(&state, &path) {
                Ok(result) => result,
                Err(err) => json!({ "ok": false, "error": err.to_string() }),
            }
        }
        "project_glossary_list" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(proj) = TranslationProject::load(&proj_dir)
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
            } else if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(mut proj) = TranslationProject::load(&proj_dir)
            {
                proj.forced_glossary.insert(source, target);
                match proj.save(&proj_dir) {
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
            } else if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(mut proj) = TranslationProject::load(&proj_dir)
            {
                if !old_source.is_empty() {
                    proj.forced_glossary.remove(&old_source);
                }
                proj.forced_glossary.insert(source, target);
                match proj.save(&proj_dir) {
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
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(mut proj) = TranslationProject::load(&proj_dir)
            {
                proj.forced_glossary.remove(&source);
                match proj.save(&proj_dir) {
                    Ok(_) => json!({ "ok": true, "message": "Термин удалён из словаря этой игры." }),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            } else {
                json!({ "ok": false, "error": "Проект перевода для этой игры ещё не создан." })
            }
        }
        "project_glossary_clear" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(mut proj) = TranslationProject::load(&proj_dir)
            {
                proj.forced_glossary.clear();
                match proj.save(&proj_dir) {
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
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(proj) = TranslationProject::load(&proj_dir)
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
                match fs::write(p.join("aes_key.txt"), &aes_key) {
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
            let aes_key = fs::read_to_string(key_file).unwrap_or_default().trim().to_string();
            json!({ "ok": true, "key": aes_key, "aes_key": aes_key })
        }
        "get_untranslated" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            studio_get_untranslated(&state, &path)
        }
        "save_manual_translations" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let updates = args.get(1).and_then(|v| v.as_array()).cloned().unwrap_or_default();
            studio_save_manual_translations(&state, &path, &updates)
        }
        "get_characters_and_glossary" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            studio_get_characters_and_glossary(&state, &path)
        }
        "save_characters_and_glossary" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            studio_save_characters_and_glossary(&state, &path, &args)
        }
        "delete_translation" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let det = detect_game(Path::new(&path));
            let norm_path = if det.ok { det.path } else { path };
            let res = restore_game_full(&state, &norm_path);
            match res {
                Ok(v) => {
                    if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &norm_path)
                        && let Err(e) = fs::remove_dir_all(&proj_dir)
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
            state.cancel_flag.store(false, Ordering::SeqCst);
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
            let app_clone = app.clone();
            let temp_state = state.clone_for_task();
            tauri::async_runtime::spawn(async move {
                run_translation_pipeline(app_clone, &temp_state, opts).await;
            });
            json!({ "ok": true })
        }
        "table_export" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(proj) = TranslationProject::load(&proj_dir)
            {
                let out_csv = state.paths.patches_dir.join(format!("{}_table.csv", proj.game_name.replace(' ', "_")));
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
        }
        "table_import" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let Some(csv_file) = pick_file_async(&app, Some("Таблица (CSV / TSV)"), &["csv", "tsv", "txt"]).await else {
                return Ok(json!({ "ok": false, "cancelled": true }));
            };
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(mut proj) = TranslationProject::load(&proj_dir)
                && let Ok(raw_csv) = fs::read_to_string(&csv_file)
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
                    if let Err(e) = proj.save(&proj_dir) {
                        return Ok(json!({
                            "ok": false,
                            "translations": updated,
                            "error": format!("Не удалось сохранить project.json: {e}")
                        }));
                    }
                }
                if updated > 0
                    && let Err(e) = reinject_project(&state, &proj_dir, &proj)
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
        "translation_report" => {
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
        }
        "bug_report" => {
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
        }
        "system_shutdown" => {
            let _ = Command::new("shutdown").args(["/s", "/t", "60"]).spawn();
            json!({ "ok": true })
        }
        "import_local_model" => {
            let preset_id = arg_str(&args, 0).unwrap_or_default();
            let Some(picked) = pick_file_async(&app, Some("GGUF"), &["gguf"]).await else {
                return Ok(json!({ "ok": false }));
            };
            let presets = built_in_presets(&state.paths.models_dir);
            if let Some(p) = presets.into_iter().find(|x| x.id == preset_id) {
                let dst = state.paths.models_dir.join("gguf").join(&p.filename);
                if let Some(par) = dst.parent() {
                    let _ = fs::create_dir_all(par);
                }
                match fs::copy(&picked, &dst) {
                    Ok(_) => json!({ "ok": true, "message": format!("Модель {} подключена!", p.title) }),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            } else {
                let mut st = state.settings.lock().expect("settings lock");
                st.local_custom_model = picked;
                let _ = st.save(&state.paths.settings_path());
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
                let saved_game = state.settings.lock().expect("settings lock").game_dir.clone();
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
            let canonical_game = Path::new(&game_dir).canonicalize().unwrap_or_else(|_| PathBuf::from(&game_dir));
            let canonical_data = state.paths.data_dir.canonicalize().unwrap_or_else(|_| state.paths.data_dir.clone());
            let canonical_root = state.paths.app_root.canonicalize().unwrap_or_else(|_| state.paths.app_root.clone());
            if canonical_game.parent().is_none()
                || canonical_game.starts_with(&canonical_data)
                || canonical_game.starts_with(&canonical_root)
                || canonical_data.starts_with(&canonical_game)
                || canonical_root.starts_with(&canonical_game)
            {
                return Ok(json!({ "ok": false, "error": "Нельзя устанавливать патч в корень диска или в папку Kotodama." }));
            }
            // Engine compatibility check: the patch archive must not be applied to an unrelated game.
            let det = detect_game(Path::new(&game_dir));
            if !det.ok {
                return Ok(json!({ "ok": false, "error": "Движок игры не распознан — установка патча отменена." }));
            }
            // Read the declared engine from README_RUS.txt if present.
            if let Ok(file) = fs::File::open(&zip_path)
                && let Ok(mut arch) = zip::ZipArchive::new(file)
                && let Ok(mut readme) = arch.by_name("README_RUS.txt")
            {
                let mut buf = String::new();
                if std::io::Read::read_to_string(&mut readme, &mut buf).is_ok() {
                    for line in buf.lines() {
                        if let Some(rest) = line.strip_prefix("Движок игры:") {
                            let declared = rest.trim();
                            if !declared.is_empty()
                                && !declared.eq_ignore_ascii_case("Универсальный")
                                && !det.engine.to_lowercase().contains(&declared.to_lowercase().split(' ').next().unwrap_or("").to_lowercase())
                            {
                                return Ok(json!({
                                    "ok": false,
                                    "error": format!("Патч собран для другого движка ({declared}), а игра определена как {} — установка отменена.", det.engine)
                                }));
                            }
                        }
                    }
                }
            }
            let proj_dir = TranslationProject::find_project_dir(&state.paths.projects_dir, &det.path);
            let app_clone = app.clone();
            tauri::async_runtime::spawn(async move {
                let gd = game_dir.clone();
                let game_root = PathBuf::from(&gd);
                let res = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
                    let file = fs::File::open(&zip_path)?;
                    let mut arch = zip::ZipArchive::new(file)?;
                    let total = arch.len().max(1);
                    if arch.len() > 20_000 {
                        anyhow::bail!("Слишком много файлов в архиве (лимит 20000).");
                    }
                    let mut recorded_mod: Vec<String> = Vec::new();
                    let mut recorded_added: Vec<String> = Vec::new();
                    let mut archive_bytes: u64 = 0;
                    const MAX_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
                    for i in 0..arch.len() {
                        let mut entry = arch.by_index(i)?;
                        let Some(rel) = entry.enclosed_name() else {
                            continue;
                        };
                        archive_bytes = archive_bytes.saturating_add(entry.size());
                        if archive_bytes > MAX_ARCHIVE_BYTES {
                            anyhow::bail!("Архив слишком большой при распаковке (лимит 4 ГБ).");
                        }
                        if entry.is_dir() {
                            fs::create_dir_all(game_root.join(&rel))?;
                        } else {
                            let out_p = game_root.join(&rel);
                            let existed = out_p.is_file();
                            if existed {
                                // Snapshot the file being replaced so it can be restored.
                                // If the snapshot fails, stop before modifying the game.
                                if let Some(ref pd) = proj_dir {
                                    BackupManager::snapshot_file(
                                        pd,
                                        &game_root,
                                        &rel.to_string_lossy().replace('\\', "/"),
                                    )?;
                                }
                            }
                            if let Some(par) = out_p.parent() {
                                fs::create_dir_all(par)?;
                            }
                            // Read fully to a temporary sibling, then rename atomically.
                            let tmp_p = out_p.with_extension("kotodama_tmp");
                            {
                                let mut out_f = fs::File::create(&tmp_p)?;
                                std::io::copy(&mut entry, &mut out_f)?;
                                let _ = out_f.sync_all();
                            }
                            fs::rename(&tmp_p, &out_p)?;
                            let rel_s = rel.to_string_lossy().replace('\\', "/");
                            if existed {
                                recorded_mod.push(rel_s);
                            } else {
                                recorded_added.push(rel_s);
                            }
                        }
                        let frac = (i + 1) as f64 / total as f64;
                        emit_event(&app_clone, json!({
                            "type": "import",
                            "done": i + 1,
                            "total": total,
                            "fraction": frac,
                            "message": format!("Распаковка {}/{total}...", i + 1)
                        }));
                    }
                    // Register created files in the manifest so Kotodama's restore removes them.
                    if let Some(ref pd) = proj_dir {
                        for rel in &recorded_added {
                            if let Err(e) = BackupManager::record_added_file(pd, &game_root, rel) {
                                tracing::warn!("record_added_file({rel}) failed: {e}");
                            }
                        }
                        for rel in &recorded_mod {
                            let mut m = BackupManager::load_manifest(pd, &game_root);
                            if !m.modified_files.contains(rel) {
                                m.modified_files.push(rel.clone());
                                if let Err(e) = BackupManager::save_manifest(pd, &m) {
                                    tracing::warn!("save_manifest failed: {e}");
                                }
                            }
                        }
                    }
                    Ok(())
                }).await.unwrap_or_else(|e| Err(anyhow::anyhow!(e.to_string())));
                match res {
                    Ok(_) => emit_event(&app, json!({ "type": "import_done", "ok": true, "game": game_dir, "message": "Патч установлен!" })),
                    Err(e) => emit_event(&app, json!({ "type": "import_done", "ok": false, "error": e.to_string() })),
                }
            });
            json!({ "ok": true })
        }
        "library_status" => {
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
        }
        "library_cover" => {
            let game_path = arg_str(&args, 0).unwrap_or_default();
            let reset = arg_bool(&args, 1, false);
            if reset {
                let mut st = state.settings.lock().expect("settings lock");
                st.library_covers.remove(&game_path);
                let _ = st.save(&state.paths.settings_path());
                json!({ "ok": true })
            } else if let Some(img) = pick_file_async(&app, Some("Images"), &["png", "jpg", "jpeg", "webp"]).await {
                let mut st = state.settings.lock().expect("settings lock");
                st.library_covers.insert(game_path, img);
                let _ = st.save(&state.paths.settings_path());
                json!({ "ok": true })
            } else {
                json!({ "ok": false })
            }
        }
        "game_cover" => {
            let appid = arg_str(&args, 0).unwrap_or_default();
            Value::String(
                LibraryScanner::find_steam_cover_data_url(&appid).unwrap_or_default(),
            )
        }
        "desktop_shortcut" => {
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
        }
        "coverage_last" => {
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
        }
        "coverage_check" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &path)
                && let Ok(proj) = TranslationProject::load(&proj_dir)
            {
                let rep = build_coverage_report(&proj);
                json!({ "ok": true, "report": rep })
            } else {
                json!({ "ok": false, "error": "Сначала выполните перевод или пробный перевод игры." })
            }
        }
        "urm_toggle" => {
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
        }
        "scan_ui_images" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let images = scan_game_ui_images(Path::new(&path));
            json!({ "ok": true, "images": images })
        }
        "localize_ui_images" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            let selected = args.get(1).and_then(|v| v.as_array()).cloned().unwrap_or_default();
            localize_game_ui_images(Path::new(&path), &selected)
        }
        "restore_ui_images" => {
            let path = arg_str(&args, 0).unwrap_or_default();
            restore_game_ui_images(Path::new(&path))
        }
        "overlay_install_ocr" => {
            let _ = Command::new("powershell")
                .args(["-NoExit", "-Command", "Add-WindowsCapability -Online -Name Language.OCR~~~en-US~0.0.1.0; Write-Host 'Готово'"])
                .spawn();
            json!({ "ok": true })
        }
        "progress_check" => {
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
        }
        _ => json!({
            "ok": false,
            "error": format!("Команда «{method}» будет подключена на этапах движков (Этапы 3–5).")
        }),
    };

    Ok(out)
}

fn handle_init(state: &AppState) -> Value {
    let settings = state.settings.lock().expect("settings lock").clone();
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
        "settings": settings,
        "presets": presets,
        "providers": providers,
        "saved_keys": saved_keys,
        "machine": machine,
        "data_dir": state.paths.data_dir.display().to_string(),
    })
}

fn handle_save_settings(state: &AppState, patch: Value) -> Value {
    let mut st = state.settings.lock().expect("settings lock");
    let data_dir_patch = patch.get("data_dir").and_then(|v| v.as_str()).map(String::from);
    if let (Ok(mut base), Value::Object(map)) = (serde_json::to_value(&*st), patch) {
        if let Value::Object(ref mut base_map) = base {
            for (k, v) in map {
                base_map.insert(k, v);
            }
        }
        match serde_json::from_value::<Settings>(base) {
            Ok(updated) => *st = updated,
            Err(e) => return json!({ "ok": false, "error": format!("Некорректный формат настроек: {e}") }),
        }
    }
    if let Some(new_dd) = &data_dir_patch {
        let anchor_path = KotodamaPaths::resolve(None).settings_path();
        if anchor_path != state.paths.settings_path() {
            let mut anchor_st = Settings::load(&anchor_path);
            anchor_st.data_dir = new_dd.clone();
            let _ = anchor_st.save(&anchor_path);
        }
    }
    match st.save(&state.paths.settings_path()) {
        Ok(_) => json!({ "ok": true, "restart_required": data_dir_patch.is_some() }),
        Err(e) => json!({ "ok": false, "error": e.to_string() }),
    }
}

fn handle_set_api_key(state: &AppState, args: &[Value]) -> Value {
    let provider = arg_str(args, 0).unwrap_or_default();
    let key = arg_str(args, 1).unwrap_or_default();
    let remember = arg_bool(args, 2, true);
    let mut st = state.settings.lock().expect("settings lock");
    let saved = if remember && !key.trim().is_empty() {
        st.cloud_keys.insert(provider, key.trim().to_string());
        let _ = st.save(&state.paths.settings_path());
        true
    } else if !remember {
        st.cloud_keys.remove(&provider);
        let _ = st.save(&state.paths.settings_path());
        false
    } else {
        st.cloud_keys.contains_key(&provider)
    };
    json!({ "ok": true, "saved": saved })
}

async fn handle_test_cloud(state: &AppState, args: &[Value]) -> Value {
    let provider_id = arg_str(args, 0).unwrap_or_default();
    let base_url = arg_str(args, 1).unwrap_or_default();
    let model = arg_str(args, 2).unwrap_or_default();
    let mut key = arg_str(args, 3).unwrap_or_default();
    if key.trim().is_empty() {
        let st = state.settings.lock().expect("settings lock");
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
    if key.trim().is_empty() {
        let st = state.settings.lock().expect("settings lock");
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
    json!({
        "total": total,
        "date": chrono::Local::now().format("%d.%m.%Y %H:%M").to_string(),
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

    let nonce = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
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
    let gguf_dir = state.paths.models_dir.join("gguf");
    let final_path = gguf_dir.join(&preset.filename);
    let part_path = gguf_dir.join(format!("{}.part", preset.filename));
    let log_path = state.paths.logs_dir.join("kotodama.log").display().to_string();
    let task_key = format!("local:{}", preset.id);
    let cancel = state.cancel_flag.clone();
    cancel.store(false, Ordering::SeqCst);

    tauri::async_runtime::spawn(async move {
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
    let target_dir = state.paths.models_dir.join("opus-mt-en-ru-onnx");
    let cancel = state.cancel_flag.clone();
    cancel.store(false, Ordering::SeqCst);

    tauri::async_runtime::spawn(async move {
        let _ = fs::create_dir_all(&target_dir);
        let client = reqwest::Client::new();
        let specs = opus_mt_onnx_specs();
        let total_files = specs.len();

        for (idx, (fname, url)) in specs.into_iter().enumerate() {
            let dst = target_dir.join(fname);
            if dst.is_file() && fs::metadata(&dst).map(|m| m.len()).unwrap_or(0) > 1024 {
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
    state.cancel_flag.store(false, Ordering::SeqCst);
    let st = state.settings.lock().expect("settings lock").clone();
    let effective_mode = if st.live_mode == "auto" {
        st.mode.as_str()
    } else {
        st.live_mode.as_str()
    };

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
        let styles = state.active_styles.lock().expect("styles lock").clone();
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
    st.live_hotkey_toggle = labels[0].clone();
    st.live_hotkey_now = labels[1].clone();
    st.live_hotkey_region = labels[2].clone();
    st.save(&state.paths.settings_path())
        .map_err(|e| format!("Не удалось сохранить сочетания клавиш: {e}"))?;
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
    // Prefer the main game executable: the one matching the game folder name.
    let folder_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if let Ok(entries) = fs::read_dir(&path) {
        let candidates: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension().and_then(|x| x.to_str()) == Some("exe")
                    && {
                        let n = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                        !n.contains("unins") && !n.contains("crash") && !n.contains("setup")
                    }
            })
            .collect();
        let ordered = candidates
            .iter()
            .filter(|p| p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()).as_deref() == Some(folder_name.as_str()))
            .chain(candidates.iter().filter(|p| p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()).as_deref() != Some(folder_name.as_str())))
            .collect::<Vec<_>>();
        for p in ordered {
            if Command::new(p).current_dir(&path).spawn().is_ok() {
                return json!({ "ok": true });
            }
        }
    }
    open_in_shell(&path.display().to_string())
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
}
