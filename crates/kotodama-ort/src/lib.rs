use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{bail, Result};

static GLOBAL_ORT_ENV: OnceLock<Mutex<Option<Arc<ort::environment::Environment>>>> =
    OnceLock::new();

/// Locate the ONNX Runtime DLL shipped with Kotodama (or next to the executable).
pub fn find_onnxruntime_dll(resources_dir: &Path) -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let candidates = [
        resources_dir.join("ort").join("onnxruntime.dll"),
        exe_dir.join("onnxruntime.dll"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

/// Return the single process-wide ONNX Runtime environment.
///
/// ONNX Runtime allows only one environment per process. Both Opus-MT and
/// PaddleOCR use this function so that whichever engine initializes first
/// creates the environment and the other one reuses it.
pub fn environment(resources_dir: &Path) -> Result<Arc<ort::environment::Environment>> {
    let cell = GLOBAL_ORT_ENV.get_or_init(|| Mutex::new(None));
    let mut guard = cell
        .lock()
        .map_err(|_| anyhow::anyhow!("Не удалось получить окружение ONNX Runtime"))?;
    if let Some(existing) = guard.as_ref() {
        return Ok(Arc::clone(existing));
    }
    let Some(dll_path) = find_onnxruntime_dll(resources_dir) else {
        bail!("Не найден onnxruntime.dll в resources/ort/");
    };
    let built = Arc::new(ort::init_from(&dll_path)?.build()?);
    *guard = Some(Arc::clone(&built));
    Ok(built)
}
