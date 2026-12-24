use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result};
use time::OffsetDateTime;
use kotodama_engines::detect_game;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueItem {
    pub path: String,
    pub title: String,
    pub engine: String,
    pub mode: String,
    #[serde(default)]
    pub options: Value,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueueState {
    #[serde(default)]
    pub items: Vec<QueueItem>,
    #[serde(default)]
    pub shutdown_on_finish: bool,
}

pub struct QueueManager;

static QUEUE_IO_LOCK: Mutex<()> = Mutex::new(());

fn queue_io_lock() -> MutexGuard<'static, ()> {
    QUEUE_IO_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl QueueManager {
    fn load_unlocked(path: &Path) -> Result<QueueState> {
        match fs::read_to_string(path) {
            Ok(raw) if raw.trim().is_empty() => Ok(QueueState::default()),
            Ok(raw) => serde_json::from_str::<QueueState>(&raw)
                .with_context(|| format!("Не удалось разобрать очередь {}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(QueueState::default())
            }
            Err(error) => Err(error)
                .with_context(|| format!("Не удалось прочитать очередь {}", path.display())),
        }
    }

    pub fn load(path: &Path) -> Result<QueueState> {
        let _guard = queue_io_lock();
        Self::load_unlocked(path)
    }

    fn save_unlocked(path: &Path, queue: &QueueState) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(queue)?;
        let tmp = path.with_extension("json.tmp");
        let result = (|| -> Result<()> {
            let mut file = File::create(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    pub fn save(path: &Path, queue: &QueueState) -> Result<()> {
        let _guard = queue_io_lock();
        Self::save_unlocked(path, queue)
    }

    fn norm_key(path: &str) -> String {
        path.trim()
            .trim_end_matches(['\\', '/'])
            .replace('/', "\\")
            .to_lowercase()
    }

    pub fn add(
        queue_path: &Path,
        game_path: &str,
        mode: Option<&str>,
        options: Option<Value>,
    ) -> Result<(bool, QueueState)> {
        let _guard = queue_io_lock();
        let mut q = Self::load_unlocked(queue_path)?;
        let p = Path::new(game_path);
        let det = detect_game(p);
        let canonical_path = if det.ok && !det.path.is_empty() {
            det.path.clone()
        } else {
            game_path.trim().to_string()
        };
        let target_key = Self::norm_key(&canonical_path);
        if q.items.iter().any(|it| Self::norm_key(&it.path) == target_key) {
            return Ok((false, q));
        }
        let opts = options.unwrap_or(Value::Object(Default::default()));
        let resolved_mode = mode
            .map(str::to_string)
            .or_else(|| opts.get("mode").and_then(|v| v.as_str()).map(str::to_string))
            .unwrap_or_else(|| "local".to_string());
        let title = if !det.name.trim().is_empty() {
            det.name.clone()
        } else {
            Path::new(&canonical_path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Игра")
                .to_string()
        };

        q.items.push(QueueItem {
            path: canonical_path,
            title,
            engine: det.engine_short,
            mode: resolved_mode,
            options: opts,
            status: "pending".into(),
            error: None,
        });
        Self::save_unlocked(queue_path, &q)?;
        Ok((true, q))
    }

    pub fn update_status(queue_path: &Path, game_path: &str, status: &str, error: &str) -> Result<QueueState> {
        let _guard = queue_io_lock();
        let mut q = Self::load_unlocked(queue_path)?;
        let key = Self::norm_key(game_path);
        if let Some(it) = q.items.iter_mut().find(|x| Self::norm_key(&x.path) == key) {
            it.status = status.to_string();
            it.error = if error.is_empty() {
                None
            } else {
                Some(error.to_string())
            };
        }
        Self::save_unlocked(queue_path, &q)?;
        Ok(q)
    }

    pub fn remove(queue_path: &Path, game_path: &str) -> Result<QueueState> {
        let _guard = queue_io_lock();
        let mut q = Self::load_unlocked(queue_path)?;
        let key = Self::norm_key(game_path);
        q.items.retain(|it| Self::norm_key(&it.path) != key);
        Self::save_unlocked(queue_path, &q)?;
        Ok(q)
    }

    pub fn clear(queue_path: &Path) -> Result<QueueState> {
        let _guard = queue_io_lock();
        let q = QueueState::default();
        Self::save_unlocked(queue_path, &q)?;
        Ok(q)
    }

    pub fn set_shutdown(queue_path: &Path, enabled: bool) -> Result<QueueState> {
        let _guard = queue_io_lock();
        let mut q = Self::load_unlocked(queue_path)?;
        q.shutdown_on_finish = enabled;
        Self::save_unlocked(queue_path, &q)?;
        Ok(q)
    }

    /// Called once at application startup. A worker cannot still be alive at
    /// that point, so a persisted `running` state is a leftover from a crash,
    /// reload, or forced exit; put the item back into the runnable queue.
    pub fn recover_interrupted(queue_path: &Path) -> Result<usize> {
        let _guard = queue_io_lock();
        let mut q = Self::load_unlocked(queue_path)?;
        let mut recovered = 0usize;
        for item in &mut q.items {
            if item.status == "running" {
                item.status = "pending".into();
                item.error = Some("Предыдущий запуск был прерван — задача снова в очереди.".into());
                recovered += 1;
            }
        }
        if recovered > 0 {
            Self::save_unlocked(queue_path, &q)?;
        }
        Ok(recovered)
    }
}

pub struct SaveSentinel;

impl SaveSentinel {
    const SAVE_DIRS: [&str; 10] = [
        "save", "saves", "Save", "Saves", "Saved", "savedata", "SaveData", "AppData", "www/save", "game/saves",
    ];
    const SAVE_EXTS: [&str; 7] = [
        "rpgsave", "sav", "save", "rxdata", "rvdata2", "rvdata", "dat",
    ];

    fn external_save_dirs(game_path: &Path) -> Vec<PathBuf> {
        let mut tokens = HashSet::new();
        for tok in [
            game_path.file_name().and_then(|s| s.to_str()),
            game_path.parent().and_then(|p| p.file_name()).and_then(|s| s.to_str()),
        ]
        .into_iter()
        .flatten()
        {
            let low = tok.to_lowercase();
            if low.len() >= 4 {
                tokens.insert(low.clone());
            }
            let base = low.split(['-', '_']).next().unwrap_or("").trim();
            if base.len() >= 4 {
                tokens.insert(base.to_string());
            }
        }

        let mut candidates = Vec::new();
        if let Ok(appdata) = std::env::var("APPDATA") {
            let p = PathBuf::from(appdata);
            candidates.push(p.join("RenPy"));
            candidates.push(p.join("Godot").join("app_userdata"));
        }
        if let Ok(localappdata) = std::env::var("LOCALAPPDATA") {
            candidates.push(PathBuf::from(localappdata));
        }
        if let Ok(userprof) = std::env::var("USERPROFILE") {
            candidates.push(PathBuf::from(userprof).join("AppData").join("LocalLow"));
        }

        let mut found = Vec::new();
        for root in candidates {
            if !root.is_dir() {
                continue;
            }
            let is_locallow = root.file_name().and_then(|s| s.to_str()) == Some("LocalLow");
            if let Ok(entries) = fs::read_dir(&root) {
                for sub in entries.flatten() {
                    let sub_path = sub.path();
                    if !sub_path.is_dir() {
                        continue;
                    }
                    let sname = sub.file_name().to_string_lossy().to_lowercase();
                    if sname.len() >= 4 && tokens.iter().any(|t| sname.contains(t) || t.contains(&sname)) {
                        found.push(sub_path);
                    } else if is_locallow
                        && let Ok(children) = fs::read_dir(&sub_path)
                    {
                        for ch in children.flatten() {
                            let ch_path = ch.path();
                            if ch_path.is_dir() {
                                let cname = ch.file_name().to_string_lossy().to_lowercase();
                                if cname.len() >= 4 && tokens.iter().any(|t| cname.contains(t) || t.contains(&cname)) {
                                    found.push(ch_path);
                                }
                            }
                        }
                    }
                }
            }
        }
        found
    }

    pub fn find_save_files(game_path: &Path) -> Vec<PathBuf> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();

        let mut push_file = |p: PathBuf| {
            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let dedup_key = p.to_string_lossy().to_lowercase();
            if p.is_file() && !fname.starts_with("saves_backup_") && seen.insert(dedup_key) {
                out.push(p);
            }
        };

        for rel in Self::SAVE_DIRS {
            let full = game_path.join(rel);
            if full.is_dir() {
                for entry in WalkDir::new(&full).into_iter().flatten() {
                    if entry.file_type().is_file() {
                        push_file(entry.into_path());
                    }
                }
            }
        }

        for entry in WalkDir::new(game_path).max_depth(2).into_iter().flatten() {
            if entry.file_type().is_file()
                && let Some(ext) = entry.path().extension().and_then(|e| e.to_str())
                && Self::SAVE_EXTS.contains(&ext.to_ascii_lowercase().as_str())
            {
                push_file(entry.into_path());
            }
        }

        for ext_dir in Self::external_save_dirs(game_path) {
            for entry in WalkDir::new(ext_dir).into_iter().flatten() {
                if entry.file_type().is_file() {
                    let ext_ok = entry
                        .path()
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| Self::SAVE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
                        .unwrap_or(false);
                    let name_low = entry.file_name().to_string_lossy().to_lowercase();
                    if ext_ok || name_low.contains("save") || name_low.contains("persistent") {
                        push_file(entry.into_path());
                    }
                }
            }
        }
        out
    }

    pub fn backup_saves(game_dir: &Path) -> Result<(usize, Option<PathBuf>)> {
        let files = Self::find_save_files(game_dir);
        if files.is_empty() {
            return Ok((0, None));
        }
        let backup_dir = game_dir.join("Kotodama_Saves_Backup");
        fs::create_dir_all(&backup_dir)?;
        let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
        let ts = format!(
            "{:04}{:02}{:02}_{:02}{:02}{:02}",
            now.year(),
            u8::from(now.month()),
            now.day(),
            now.hour(),
            now.minute(),
            now.second()
        );
        let zip_path = backup_dir.join(format!("saves_backup_{ts}.zip"));
        let tmp_path = backup_dir.join(format!("saves_backup_{ts}.zip.tmp"));
        let write_result = (|| -> Result<File> {
            let file = File::create(&tmp_path)?;
            let mut zip = ZipWriter::new(file);
            let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

            let mut buf = Vec::new();
            let mut used_arcs: HashSet<String> = HashSet::new();
            for f in &files {
                let mut arc = match f.strip_prefix(game_dir) {
                    Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
                    Err(_) => {
                        let parent_name = f.parent().and_then(|p| p.file_name()).and_then(|s| s.to_str()).unwrap_or("ext");
                        let file_name = f.file_name().and_then(|s| s.to_str()).unwrap_or("save.dat");
                        format!("appdata/{parent_name}/{file_name}")
                    }
                };
                if !used_arcs.insert(arc.clone()) {
                    let mut n = 2usize;
                    loop {
                        let cand = format!("{n}_{arc}");
                        if used_arcs.insert(cand.clone()) {
                            arc = cand;
                            break;
                        }
                        n += 1;
                    }
                }
                zip.start_file(arc, options)?;
                buf.clear();
                File::open(f)?.read_to_end(&mut buf)?;
                zip.write_all(&buf)?;
            }
            Ok(zip.finish()?)
        })();
        let file = match write_result {
            Ok(file) => file,
            Err(error) => {
                let _ = fs::remove_file(&tmp_path);
                return Err(error);
            }
        };
        let _ = file.sync_all();
        drop(file);
        if let Err(error) = fs::rename(&tmp_path, &zip_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(error.into());
        }

        Self::prune_backups(&backup_dir, 10);
        Ok((files.len(), Some(zip_path)))
    }

    fn prune_backups(backup_dir: &Path, max_keep: usize) {
        let mut zips: Vec<_> = fs::read_dir(backup_dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("saves_backup_"))
            .collect();
        if zips.len() <= max_keep {
            return;
        }
        zips.sort_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
        for old in &zips[..zips.len() - max_keep] {
            let _ = fs::remove_file(old.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_queue_path(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "kotodama_queue_{tag}_{}_{}",
            std::process::id(),
            TEST_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root.join("queue.json")
    }

    #[test]
    fn atomic_roundtrip_and_corrupt_file_is_reported_not_replaced() {
        let path = temp_queue_path("roundtrip");
        let (added, q) = QueueManager::add(&path, "C:/games/Alpha", None, None).unwrap();
        assert!(added);
        assert_eq!(q.items.len(), 1);
        assert_eq!(QueueManager::load(&path).unwrap().items.len(), 1);
        assert!(!path.with_extension("json.tmp").exists());

        fs::write(&path, b"{broken json").unwrap();
        assert!(QueueManager::load(&path).is_err());
        assert!(QueueManager::add(&path, "C:/games/Beta", None, None).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{broken json");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn interrupted_running_item_is_requeued() {
        let path = temp_queue_path("recover");
        QueueManager::add(&path, "C:/games/Alpha", None, None).unwrap();
        QueueManager::add(&path, "C:/games/Beta", None, None).unwrap();
        QueueManager::update_status(&path, "C:/games/Alpha", "running", "").unwrap();
        let recovered = QueueManager::recover_interrupted(&path).unwrap();
        assert_eq!(recovered, 1);
        let q = QueueManager::load(&path).unwrap();
        assert_eq!(q.items[0].status, "pending");
        assert!(q.items[0].error.as_deref().unwrap_or("").contains("прерван"));
        assert_eq!(q.items[1].status, "pending");
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn concurrent_adds_do_not_lose_queue_items() {
        let path = temp_queue_path("concurrent");
        std::thread::scope(|scope| {
            for index in 0..16 {
                let path = path.clone();
                scope.spawn(move || {
                    let game = format!("C:/games/Game{index}");
                    let (added, _) = QueueManager::add(&path, &game, None, None).unwrap();
                    assert!(added);
                });
            }
        });
        let q = QueueManager::load(&path).unwrap();
        assert_eq!(q.items.len(), 16);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
