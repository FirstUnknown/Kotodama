use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

fn read_chunk(file: &mut fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// Byte-for-byte comparison used to verify a snapshot before it can ever be
/// trusted for restore. A size-only check misses same-length partial/corrupt copies.
fn files_identical(a: &Path, b: &Path) -> Result<bool> {
    if fs::metadata(a)?.len() != fs::metadata(b)?.len() {
        return Ok(false);
    }
    let mut fa = fs::File::open(a)?;
    let mut fb = fs::File::open(b)?;
    let mut ba = [0u8; 64 * 1024];
    let mut bb = [0u8; 64 * 1024];
    loop {
        let na = read_chunk(&mut fa, &mut ba)?;
        let nb = read_chunk(&mut fb, &mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

fn file_sha256(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = read_chunk(&mut file, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[derive(Debug, Serialize, Deserialize)]
struct SnapshotMarker {
    size: u64,
    sha256: String,
}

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
            created_at: time::OffsetDateTime::now_utc().unix_timestamp(),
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

    fn snapshot_marker_path(project_dir: &Path, rel: &str) -> PathBuf {
        Self::backup_root(project_dir)
            .join("completed")
            .join(format!("{rel}.ok"))
    }

    /// A completion marker is written only after a snapshot was copied to a temp
    /// file outside the scanned `files/` tree, byte-verified, synced, and renamed.
    /// Its stored length is checked against the snapshot before it is trusted.
    fn snapshot_marker_matches(project_dir: &Path, rel: &str, snapshot: &Path) -> bool {
        let Ok(raw) = fs::read_to_string(Self::snapshot_marker_path(project_dir, rel)) else {
            return false;
        };
        let metadata = fs::metadata(snapshot).ok();
        let Some(metadata) = metadata else {
            return false;
        };
        // Legacy markers (a bare length) cannot detect same-size corruption;
        // new markers use a cryptographic digest as well.
        if let Ok(expected) = raw.trim().parse::<u64>() {
            return metadata.len() == expected;
        }
        let Ok(marker) = serde_json::from_str::<SnapshotMarker>(raw.trim()) else {
            return false;
        };
        metadata.len() == marker.size
            && file_sha256(snapshot).is_ok_and(|actual| actual.eq_ignore_ascii_case(&marker.sha256))
    }

    fn mark_snapshot_complete(project_dir: &Path, rel: &str, snapshot: &Path) -> Result<()> {
        let marker = Self::snapshot_marker_path(project_dir, rel);
        if let Some(parent) = marker.parent() {
            fs::create_dir_all(parent)?;
        }
        let size = fs::metadata(snapshot)?.len();
        let tmp = marker.with_extension("ok.tmp");
        let body = serde_json::to_vec(&SnapshotMarker {
            size,
            sha256: file_sha256(snapshot)?,
        })?;
        fs::write(&tmp, body)?;
        if let Ok(file) = fs::File::open(&tmp) {
            let _ = file.sync_all();
        }
        fs::rename(&tmp, &marker)?;
        Ok(())
    }

    fn quarantine_untrusted_snapshot(project_dir: &Path, rel: &str) -> Result<()> {
        let root = Self::backup_root(project_dir);
        let dst = root.join("files").join(rel);
        if !dst.is_file() {
            return Ok(());
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let flat = rel.replace('/', "__").replace('\\', "__");
        let quarantine = root
            .join("quarantine")
            .join(format!("{flat}.{stamp}.unverified"));
        if let Some(parent) = quarantine.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&dst, &quarantine)?;
        let _ = fs::remove_file(Self::snapshot_marker_path(project_dir, rel));
        Ok(())
    }

    /// Copy into `backup/tmp` (outside the scanned files tree), verify content,
    /// fsync, atomically rename into place, then mark complete. `files/` never
    /// exposes a partial snapshot and reconcile never promotes an unmarked orphan.
    fn copy_snapshot_atomic(project_dir: &Path, src: &Path, rel: &str, dst: &Path) -> Result<()> {
        let root = Self::backup_root(project_dir);
        let tmp_dir = root.join("tmp");
        fs::create_dir_all(&tmp_dir)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let flat = rel.replace('/', "__").replace('\\', "__");
        let tmp = tmp_dir.join(format!("{flat}.{}.{stamp}.tmp", std::process::id()));
        let mut renamed = false;
        let result = (|| -> Result<()> {
            fs::copy(src, &tmp)?;
            if let Ok(file) = fs::File::open(&tmp) {
                let _ = file.sync_all();
            }
            if !files_identical(src, &tmp)? {
                bail!("Резервная копия файла {rel} не совпадает с исходником; исходник не изменён");
            }
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::rename(&tmp, dst)?;
            renamed = true;
            Self::mark_snapshot_complete(project_dir, rel, dst)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
            if renamed {
                let _ = fs::remove_file(dst);
                let _ = fs::remove_file(Self::snapshot_marker_path(project_dir, rel));
            }
        }
        result
    }

    /// Snapshot an existing game file before modifying it (idempotent: preserves earliest original).
    pub fn snapshot_file(project_dir: &Path, game_dir: &Path, rel_path: &str) -> Result<()> {
        let rel_norm = Self::safe_backup_rel(rel_path)?;
        let src = game_dir.join(&rel_norm);
        if !src.is_file() {
            return Ok(());
        }
        let dst = Self::backup_root(project_dir).join("files").join(&rel_norm);
        let mut manifest = Self::try_load_manifest(project_dir, game_dir)?;
        let in_modified = manifest.modified_files.contains(&rel_norm);
        let in_added = manifest.added_files.contains(&rel_norm);
        if in_added && !dst.is_file() {
            // Kotodama created this file and it has no pre-existing snapshot:
            // keep it classified as "added" so restore removes it again.
            return Ok(());
        }
        if dst.exists() && !dst.is_file() {
            bail!("Путь резервной копии занят каталогом: {}", dst.display());
        }
        let marker_valid =
            dst.is_file() && Self::snapshot_marker_matches(project_dir, &rel_norm, &dst);
        // Manifest membership is the legacy completion record (old snapshots have
        // no marker). New snapshots need a valid completion marker. An arbitrary
        // orphan file under files/ is never trusted.
        let trusted = in_modified || in_added || marker_valid;
        if dst.is_file() && !trusted {
            Self::quarantine_untrusted_snapshot(project_dir, &rel_norm)?;
        }
        if !dst.is_file() {
            Self::copy_snapshot_atomic(project_dir, &src, &rel_norm, &dst)?;
        }
        let mut manifest_changed = false;
        if in_added {
            // A snapshot exists, so the path pre-dated Kotodama. Older versions
            // could also record it in added_files; prefer the recoverable
            // classification so restore never deletes a pre-existing file.
            manifest.added_files.retain(|r| r != &rel_norm);
            manifest_changed = true;
        }
        if !manifest.modified_files.contains(&rel_norm) {
            manifest.modified_files.push(rel_norm);
            manifest_changed = true;
        }
        if manifest_changed {
            Self::save_manifest(project_dir, &manifest)?;
        }
        Ok(())
    }

    /// Record a brand-new file created by Kotodama so restore removes it cleanly.
    pub fn record_added_file(project_dir: &Path, game_dir: &Path, rel_path: &str) -> Result<()> {
        let rel_norm = Self::safe_backup_rel(rel_path)?;
        let mut manifest = Self::try_load_manifest(project_dir, game_dir)?;
        let snapshot = Self::backup_root(project_dir).join("files").join(&rel_norm);
        if snapshot.is_file() {
            // There is a pre-existing snapshot for this path. Older versions of
            // the engines listed such files as added-only (no modified entry);
            // promote them so restore keeps the user's original. Never let the
            // early "already added" return bypass this check.
            let mut changed = false;
            if manifest.added_files.contains(&rel_norm) {
                manifest.added_files.retain(|r| r != &rel_norm);
                changed = true;
            }
            if !manifest.modified_files.contains(&rel_norm) {
                manifest.modified_files.push(rel_norm);
                changed = true;
            }
            if changed {
                Self::save_manifest(project_dir, &manifest)?;
            }
            return Ok(());
        }
        if manifest.added_files.contains(&rel_norm) || manifest.modified_files.contains(&rel_norm) {
            return Ok(());
        }
        manifest.added_files.push(rel_norm);
        Self::save_manifest(project_dir, &manifest)?;
        Ok(())
    }

    /// Record a modified file only if a complete snapshot exists. Unlike blindly
    /// pushing the path, this keeps the manifest restorable (restore validates
    /// that every modified entry has a backup file).
    pub fn record_modified_file(project_dir: &Path, game_dir: &Path, rel_path: &str) -> Result<()> {
        let rel_norm = Self::safe_backup_rel(rel_path)?;
        let snapshot = Self::backup_root(project_dir).join("files").join(&rel_norm);
        let mut manifest = Self::try_load_manifest(project_dir, game_dir)?;
        if !snapshot.is_file() {
            // A path that is correctly recorded as Kotodama-created has no
            // snapshot by design (repeat runs overwrite our own hook/font).
            if manifest.added_files.contains(&rel_norm) {
                return Ok(());
            }
            bail!("Нет резервной копии для изменённого файла: {rel_norm}");
        }
        let mut changed = false;
        if manifest.added_files.contains(&rel_norm) {
            manifest.added_files.retain(|r| r != &rel_norm);
            changed = true;
        }
        if !manifest.modified_files.contains(&rel_norm) {
            manifest.modified_files.push(rel_norm);
            changed = true;
        }
        if changed {
            Self::save_manifest(project_dir, &manifest)?;
        }
        Ok(())
    }

    /// Validate the manifest and every snapshot without touching the game directory.
    /// Callers that perform extra cleanup (e.g. FontFixer) must do this first so a
    /// missing/unsafe backup never leaves the game partially restored.
    pub fn validate_for_restore(project_dir: &Path, game_dir: &Path) -> Result<BackupManifest> {
        let manifest_path = Self::manifest_path(project_dir);
        if !manifest_path.is_file() {
            bail!("Backup manifest not found: {}", manifest_path.display());
        }
        let mut manifest = Self::try_load_manifest(project_dir, game_dir)?;
        if !manifest.game_dir.trim().is_empty() {
            let recorded = Path::new(&manifest.game_dir);
            let left = fs::canonicalize(recorded).unwrap_or_else(|_| recorded.to_path_buf());
            let right = fs::canonicalize(game_dir).unwrap_or_else(|_| game_dir.to_path_buf());
            if left != right {
                bail!(
                    "Backup manifest belongs to {}, not {}",
                    manifest.game_dir,
                    game_dir.display()
                );
            }
        }
        let files_dir = Self::backup_root(project_dir).join("files");
        // Migrate the legacy shape where a pre-existing file was listed only in
        // added_files even though backup_copy_if_missing had made a snapshot.
        let mut promoted = Vec::new();
        manifest.added_files.retain(|rel| {
            let has_snapshot = files_dir.join(rel).is_file();
            if has_snapshot {
                promoted.push(rel.clone());
            }
            !has_snapshot
        });
        if !promoted.is_empty() {
            for rel in promoted {
                if !manifest.modified_files.contains(&rel) {
                    manifest.modified_files.push(rel);
                }
            }
            Self::save_manifest(project_dir, &manifest)?;
        }
        for rel in &manifest.modified_files {
            let norm = Self::safe_backup_rel(rel)?;
            let snapshot = files_dir.join(&norm);
            if !snapshot.is_file() {
                bail!("Backup file missing for recorded modification: {rel}");
            }
            // New snapshots carry a completion marker; if it exists it must
            // still match the snapshot length, otherwise the backup is corrupt.
            // Legacy snapshots have no marker and remain trusted via the manifest.
            if Self::snapshot_marker_path(project_dir, &norm).exists()
                && !Self::snapshot_marker_matches(project_dir, &norm, &snapshot)
            {
                bail!("Backup file is corrupt for recorded modification: {rel}");
            }
        }
        for rel in &manifest.added_files {
            Self::safe_backup_rel(rel)?;
        }
        Ok(manifest)
    }

    /// Fold snapshots that exist in `backup/files` into the manifest. Engines write
    /// snapshots before touching the game; this recovers the journal for engines
    /// or aborted runs that did not get as far as updating the manifest.
    pub fn reconcile_snapshots(project_dir: &Path, game_dir: &Path) -> Result<usize> {
        let files_dir = Self::backup_root(project_dir).join("files");
        if !files_dir.is_dir() {
            return Ok(0);
        }
        fn collect(dir: &Path, root: &Path, out: &mut Vec<String>) -> Result<()> {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.is_dir() {
                    collect(&path, root, out)?;
                } else if path.is_file()
                    && let Ok(rel) = path.strip_prefix(root)
                {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
            Ok(())
        }

        let mut snaps = Vec::new();
        collect(&files_dir, &files_dir, &mut snaps)?;
        snaps.sort();
        let manifest_path = Self::manifest_path(project_dir);
        let mut manifest = if manifest_path.is_file() {
            Self::try_load_manifest(project_dir, game_dir)?
        } else {
            Self::empty_manifest(game_dir)
        };
        let mut added = 0usize;
        for rel in snaps {
            let norm = Self::safe_backup_rel(&rel)?;
            if manifest.modified_files.contains(&norm) {
                continue;
            }
            let dst = files_dir.join(&norm);
            let recorded_added = manifest.added_files.contains(&norm);
            // Only trust: (a) a recorded legacy added+snapshot entry (H-08), or
            // (b) a snapshot whose verified completion marker is present. Never
            // promote an arbitrary file by mere existence under files/: a crashed
            // or short copy would otherwise overwrite a healthy original on restore.
            if recorded_added || Self::snapshot_marker_matches(project_dir, &norm, &dst) {
                if recorded_added {
                    manifest.added_files.retain(|r| r != &norm);
                }
                manifest.modified_files.push(norm);
                added += 1;
            }
        }
        if added > 0 {
            Self::save_manifest(project_dir, &manifest)?;
        }
        Ok(added)
    }

    /// Replace a file via a temp file in the same directory and an atomic rename.
    /// A crash can leave the old target intact or the complete new file, never a
    /// half-copied target.
    fn replace_file_atomically(src: &Path, dst: &Path) -> Result<()> {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        let name = dst
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = dst.with_file_name(format!(
            ".{name}.kotodama-restore-{}-{stamp}.tmp",
            std::process::id()
        ));
        let result = (|| -> Result<()> {
            fs::copy(src, &tmp)?;
            if let Ok(file) = fs::File::open(&tmp) {
                let _ = file.sync_all();
            }
            fs::rename(&tmp, dst)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    /// Restore modified files from snapshot and remove Kotodama-created files.
    pub fn restore_game(project_dir: &Path, game_dir: &Path) -> Result<(usize, usize)> {
        // Recover orphan snapshots and promote legacy added+snapshot entries
        // before validating; a crash in any engine that snapshots first should
        // still be restorable.
        Self::reconcile_snapshots(project_dir, game_dir)?;
        let manifest = Self::validate_for_restore(project_dir, game_dir)?;
        let files_dir = Self::backup_root(project_dir).join("files");
        let mut restored = 0usize;
        let mut removed = 0usize;
        // If any operation fails part-way, these copies let us put the game
        // back exactly as it was before restore started.
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let rollback_dir = Self::backup_root(project_dir)
            .join("tmp")
            .join(format!("restore-{}-{stamp}", std::process::id()));
        struct RollbackEntry {
            target: PathBuf,
            existed: bool,
            copy: Option<PathBuf>,
        }
        let mut rollback_entries: Vec<RollbackEntry> = Vec::new();
        let mut save_rollback = |target: PathBuf| -> Result<()> {
            if target.exists() && !target.is_file() {
                bail!("Cannot restore over a directory: {}", target.display());
            }
            let existed = target.is_file();
            let copy = if existed {
                let rel = target
                    .strip_prefix(game_dir)
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|_| PathBuf::from("_unrooted"));
                let path = rollback_dir.join(&rel);
                Self::replace_file_atomically(&target, &path)?;
                Some(path)
            } else {
                None
            };
            rollback_entries.push(RollbackEntry {
                target,
                existed,
                copy,
            });
            Ok(())
        };

        let restore_result = (|| -> Result<()> {
            // Prepare every rollback copy and validate every added target before
            // modifying any game file.
            for rel in &manifest.modified_files {
                let norm = Self::safe_backup_rel(rel)?;
                save_rollback(game_dir.join(&norm))?;
            }
            for rel in &manifest.added_files {
                let norm = Self::safe_backup_rel(rel)?;
                if manifest.modified_files.contains(&norm) {
                    continue;
                }
                save_rollback(game_dir.join(&norm))?;
            }

            for rel in &manifest.modified_files {
                let norm = Self::safe_backup_rel(rel)?;
                let bak = files_dir.join(&norm);
                let target = game_dir.join(&norm);
                Self::replace_file_atomically(&bak, &target)
                    .with_context(|| format!("Не удалось восстановить файл: {rel}"))?;
                restored += 1;
            }

            for rel in &manifest.added_files {
                let norm = Self::safe_backup_rel(rel)?;
                // A path that also has a snapshot existed before Kotodama touched it
                // (older manifests could put it in both lists). Restore it instead of
                // deleting it.
                if manifest.modified_files.contains(&norm) {
                    continue;
                }
                let target = game_dir.join(&norm);
                if !target.is_file() {
                    continue;
                }
                fs::remove_file(&target)
                    .with_context(|| format!("Не удалось удалить добавленный файл: {rel}"))?;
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
            Ok(())
        })();
        drop(save_rollback);

        if let Err(error) = restore_result {
            let mut rollback_errors = Vec::new();
            for entry in rollback_entries.into_iter().rev() {
                let outcome = if entry.existed {
                    entry
                        .copy
                        .as_deref()
                        .map(|copy| Self::replace_file_atomically(copy, &entry.target))
                        .unwrap_or_else(|| Ok(()))
                } else if entry.target.is_file() {
                    fs::remove_file(&entry.target).map_err(Into::into)
                } else {
                    Ok(())
                };
                if let Err(rollback_error) = outcome {
                    rollback_errors.push(format!("{}: {rollback_error}", entry.target.display()));
                }
            }
            let _ = fs::remove_dir_all(&rollback_dir);
            if rollback_errors.is_empty() {
                bail!("{error}; изменения в игре отменены");
            }
            bail!(
                "{error}; откат выполнен не полностью: {}",
                rollback_errors.join("; ")
            );
        }
        let _ = fs::remove_dir_all(&rollback_dir);

        let mp = Self::manifest_path(project_dir);
        if mp.is_file() {
            fs::remove_file(&mp)?;
        }
        if files_dir.is_dir() {
            fs::remove_dir_all(&files_dir)?;
        }
        for dir in [
            Self::backup_root(project_dir).join("completed"),
            Self::backup_root(project_dir).join("tmp"),
        ] {
            if dir.is_dir() {
                fs::remove_dir_all(&dir)?;
            }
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

    #[test]
    fn pre_existing_file_recorded_as_added_is_restored_not_deleted() {
        let base = std::env::temp_dir().join("kotodama_bak_test_added_legacy");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("Kotodama.txt"), "user original").unwrap();
        // Simulate an older manifest: the original was snapshotted but the path
        // was also (wrongly) listed as added by the engine.
        let files_dir = BackupManager::backup_root(&proj_dir).join("files");
        fs::create_dir_all(&files_dir).unwrap();
        fs::copy(game_dir.join("Kotodama.txt"), files_dir.join("Kotodama.txt")).unwrap();
        let manifest = BackupManifest {
            game_dir: game_dir.display().to_string(),
            created_at: 0,
            modified_files: vec!["Kotodama.txt".into()],
            added_files: vec!["Kotodama.txt".into()],
        };
        BackupManager::save_manifest(&proj_dir, &manifest).unwrap();
        fs::write(game_dir.join("Kotodama.txt"), "kotodama translation").unwrap();

        let (restored, removed) = BackupManager::restore_game(&proj_dir, &game_dir).unwrap();
        assert_eq!(restored, 1);
        assert_eq!(removed, 0);
        assert_eq!(fs::read_to_string(game_dir.join("Kotodama.txt")).unwrap(), "user original");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_added_only_manifest_with_snapshot_restores_instead_of_deleting() {
        let base = std::env::temp_dir().join("kotodama_bak_test_added_only_legacy");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(game_dir.join("game")).unwrap();
        fs::write(game_dir.join("game").join("zz_kotodama.rpy"), "user original").unwrap();
        // Exact older-engine shape: backup_copy_if_missing made a snapshot, the
        // manifest recorded the path only in added_files and had no modified entry.
        let files_dir = BackupManager::backup_root(&proj_dir).join("files").join("game");
        fs::create_dir_all(&files_dir).unwrap();
        fs::copy(
            game_dir.join("game").join("zz_kotodama.rpy"),
            files_dir.join("zz_kotodama.rpy"),
        )
        .unwrap();
        let manifest = BackupManifest {
            game_dir: game_dir.display().to_string(),
            created_at: 0,
            modified_files: vec![],
            added_files: vec!["game/zz_kotodama.rpy".into()],
        };
        BackupManager::save_manifest(&proj_dir, &manifest).unwrap();
        fs::write(game_dir.join("game").join("zz_kotodama.rpy"), "kotodama hook").unwrap();

        let (restored, removed) = BackupManager::restore_game(&proj_dir, &game_dir).unwrap();
        assert_eq!(restored, 1);
        assert_eq!(removed, 0);
        assert_eq!(
            fs::read_to_string(game_dir.join("game").join("zz_kotodama.rpy")).unwrap(),
            "user original"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn record_added_file_promotes_legacy_added_only_entry_when_snapshot_exists() {
        let base = std::env::temp_dir().join("kotodama_bak_test_added_only_promote");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(game_dir.join("BepInEx")).unwrap();
        fs::write(game_dir.join("BepInEx").join("Kotodama.txt"), "user original").unwrap();
        let files_dir = BackupManager::backup_root(&proj_dir).join("files").join("BepInEx");
        fs::create_dir_all(&files_dir).unwrap();
        fs::copy(
            game_dir.join("BepInEx").join("Kotodama.txt"),
            files_dir.join("Kotodama.txt"),
        )
        .unwrap();
        let manifest = BackupManifest {
            game_dir: game_dir.display().to_string(),
            created_at: 0,
            modified_files: vec![],
            added_files: vec!["BepInEx/Kotodama.txt".into()],
        };
        BackupManager::save_manifest(&proj_dir, &manifest).unwrap();

        // The early return for an already-added path must not skip promotion.
        BackupManager::record_added_file(&proj_dir, &game_dir, "BepInEx/Kotodama.txt").unwrap();
        let updated = BackupManager::try_load_manifest(&proj_dir, &game_dir).unwrap();
        assert!(updated.modified_files.contains(&"BepInEx/Kotodama.txt".to_string()));
        assert!(!updated.added_files.contains(&"BepInEx/Kotodama.txt".to_string()));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn record_added_file_promotes_a_path_that_has_a_snapshot() {
        let base = std::env::temp_dir().join("kotodama_bak_test_added_promote");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("zz_kotodama.rpy"), "user script").unwrap();
        BackupManager::snapshot_file(&proj_dir, &game_dir, "zz_kotodama.rpy").unwrap();

        // Even if an engine now reports the path as newly added, the snapshot
        // proves it pre-existed and must stay restorable.
        BackupManager::record_added_file(&proj_dir, &game_dir, "zz_kotodama.rpy").unwrap();
        let manifest = BackupManager::try_load_manifest(&proj_dir, &game_dir).unwrap();
        assert!(manifest.modified_files.contains(&"zz_kotodama.rpy".to_string()));
        assert!(!manifest.added_files.contains(&"zz_kotodama.rpy".to_string()));

        fs::write(game_dir.join("zz_kotodama.rpy"), "kotodama").unwrap();
        let (_, removed) = BackupManager::restore_game(&proj_dir, &game_dir).unwrap();
        assert_eq!(removed, 0);
        assert_eq!(fs::read_to_string(game_dir.join("zz_kotodama.rpy")).unwrap(), "user script");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn reconcile_snapshots_records_files_missing_from_the_manifest() {
        let base = std::env::temp_dir().join("kotodama_bak_test_reconcile");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("data.json"), "original").unwrap();
        let manifest = BackupManifest {
            game_dir: game_dir.display().to_string(),
            created_at: 0,
            modified_files: vec![],
            added_files: vec![],
        };
        BackupManager::save_manifest(&proj_dir, &manifest).unwrap();
        // Snapshot exists (engine wrote it before its crash) but the manifest
        // update never happened.
        let files_dir = BackupManager::backup_root(&proj_dir).join("files");
        fs::create_dir_all(&files_dir).unwrap();
        fs::copy(game_dir.join("data.json"), files_dir.join("data.json")).unwrap();
        // A complete snapshot from the new protocol carries a completion marker.
        BackupManager::mark_snapshot_complete(
            &proj_dir,
            "data.json",
            &files_dir.join("data.json"),
        )
        .unwrap();
        fs::write(game_dir.join("data.json"), "changed").unwrap();

        assert_eq!(BackupManager::reconcile_snapshots(&proj_dir, &game_dir).unwrap(), 1);
        let (restored, _) = BackupManager::restore_game(&proj_dir, &game_dir).unwrap();
        assert_eq!(restored, 1);
        assert_eq!(fs::read_to_string(game_dir.join("data.json")).unwrap(), "original");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn record_modified_file_rejects_a_missing_snapshot() {
        let base = std::env::temp_dir().join("kotodama_bak_test_record_modified");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("data.json"), "changed").unwrap();
        assert!(BackupManager::record_modified_file(&proj_dir, &game_dir, "data.json").is_err());
        assert!(!BackupManager::manifest_path(&proj_dir).exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_game_recovers_an_orphan_snapshot_without_a_manifest() {
        let base = std::env::temp_dir().join("kotodama_bak_test_orphan_restore");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("data.json"), "original").unwrap();
        // An engine snapshotted before writing, then crashed before touching the
        // manifest (and no manifest exists yet at all).
        let files_dir = BackupManager::backup_root(&proj_dir).join("files");
        fs::create_dir_all(files_dir.parent().unwrap()).unwrap();
        fs::create_dir_all(&files_dir).unwrap();
        fs::copy(game_dir.join("data.json"), files_dir.join("data.json")).unwrap();
        BackupManager::mark_snapshot_complete(
            &proj_dir,
            "data.json",
            &files_dir.join("data.json"),
        )
        .unwrap();
        fs::write(game_dir.join("data.json"), "partially changed").unwrap();
        assert!(!BackupManager::manifest_path(&proj_dir).exists());

        let (restored, removed) = BackupManager::restore_game(&proj_dir, &game_dir).unwrap();
        assert_eq!(restored, 1);
        assert_eq!(removed, 0);
        assert_eq!(fs::read_to_string(game_dir.join("data.json")).unwrap(), "original");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn unmarked_partial_snapshot_is_never_promoted_or_restored() {
        let base = std::env::temp_dir().join("kotodama_bak_test_partial_injection");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("data.json"), "healthy original after crash").unwrap();
        let manifest = BackupManifest {
            game_dir: game_dir.display().to_string(),
            created_at: 0,
            modified_files: vec![],
            added_files: vec![],
        };
        BackupManager::save_manifest(&proj_dir, &manifest).unwrap();
        let backup = BackupManager::backup_root(&proj_dir);
        let files_dir = backup.join("files");
        fs::create_dir_all(&files_dir).unwrap();
        // Fault injection: a short/partial snapshot left by an interrupted direct
        // copy, without a completion marker.
        fs::write(files_dir.join("data.json"), "orig").unwrap();
        // A temp copy is also present but outside the scanned files/ tree.
        fs::create_dir_all(backup.join("tmp")).unwrap();
        fs::write(backup.join("tmp").join("data.json"), "orig").unwrap();

        assert_eq!(BackupManager::reconcile_snapshots(&proj_dir, &game_dir).unwrap(), 0);
        let after = BackupManager::try_load_manifest(&proj_dir, &game_dir).unwrap();
        assert!(after.modified_files.is_empty());
        assert!(after.added_files.is_empty());

        let (restored, removed) = BackupManager::restore_game(&proj_dir, &game_dir).unwrap();
        assert_eq!((restored, removed), (0, 0));
        assert_eq!(
            fs::read_to_string(game_dir.join("data.json")).unwrap(),
            "healthy original after crash",
            "an unverified partial snapshot must never overwrite the game file"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn truncated_snapshot_with_stale_marker_is_not_promoted() {
        let base = std::env::temp_dir().join("kotodama_bak_test_truncated_marker");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("data.json"), "healthy original").unwrap();
        let manifest = BackupManifest {
            game_dir: game_dir.display().to_string(),
            created_at: 0,
            modified_files: vec![],
            added_files: vec![],
        };
        BackupManager::save_manifest(&proj_dir, &manifest).unwrap();
        let files_dir = BackupManager::backup_root(&proj_dir).join("files");
        fs::create_dir_all(&files_dir).unwrap();
        let snapshot = files_dir.join("data.json");
        fs::write(&snapshot, "original complete snapshot").unwrap();
        BackupManager::mark_snapshot_complete(&proj_dir, "data.json", &snapshot).unwrap();
        // Fault injection: snapshot later becomes short/truncated while the
        // completion marker still records the larger original length.
        fs::write(&snapshot, "partial").unwrap();

        assert_eq!(BackupManager::reconcile_snapshots(&proj_dir, &game_dir).unwrap(), 0);
        let after = BackupManager::try_load_manifest(&proj_dir, &game_dir).unwrap();
        assert!(after.modified_files.is_empty());
        let (restored, removed) = BackupManager::restore_game(&proj_dir, &game_dir).unwrap();
        assert_eq!((restored, removed), (0, 0));
        assert_eq!(
            fs::read_to_string(game_dir.join("data.json")).unwrap(),
            "healthy original"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_refuses_a_recorded_snapshot_that_no_longer_matches_its_marker() {
        let base = std::env::temp_dir().join("kotodama_bak_test_recorded_truncated");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("data.json"), "healthy original").unwrap();
        let manifest = BackupManifest {
            game_dir: game_dir.display().to_string(),
            created_at: 0,
            modified_files: vec!["data.json".into()],
            added_files: vec![],
        };
        BackupManager::save_manifest(&proj_dir, &manifest).unwrap();
        let snapshot = BackupManager::backup_root(&proj_dir)
            .join("files")
            .join("data.json");
        fs::create_dir_all(snapshot.parent().unwrap()).unwrap();
        fs::write(&snapshot, "original complete snapshot").unwrap();
        BackupManager::mark_snapshot_complete(&proj_dir, "data.json", &snapshot).unwrap();
        fs::write(&snapshot, "partial").unwrap();

        assert!(BackupManager::restore_game(&proj_dir, &game_dir).is_err());
        assert_eq!(
            fs::read_to_string(game_dir.join("data.json")).unwrap(),
            "healthy original"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn same_size_snapshot_corruption_is_rejected_by_sha256_marker() {
        let base = std::env::temp_dir().join("kotodama_bak_test_same_size_hash");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("data.json"), "healthy original").unwrap();
        BackupManager::snapshot_file(&proj_dir, &game_dir, "data.json").unwrap();
        let snapshot = BackupManager::backup_root(&proj_dir)
            .join("files")
            .join("data.json");
        let mut bytes = fs::read(&snapshot).unwrap();
        bytes[0] ^= 0xff;
        fs::write(&snapshot, bytes).unwrap();
        assert!(!BackupManager::snapshot_marker_matches(&proj_dir, "data.json", &snapshot));
        assert!(BackupManager::restore_game(&proj_dir, &game_dir).is_err());
        assert_eq!(
            fs::read_to_string(game_dir.join("data.json")).unwrap(),
            "healthy original"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_length_only_marker_still_matches() {
        let base = std::env::temp_dir().join("kotodama_bak_test_legacy_marker");
        let _ = fs::remove_dir_all(&base);
        let proj_dir = base.join("proj");
        let snapshot = base.join("snapshot.bin");
        fs::create_dir_all(&proj_dir).unwrap();
        fs::write(&snapshot, b"legacy snapshot").unwrap();
        let marker = BackupManager::snapshot_marker_path(&proj_dir, "data.json");
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(&marker, snapshot.metadata().unwrap().len().to_string()).unwrap();
        assert!(BackupManager::snapshot_marker_matches(&proj_dir, "data.json", &snapshot));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn failed_restore_rolls_back_files_already_restored() {
        let base = std::env::temp_dir().join("kotodama_bak_test_restore_rollback");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("a.txt"), "translated").unwrap();
        fs::write(game_dir.join("blocked"), "obstacle file").unwrap();
        let files_dir = BackupManager::backup_root(&proj_dir).join("files");
        fs::create_dir_all(files_dir.join("blocked")).unwrap();
        fs::write(files_dir.join("a.txt"), "original").unwrap();
        fs::write(files_dir.join("blocked").join("b.txt"), "original b").unwrap();
        let manifest = BackupManifest {
            game_dir: game_dir.display().to_string(),
            created_at: 0,
            modified_files: vec!["a.txt".into(), "blocked/b.txt".into()],
            added_files: vec![],
        };
        BackupManager::save_manifest(&proj_dir, &manifest).unwrap();

        let error = BackupManager::restore_game(&proj_dir, &game_dir).unwrap_err();
        assert!(error.to_string().contains("отменены"), "{error}");
        assert_eq!(fs::read_to_string(game_dir.join("a.txt")).unwrap(), "translated");
        assert_eq!(
            fs::read_to_string(game_dir.join("blocked")).unwrap(),
            "obstacle file"
        );
        assert!(BackupManager::manifest_path(&proj_dir).is_file());
        assert!(files_dir.join("a.txt").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_refuses_manifest_belonging_to_another_game() {
        let base = std::env::temp_dir().join("kotodama_bak_test_restore_wrong_game");
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        let other_dir = base.join("other");
        let proj_dir = base.join("proj");
        fs::create_dir_all(&game_dir).unwrap();
        fs::create_dir_all(&other_dir).unwrap();
        fs::write(other_dir.join("data.json"), "untouched").unwrap();
        let manifest = BackupManifest {
            game_dir: game_dir.display().to_string(),
            created_at: 0,
            modified_files: vec![],
            added_files: vec![],
        };
        BackupManager::save_manifest(&proj_dir, &manifest).unwrap();

        let error = BackupManager::restore_game(&proj_dir, &other_dir).unwrap_err();
        assert!(error.to_string().contains("belongs to"), "{error}");
        assert_eq!(fs::read_to_string(other_dir.join("data.json")).unwrap(), "untouched");
        let _ = fs::remove_dir_all(&base);
    }
}
