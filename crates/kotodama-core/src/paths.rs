use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sysinfo::System;
#[cfg(target_os = "windows")]
use windows::core::PCWSTR;
#[cfg(target_os = "windows")]
use windows::Win32::Foundation::{HLOCAL, LocalFree};
#[cfg(target_os = "windows")]
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

#[derive(Debug, Clone)]
pub struct KotodamaPaths {
    pub app_root: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub models_dir: PathBuf,
    pub patches_dir: PathBuf,
    pub projects_dir: PathBuf,
    pub tools_dir: PathBuf,
    pub resources_dir: PathBuf,
}

impl KotodamaPaths {
    /// Resolve root paths cleanly next to the executable or workspace.
    pub fn resolve(custom_data_dir: Option<&str>) -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        let app_root = if exe_dir.join("resources").is_dir() {
            exe_dir.clone()
        } else if Path::new(r"c:\Games\Kotodama").is_dir() {
            PathBuf::from(r"c:\Games\Kotodama")
        } else {
            exe_dir.clone()
        };

        let data_dir = match custom_data_dir.map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => PathBuf::from(p),
            None => app_root.join("KotodamaData"),
        };

        let resources_dir = if app_root.join("resources").is_dir() {
            app_root.join("resources")
        } else {
            PathBuf::from(r"c:\Games\Kotodama\resources")
        };

        Self {
            cache_dir: data_dir.join("cache"),
            logs_dir: data_dir.join("logs"),
            models_dir: data_dir.join("models"),
            patches_dir: data_dir.join("patches"),
            projects_dir: data_dir.join("projects"),
            tools_dir: data_dir.join("tools"),
            app_root,
            data_dir,
            resources_dir,
        }
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [
            &self.data_dir,
            &self.cache_dir,
            &self.logs_dir,
            &self.models_dir,
            &self.models_dir.join("gguf"),
            &self.patches_dir,
            &self.projects_dir,
            &self.tools_dir,
        ] {
            fs::create_dir_all(dir)
                .with_context(|| format!("Failed to create directory {}", dir.display()))?;
        }
        Ok(())
    }

    pub fn settings_path(&self) -> PathBuf {
        self.data_dir.join("settings.json")
    }

    pub fn tm_db_path(&self) -> PathBuf {
        self.cache_dir.join("translations.db")
    }

    pub fn glossary_path(&self) -> PathBuf {
        self.data_dir.join("glossary.json")
    }

    pub fn queue_path(&self) -> PathBuf {
        self.data_dir.join("queue.json")
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub game_dir: String,
    pub mode: String,
    pub local_model: String,
    pub local_gpu: bool,
    pub local_custom_model: String,
    pub cloud_provider: String,
    pub cloud_base_url: String,
    pub cloud_model: String,
    pub cloud_keys: HashMap<String, String>,
    pub cloud_parallel: u32,
    pub font_path: String,
    pub data_dir: String,
    pub threads: u32,
    pub export_dir: String,
    pub export_credit: bool,
    #[serde(default = "default_true")]
    pub save_backup: bool,
    #[serde(default = "default_true")]
    pub install_urm: bool,
    pub library_folders: Vec<String>,
    pub library_manual: Vec<String>,
    pub library_hidden: Vec<String>,
    pub library_covers: HashMap<String, String>,
    pub live_enabled: bool,
    pub live_autostart: bool,
    pub live_mode: String,
    pub live_font_scale: f64,
    pub live_opacity: f64,
    pub live_interval: f64,
    pub live_always: Vec<String>,
    pub live_never: Vec<String>,
    pub live_profiles: HashMap<String, serde_json::Value>,
    pub live_deep: bool,
    pub live_hotkey_toggle: String,
    pub live_hotkey_now: String,
    pub live_hotkey_region: String,
    pub check_updates: bool,
    pub context_memory: bool,
    pub auto_font: bool,
    pub age_rating: String,
    pub llm_profile: String,
    /// What the window close button does: "ask" (show dialog), "tray" (hide), "exit".
    pub close_behavior: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            game_dir: String::new(),
            mode: "local".to_string(),
            local_model: "qwen2.5-14b-abliterated-q5".to_string(),
            local_gpu: true,
            local_custom_model: String::new(),
            cloud_provider: "deepseek".to_string(),
            cloud_base_url: "https://api.deepseek.com/v1".to_string(),
            cloud_model: "deepseek-chat".to_string(),
            cloud_keys: HashMap::new(),
            cloud_parallel: 4,
            font_path: String::new(),
            data_dir: String::new(),
            threads: 0,
            export_dir: String::new(),
            export_credit: true,
            save_backup: true,
            install_urm: true,
            library_folders: Vec::new(),
            library_manual: Vec::new(),
            library_hidden: Vec::new(),
            library_covers: HashMap::new(),
            live_enabled: false,
            live_autostart: false,
            live_mode: "local".to_string(),
            live_font_scale: 1.0,
            live_opacity: 0.86,
            live_interval: 0.6,
            live_always: Vec::new(),
            live_never: Vec::new(),
            live_profiles: HashMap::new(),
            live_deep: true,
            live_hotkey_toggle: "Alt+T".to_string(),
            live_hotkey_now: "Alt+Y".to_string(),
            live_hotkey_region: "Alt+R".to_string(),
            check_updates: true,
            context_memory: true,
            auto_font: true,
            age_rating: "18+".to_string(),
            llm_profile: "auto".to_string(),
            close_behavior: "ask".to_string(),
        }
    }
}

const DPAPI_PREFIX: &str = "dpapi:v1:";

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn hex_decode(value: &str) -> Option<Vec<u8>> {
    let bytes = value.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        out.push(u8::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?);
    }
    Some(out)
}

#[cfg(target_os = "windows")]
fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len()).context("API-ключ слишком длинный")?,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .context("Windows DPAPI не смог зашифровать API-ключ")?;
    }
    let result = unsafe {
        if output.pbData.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec()
        }
    };
    unsafe {
        let _ = LocalFree(HLOCAL(output.pbData as *mut core::ffi::c_void));
    }
    Ok(result)
}

#[cfg(target_os = "windows")]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len()).context("Зашифрованный API-ключ слишком длинный")?,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .context("Windows DPAPI не смог расшифровать API-ключ")?;
    }
    let result = unsafe {
        if output.pbData.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec()
        }
    };
    unsafe {
        let _ = LocalFree(HLOCAL(output.pbData as *mut core::ffi::c_void));
    }
    Ok(result)
}

#[cfg(not(target_os = "windows"))]
fn dpapi_protect(_data: &[u8]) -> Result<Vec<u8>> {
    anyhow::bail!("Windows DPAPI недоступен на этой платформе")
}

#[cfg(not(target_os = "windows"))]
fn dpapi_unprotect(_data: &[u8]) -> Result<Vec<u8>> {
    anyhow::bail!("Windows DPAPI недоступен на этой платформе")
}

fn encrypt_setting_secret(plain: &str) -> Result<String> {
    let protected = dpapi_protect(plain.as_bytes())?;
    Ok(format!("{DPAPI_PREFIX}{}", hex_encode(&protected)))
}

fn decrypt_setting_secret(stored: &str) -> Option<String> {
    let encoded = stored.strip_prefix(DPAPI_PREFIX)?;
    let protected = hex_decode(encoded)?;
    let plain = dpapi_unprotect(&protected).ok()?;
    String::from_utf8(plain).ok()
}

fn backup_corrupt_settings(path: &Path) -> Option<PathBuf> {
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    let stamp = format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}_{:03}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        now.millisecond()
    );
    let name = format!(
        "{}.corrupt-{}.bak",
        path.file_name()?.to_string_lossy(),
        stamp
    );
    let backup = path.with_file_name(name);
    fs::copy(path, &backup).ok().map(|_| backup)
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        let raw = match fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(error) => {
                tracing::warn!("Не удалось прочитать settings.json: {error}");
                return Self::default();
            }
        };
        let mut parsed = match serde_json::from_str::<Settings>(&raw) {
            Ok(settings) => settings,
            Err(error) => {
                let backup = backup_corrupt_settings(path);
                tracing::warn!(
                    "settings.json повреждён: {error}; резервная копия: {:?}",
                    backup
                );
                return Self::default();
            }
        };
        let mut had_plaintext_keys = false;
        for value in parsed.cloud_keys.values_mut() {
            if value.starts_with(DPAPI_PREFIX) {
                match decrypt_setting_secret(value) {
                    Some(plain) => *value = plain,
                    None => {
                        tracing::warn!("Не удалось расшифровать один из сохранённых API-ключей");
                        value.clear();
                    }
                }
            } else if !value.is_empty() {
                had_plaintext_keys = true;
            }
        }
        if had_plaintext_keys && let Err(error) = parsed.save(path) {
            tracing::warn!("Не удалось зашифровать сохранённые API-ключи: {error}");
        }
        parsed
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut stored = self.clone();
        for value in stored.cloud_keys.values_mut() {
            if !value.is_empty() {
                *value = encrypt_setting_secret(value)
                    .context("Не удалось защитить API-ключ средствами Windows")?;
            }
        }
        let body = serde_json::to_string_pretty(&stored)?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, body)?;
        if let Ok(file) = fs::File::open(&tmp) {
            let _ = file.sync_all();
        }
        fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Serialize settings for the webview without credential material.
    /// `cloud_keys` stays in the in-memory Settings and in settings.json only.
    pub fn frontend_json(&self) -> serde_json::Value {
        let mut value = serde_json::to_value(self).unwrap_or(serde_json::Value::Null);
        if let Some(object) = value.as_object_mut() {
            object.remove("cloud_keys");
        }
        value
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuInfo {
    pub name: String,
    pub vram_gb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareInfo {
    pub ram_gb: f64,
    pub gpu_known: bool,
    pub gpu_error: Option<String>,
    pub recommended: String,
    pub gpus: Vec<GpuInfo>,
}

const HARDWARE_CACHE_TTL: Duration = Duration::from_secs(60);
static HARDWARE_CACHE: OnceLock<Mutex<Option<(Instant, HardwareInfo)>>> = OnceLock::new();

/// Hardware changes rarely need a fresh `nvidia-smi` call on every preview,
/// run start, or models-page refresh. Keep a short-lived process-wide cache.
pub fn detect_hardware() -> HardwareInfo {
    let cache = HARDWARE_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((at, info)) = guard.as_ref()
        && at.elapsed() < HARDWARE_CACHE_TTL
    {
        return info.clone();
    }
    let info = detect_hardware_uncached();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), info.clone()));
    }
    info
}

fn detect_hardware_uncached() -> HardwareInfo {
    let mut sys = System::new();
    sys.refresh_memory();
    let ram_gb = (sys.total_memory() as f64) / 1_073_741_824.0;

    let mut gpus = Vec::new();
    if let Ok(out) = Command::new("nvidia-smi")
        .args(["--query-gpu=name,memory.total", "--format=csv,noheader,nounits"])
        .output()
        && out.status.success()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if let Some((name, vram_mb)) = line.rsplit_once(',')
                && let Ok(mb) = vram_mb.trim().parse::<f64>()
            {
                gpus.push(GpuInfo {
                    name: name.trim().to_string(),
                    vram_gb: (mb / 1024.0 * 10.0).round() / 10.0,
                });
            }
        }
    }

    let max_vram = gpus.iter().map(|g| g.vram_gb).fold(0.0_f64, f64::max);
    let recommended = if max_vram >= 10.0 {
        "qwen2.5-14b-abliterated-q5"
    } else if max_vram >= 5.5 {
        "qwen2.5-7b-abliterated"
    } else {
        "qwen2.5-3b-instruct"
    }
    .to_string();

    HardwareInfo {
        ram_gb: (ram_gb * 10.0).round() / 10.0,
        gpu_known: !gpus.is_empty(),
        gpu_error: None,
        recommended,
        gpus,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPreset {
    pub id: String,
    pub title: String,
    pub description: String,
    pub filename: String,
    pub size_gb: f64,
    pub min_ram_gb: u32,
    pub installed: bool,
    pub bytes: u64,
    pub partial: Option<u64>,
    pub url: String,
    pub sha256: String,
}

pub fn built_in_presets(models_dir: &Path) -> Vec<ModelPreset> {
    let gguf_dir = models_dir.join("gguf");
    let specs = [
        (
            "qwen3-14b-abliterated",
            "Qwen 3 14B Q4 (Abliterated) — новый флагман 18+",
            "Новое поколение Qwen: лучше понимает сленг, идиомы и японский подтекст (~9.0 ГБ).",
            "mlabonne_Qwen3-14B-abliterated-Q4_K_M.gguf",
            9.0,
            16,
            "https://huggingface.co/bartowski/mlabonne_Qwen3-14B-abliterated-GGUF/resolve/main/mlabonne_Qwen3-14B-abliterated-Q4_K_M.gguf",
            "3fe972a7c6e847ec791453b89a7333d369fbde329cbd4cc9a4f0598854db5d54",
        ),
        (
            "gemma3-12b-abliterated",
            "Gemma 3 12B Q4 (Abliterated) — живой слог 18+",
            "Естественный литературный перевод с меньшим расходом VRAM (~7.3 ГБ).",
            "mlabonne_gemma-3-12b-it-abliterated-Q4_K_M.gguf",
            7.3,
            12,
            "https://huggingface.co/bartowski/mlabonne_gemma-3-12b-it-abliterated-GGUF/resolve/main/mlabonne_gemma-3-12b-it-abliterated-Q4_K_M.gguf",
            "d1702ca02f33f97c4763cc23041e90b1586c6b8ee33fedc1c62e62045a845d2b",
        ),
        (
            "qwen2.5-14b-abliterated-q5",
            "Qwen 2.5 14B Q5 (Abliterated) — проверенный 18+",
            "Максимум качества литературного перевода и 18+ без цензуры (~10.5 ГБ).",
            "Qwen2.5-14B-Instruct-abliterated-v2.Q5_K_M.gguf",
            10.5,
            16,
            "https://huggingface.co/RichardErkhov/huihui-ai_-_Qwen2.5-14B-Instruct-abliterated-v2-gguf/resolve/main/Qwen2.5-14B-Instruct-abliterated-v2.Q5_K_M.gguf",
            "82adeae296b6a86f9216a957df8210c5be1c661d9e19c0deaa6aa514948eec63",
        ),
        (
            "qwen3-8b-abliterated",
            "Qwen 3 8B Q4 (Abliterated) — быстрая 18+",
            "Быстрая модель нового поколения для видеокарт 8 ГБ VRAM и больших игр (~5.0 ГБ).",
            "mlabonne_Qwen3-8B-abliterated-Q4_K_M.gguf",
            5.0,
            8,
            "https://huggingface.co/bartowski/mlabonne_Qwen3-8B-abliterated-GGUF/resolve/main/mlabonne_Qwen3-8B-abliterated-Q4_K_M.gguf",
            "361557e69ad101ee22b1baf427283b7ddcf81bc7532b8cee8ac2c6b4d1b81ead",
        ),
        (
            "qwen2.5-7b-abliterated",
            "Qwen 2.5 7B Q4 (Abliterated) — баланс",
            "Быстрая и качественная локальная модель для видеокарт 6–8 ГБ VRAM.",
            "Qwen2.5-7B-Instruct-abliterated.Q4_K_M.gguf",
            4.7,
            8,
            "https://huggingface.co/mradermacher/Qwen2.5-7B-Instruct-abliterated-GGUF/resolve/main/Qwen2.5-7B-Instruct-abliterated.Q4_K_M.gguf",
            "72a55f16d3fe3647f5e4bd4a59bd3db000cc61f0e050f51993176e5bcbf0f93c",
        ),
        (
            "qwen2.5-3b-instruct",
            "Qwen 2.5 3B Q4 — лёгкая",
            "Подходит для слабых ПК и ноутбуков или перевода на CPU.",
            "qwen2.5-3b-instruct-q4_k_m.gguf",
            2.1,
            8,
            "https://huggingface.co/Qwen/Qwen2.5-3B-Instruct-GGUF/resolve/main/qwen2.5-3b-instruct-q4_k_m.gguf",
            "626b4a6678b86442240e33df819e00132d3ba7dddfe1cdc4fbb18e0a9615c62d",
        ),
    ];

    specs
        .into_iter()
        .map(|(id, title, description, filename, size_gb, min_ram_gb, url, sha256)| {
            let full_path = gguf_dir.join(filename);
            let part_path = gguf_dir.join(format!("{filename}.part"));
            let meta_bytes = fs::metadata(&full_path).map(|m| m.len()).unwrap_or(0);
            let installed = full_path.is_file() && meta_bytes > 10_000_000;
            let partial = fs::metadata(&part_path).ok().map(|m| m.len());
            ModelPreset {
                id: id.to_string(),
                title: title.to_string(),
                description: description.to_string(),
                filename: filename.to_string(),
                size_gb,
                min_ram_gb,
                installed,
                bytes: meta_bytes,
                partial,
                url: url.to_string(),
                sha256: sha256.to_string(),
            }
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudProvider {
    pub id: String,
    pub title: String,
    pub base_url: String,
    pub model: String,
    pub needs_key: bool,
    pub key_url: String,
    pub note: String,
}

pub fn built_in_providers() -> Vec<CloudProvider> {
    vec![
        CloudProvider {
            id: "deepseek".into(),
            title: "DeepSeek".into(),
            base_url: "https://api.deepseek.com/v1".into(),
            model: "deepseek-chat".into(),
            needs_key: true,
            key_url: "https://platform.deepseek.com/api_keys".into(),
            note: "Отличное качество русского и низкая цена.".into(),
        },
        CloudProvider {
            id: "gemini".into(),
            title: "Google Gemini".into(),
            base_url: "https://generativelanguage.googleapis.com/v1beta/openai".into(),
            model: "gemini-flash-latest".into(),
            needs_key: true,
            key_url: "https://aistudio.google.com/apikey".into(),
            note: "Большой контекст и высокая скорость (OpenAI-compatible endpoint).".into(),
        },
        CloudProvider {
            id: "openrouter".into(),
            title: "OpenRouter".into(),
            base_url: "https://openrouter.ai/api/v1".into(),
            model: "deepseek/deepseek-chat".into(),
            needs_key: true,
            key_url: "https://openrouter.ai/keys".into(),
            note: "Единый ключ для десятков моделей.".into(),
        },
        CloudProvider {
            id: "openai".into(),
            title: "OpenAI / Custom".into(),
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-4o-mini".into(),
            needs_key: true,
            key_url: "https://platform.openai.com/api-keys".into(),
            note: "Совместимо с любым OpenAI-like API.".into(),
        },
        CloudProvider {
            id: "lmstudio".into(),
            title: "LM Studio / Ollama".into(),
            base_url: "http://127.0.0.1:1234/v1".into(),
            model: "local-model".into(),
            needs_key: false,
            key_url: String::new(),
            note: "Локальный сервер без API-ключа.".into(),
        },
    ]
}

struct SharedLogWriter(std::sync::Arc<std::sync::Mutex<fs::File>>);

impl std::io::Write for SharedLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Ok(mut f) = self.0.lock() {
            let _ = f.write_all(buf);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if let Ok(mut f) = self.0.lock() {
            let _ = f.flush();
        }
        Ok(())
    }
}

/// Rotate kotodama.log -> kotodama.prev.log and initialize file tracing.
pub fn init_logging(logs_dir: &Path) {
    let _ = fs::create_dir_all(logs_dir);
    let cur = logs_dir.join("kotodama.log");
    let prev = logs_dir.join("kotodama.prev.log");
    if cur.exists() {
        let _ = fs::remove_file(&prev);
        let _ = fs::rename(&cur, &prev);
    }
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    if let Ok(file) = fs::OpenOptions::new().create(true).write(true).truncate(true).open(&cur) {
        let shared = std::sync::Arc::new(std::sync::Mutex::new(file));
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(move || SharedLogWriter(shared.clone()))
            .try_init();
    } else {
        let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn settings_roundtrip_default() {
        let s = Settings::default();
        assert_eq!(s.mode, "local");
        assert!(s.auto_font);
        assert_eq!(s.age_rating, "18+");
        assert_eq!(s.close_behavior, "ask");
    }

    #[test]
    fn legacy_settings_without_close_behavior_still_load() {
        let s: Settings = serde_json::from_str(r#"{"mode":"local","auto_font":false}"#).unwrap();
        assert_eq!(s.mode, "local");
        assert!(!s.auto_font);
        assert_eq!(s.close_behavior, "ask");
    }

    #[test]
    fn model_preset_urls_match_their_filenames() {
        let presets = built_in_presets(Path::new(r"C:\__kotodama_models__"));
        assert!(presets.len() >= 6);
        let mut ids = HashSet::new();
        for p in &presets {
            assert!(ids.insert(p.id.clone()), "duplicate preset id: {}", p.id);
            assert!(p.url.starts_with("https://"), "preset URL must be https: {}", p.url);
            assert!(
                p.url.ends_with(&p.filename),
                "preset {} URL does not point to its filename {}: {}",
                p.id,
                p.filename,
                p.url
            );
            assert_eq!(p.sha256.len(), 64, "preset {} must pin SHA-256", p.id);
            assert!(
                p.sha256.chars().all(|c| c.is_ascii_hexdigit()),
                "preset {} has a non-hex SHA-256",
                p.id
            );
        }
    }

    #[test]
    fn frontend_json_never_contains_cloud_keys() {
        let mut settings = Settings::default();
        settings
            .cloud_keys
            .insert("gemini".into(), "super-secret-test-key".into());
        let public = settings.frontend_json();
        assert!(public.get("cloud_keys").is_none());
        assert!(!public.to_string().contains("super-secret-test-key"));
        // Internal storage must remain intact and serializable for persistence.
        assert_eq!(
            settings.cloud_keys.get("gemini").map(String::as_str),
            Some("super-secret-test-key")
        );
        let persisted = serde_json::to_value(&settings).unwrap();
        assert_eq!(
            persisted["cloud_keys"]["gemini"].as_str(),
            Some("super-secret-test-key")
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn cloud_keys_are_dpapi_protected_at_rest_and_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "kotodama_settings_dpapi_{}_{}",
            std::process::id(),
            time::OffsetDateTime::now_utc().unix_timestamp_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut settings = Settings::default();
        settings
            .cloud_keys
            .insert("gemini".into(), "super-secret-dpapi-test".into());
        settings.save(&path).unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("super-secret-dpapi-test"));
        assert!(raw.contains(DPAPI_PREFIX));
        let loaded = Settings::load(&path);
        assert_eq!(
            loaded.cloud_keys.get("gemini").map(String::as_str),
            Some("super-secret-dpapi-test")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_settings_are_backed_up_before_default_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "kotodama_settings_corrupt_{}_{}",
            std::process::id(),
            time::OffsetDateTime::now_utc().unix_timestamp_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        fs::write(&path, "{not valid json").unwrap();
        let _ = Settings::load(&path);
        let backups = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("settings.json.corrupt-"))
            .count();
        assert_eq!(backups, 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
