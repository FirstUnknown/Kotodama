use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BackupManifest {
    pub game_dir: String,
    pub created_at: i64,
    /// Relative paths (from game root) backed up inside backup storage before overwrite.
    pub modified_files: Vec<String>,
    /// Relative paths created cleanly by Kotodama (deleted on restore).
    pub added_files: Vec<String>,
}

pub struct BackupManager;

impl BackupManager {
    pub fn backup_root(project_dir: &Path) -> PathBuf {
        project_dir.join("backup")
    }

    pub fn manifest_path(project_dir: &Path) -> PathBuf {
        Self::backup_root(project_dir).join("manifest.json")
    }

    pub fn load_manifest(project_dir: &Path, game_dir: &Path) -> BackupManifest {
        Self::try_load_manifest(project_dir, game_dir).unwrap_or_else(|_| Self::empty_manifest(game_dir))
    }

    /// Read and validate the manifest. Missing file is an empty manifest; unreadable
    /// or malformed manifest is an error so a restore never silently destroys backups.
    pub fn try_load_manifest(project_dir: &Path, game_dir: &Path) -> Result<BackupManifest> {
        let mp = Self::manifest_path(project_dir);
        if !mp.is_file() {
            return Ok(Self::empty_manifest(game_dir));
        }
        let s = fs::read_to_string(&mp)?;
        let mut manifest: BackupManifest = serde_json::from_str(&s)?;
        // Rewrite Windows separators in path lists to a canonical form.
        for rel in manifest.modified_files.iter_mut().chain(manifest.added_files.iter_mut()) {
            *rel = rel.replace('\\', "/");
        }
        Ok(manifest)
    }

    fn empty_manifest(game_dir: &Path) -> BackupManifest {
        BackupManifest {
            game_dir: game_dir.display().to_string(),
            created_at: Utc::now().timestamp(),
            modified_files: Vec::new(),
            added_files: Vec::new(),
        }
    }

    pub fn save_manifest(project_dir: &Path, manifest: &BackupManifest) -> Result<()> {
        let mp = Self::manifest_path(project_dir);
        if let Some(parent) = mp.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = mp.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(manifest)?)?;
        if let Ok(file) = fs::File::open(&tmp) {
            let _ = file.sync_all();
        }
        fs::rename(&tmp, &mp)?;
        Ok(())
    }

    fn safe_backup_rel(rel: &str) -> Result<String> {
        let norm = rel.replace('\\', "/");
        if norm.is_empty()
            || Path::new(&norm).is_absolute()
            || Path::new(&norm).components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            bail!("Некорректный путь в манифесте бэкапа: {rel}");
        }
        Ok(norm)
    }

    /// Snapshot an existing game file before modifying it (idempotent: preserves earliest original).
    pub fn snapshot_file(project_dir: &Path, game_dir: &Path, rel_path: &str) -> Result<()> {
        let rel_norm = Self::safe_backup_rel(rel_path)?;
        let src = game_dir.join(&rel_norm);
        if !src.is_file() {
            return Ok(());
        }
        let dst = Self::backup_root(project_dir).join("files").join(&rel_norm);
        if !dst.exists() {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&src, &dst)?;
        }
        let mut manifest = Self::try_load_manifest(project_dir, game_dir)?;
        if !manifest.modified_files.contains(&rel_norm) {
            manifest.modified_files.push(rel_norm);
            Self::save_manifest(project_dir, &manifest)?;
        }
        Ok(())
    }

    /// Record a brand-new file created by Kotodama so restore removes it cleanly.
    pub fn record_added_file(project_dir: &Path, game_dir: &Path, rel_path: &str) -> Result<()> {
        let rel_norm = Self::safe_backup_rel(rel_path)?;
        let mut manifest = Self::try_load_manifest(project_dir, game_dir)?;
        if !manifest.added_files.contains(&rel_norm) {
            manifest.added_files.push(rel_norm);
            Self::save_manifest(project_dir, &manifest)?;
        }
        Ok(())
    }

    /// Restore modified files from snapshot and remove Kotodama-created files.
    pub fn restore_game(project_dir: &Path, game_dir: &Path) -> Result<(usize, usize)> {
        let manifest_path = Self::manifest_path(project_dir);
        if !manifest_path.is_file() {
            bail!("Backup manifest not found: {}", manifest_path.display());
        }
        let manifest = Self::try_load_manifest(project_dir, game_dir)?;
        let files_dir = Self::backup_root(project_dir).join("files");
        let mut restored = 0usize;
        let mut removed = 0usize;

        // Validate everything before touching the game: every recorded backup must
        // exist and every recorded path must stay inside the game directory.
        for rel in &manifest.modified_files {
            let norm = Self::safe_backup_rel(rel)?;
            let bak = files_dir.join(&norm);
            if !bak.is_file() {
                bail!("Backup file missing for recorded modification: {rel}");
            }
        }
        for rel in &manifest.added_files {
            Self::safe_backup_rel(rel)?;
        }

        for rel in &manifest.modified_files {
            let norm = Self::safe_backup_rel(rel)?;
            let bak = files_dir.join(&norm);
            let target = game_dir.join(&norm);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            if fs::copy(&bak, &target).is_err() {
                bail!("Failed to restore backup for: {rel}");
            }
            restored += 1;
        }

        for rel in &manifest.added_files {
            let norm = Self::safe_backup_rel(rel)?;
            let target = game_dir.join(&norm);
            if !target.is_file() {
                continue;
            }
            if fs::remove_file(&target).is_err() {
                bail!("Failed to remove added file: {rel}");
            }
            removed += 1;
            // Prune empty Kotodama-created subdirectories without touching game root
            let mut parent = target.parent();
            while let Some(dir) = parent {
                if dir == game_dir || !dir.starts_with(game_dir) {
                    break;
                }
                let is_empty = fs::read_dir(dir).map(|mut d| d.next().is_none()).unwrap_or(false);
                if is_empty {
                    let _ = fs::remove_dir(dir);
                    parent = dir.parent();
                } else {
                    break;
                }
            }
        }

        let mp = Self::manifest_path(project_dir);
        if mp.is_file() {
            fs::remove_file(&mp)?;
        }
        if files_dir.is_dir() {
            fs::remove_dir_all(&files_dir)?;
        }

        Ok((restored, removed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_and_restore_roundtrip() {
        let base = std::env::temp_dir().join("kotodama_bak_test");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("data.json"), "{\"text\":\"Hello\"}").unwrap();

        BackupManager::snapshot_file(&proj_dir, &game_dir, "data.json").unwrap();
        fs::write(game_dir.join("data.json"), "{\"text\":\"Привет\"}").unwrap();
        fs::write(game_dir.join("zz_kotodama.rpy"), "# hook").unwrap();
        BackupManager::record_added_file(&proj_dir, &game_dir, "zz_kotodama.rpy").unwrap();

        let (restored, removed) = BackupManager::restore_game(&proj_dir, &game_dir).unwrap();
        assert_eq!(restored, 1);
        assert_eq!(removed, 1);
        assert_eq!(fs::read_to_string(game_dir.join("data.json")).unwrap(), "{\"text\":\"Hello\"}");
        assert!(!game_dir.join("zz_kotodama.rpy").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_without_manifest_fails() {
        let base = std::env::temp_dir().join("kotodama_bak_test_nomanifest");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        fs::create_dir_all(&game_dir).unwrap();
        // No manifest created at all
        let res = BackupManager::restore_game(&base.join("proj"), &game_dir);
        assert!(res.is_err());
        // Backup storage must survive (not deleted)
        assert!(!base.join("proj").join("backup").join("manifest.json").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn corrupt_manifest_preserves_backup_files() {
        let base = std::env::temp_dir().join("kotodama_bak_test_corrupt");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("data.json"), "original").unwrap();
        BackupManager::snapshot_file(&proj_dir, &game_dir, "data.json").unwrap();
        fs::write(BackupManager::manifest_path(&proj_dir), "{not json").unwrap();

        let res = BackupManager::restore_game(&proj_dir, &game_dir);
        assert!(res.is_err());
        assert!(BackupManager::manifest_path(&proj_dir).is_file());
        assert!(BackupManager::backup_root(&proj_dir).join("files").join("data.json").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn unsafe_manifest_path_fails_without_touching_game() {
        let base = std::env::temp_dir().join("kotodama_bak_test_unsafe");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        let outside = base.join("outside.txt");
        fs::write(&outside, "outside").unwrap();
        let manifest = BackupManifest {
            game_dir: game_dir.display().to_string(),
            created_at: 0,
            modified_files: vec!["../outside.txt".into()],
            added_files: vec![],
        };
        BackupManager::save_manifest(&proj_dir, &manifest).unwrap();
        let res = BackupManager::restore_game(&proj_dir, &game_dir);
        assert!(res.is_err());
        assert_eq!(fs::read_to_string(&outside).unwrap(), "outside");
        let _ = fs::remove_dir_all(&base);
    }
}
