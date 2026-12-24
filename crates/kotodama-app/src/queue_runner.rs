use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kotodama_core::QueueManager;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::AppState;

struct QueueRunningReset(Arc<AtomicBool>);

impl Drop for QueueRunningReset {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn queue_changed_payload(app: &AppHandle) -> Value {
    let state = app.state::<AppState>();
    let running = state.queue_running.load(Ordering::SeqCst);
    match QueueManager::load(&state.paths.queue_path()) {
        Ok(queue) => json!({
            "type": "queue_changed",
            "queue": queue,
            "running": running,
        }),
        Err(error) => json!({
            "type": "queue_changed",
            "running": running,
            "error": error.to_string(),
        }),
    }
}

fn emit_queue_changed(app: &AppHandle) {
    let _ = app.emit("backend-event", queue_changed_payload(app));
}

/// Backend supervisor for the translation queue. It lives in the Rust process,
/// so a WebView reload or closing the queue page cannot stop the current run or
/// leave an item stuck in `running`.
pub(crate) async fn run_queue(app: AppHandle) {
    let flag = app.state::<AppState>().queue_running.clone();
    let _reset = QueueRunningReset(flag);
    let mut completed = 0usize;
    let mut cancelled = false;
    let mut had_error = false;

    loop {
        let queue_path = app.state::<AppState>().paths.queue_path();
        let next = match QueueManager::load(&queue_path) {
            Ok(queue) => queue.items.into_iter().find(|item| item.status == "pending"),
            Err(error) => {
                had_error = true;
                let _ = app.emit(
                    "backend-event",
                    json!({
                        "type": "log",
                        "level": "error",
                        "message": format!("Не удалось прочитать очередь: {error}"),
                    }),
                );
                break;
            }
        };
        let Some(item) = next else {
            break;
        };
        if app.state::<AppState>().cancel_flag.load(Ordering::SeqCst) {
            cancelled = true;
            break;
        }

        if let Err(error) = QueueManager::update_status(&queue_path, &item.path, "running", "") {
            had_error = true;
            let _ = app.emit(
                "backend-event",
                json!({
                    "type": "log",
                    "level": "error",
                    "message": format!("Не удалось обновить задачу очереди «{}»: {error}", item.title),
                }),
            );
            break;
        }
        emit_queue_changed(&app);
        let _ = app.emit(
            "backend-event",
            json!({
                "type": "queue_item_started",
                "path": item.path,
                "title": item.title,
            }),
        );
        let _ = app.emit(
            "backend-event",
            json!({
                "type": "log",
                "message": format!("Очередь: {}", item.title),
            }),
        );

        let temp_state = {
            let state = app.state::<AppState>();
            state.clone_for_task()
        };
        let mut opts = match item.options {
            Value::Object(map) => Value::Object(map),
            _ => json!({}),
        };
        if let Value::Object(ref mut map) = opts {
            map.insert("game_dir".into(), json!(item.path));
            map.insert("mode".into(), json!(item.mode));
        }

        let outcome = crate::pipeline::run_translation_pipeline(app.clone(), &temp_state, opts).await;
        let cancelled_now = temp_state.cancel_flag.load(Ordering::SeqCst);
        match outcome {
            Ok(true) => {
                if let Err(error) = QueueManager::update_status(&queue_path, &item.path, "done", "") {
                    had_error = true;
                    tracing::warn!("Queue status update failed: {error}");
                }
                completed += 1;
            }
            Ok(false) => {
                let _ = QueueManager::update_status(
                    &queue_path,
                    &item.path,
                    "pending",
                    "Остановлено пользователем",
                );
                cancelled = true;
                emit_queue_changed(&app);
                break;
            }
            Err(error) if cancelled_now => {
                let _ = QueueManager::update_status(
                    &queue_path,
                    &item.path,
                    "pending",
                    "Остановлено пользователем",
                );
                tracing::info!("Queue run cancelled: {error}");
                cancelled = true;
                emit_queue_changed(&app);
                break;
            }
            Err(error) => {
                had_error = true;
                if let Err(store_error) =
                    QueueManager::update_status(&queue_path, &item.path, "error", &error.to_string())
                {
                    tracing::warn!("Queue error status update failed: {store_error}");
                }
            }
        }
        emit_queue_changed(&app);
    }

    // Queue status must be false before the final event is rendered.
    drop(_reset);
    emit_queue_changed(&app);
    let shutdown = QueueManager::load(&app.state::<AppState>().paths.queue_path())
        .map(|queue| queue.shutdown_on_finish && completed > 0 && !cancelled)
        .unwrap_or(false);
    let _ = app.emit(
        "backend-event",
        json!({
            "type": "queue_finished",
            "ok": !had_error,
            "completed": completed,
            "cancelled": cancelled,
            "shutdown": shutdown,
        }),
    );
}
