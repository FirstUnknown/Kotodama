pub mod godot;
pub mod renpy;
pub mod rpgmaker;
pub mod types;
pub mod unity;
pub mod unreal;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

pub use types::{ExtractedEntry, InjectionOutcome};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EngineKind {
    RenPy,
    RpgMakerMvMz,
    RpgMakerVxAce,
    Godot,
    Unreal,
    Unity,
    Unknown,
}

impl EngineKind {
    pub fn short_id(&self) -> &'static str {
        match self {
            Self::RenPy => "renpy",
            Self::RpgMakerMvMz | Self::RpgMakerVxAce => "rpgmaker",
            Self::Godot => "godot",
            Self::Unreal => "unreal",
            Self::Unity => "unity",
            Self::Unknown => "unknown",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::RenPy => "Ren'Py",
            Self::RpgMakerMvMz => "RPG Maker MV/MZ",
            Self::RpgMakerVxAce => "RPG Maker VX Ace",
            Self::Godot => "Godot Engine",
            Self::Unreal => "Unreal Engine",
            Self::Unity => "Unity",
            Self::Unknown => "Неизвестный движок",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub name: String,
    pub title: String,
    pub engine: String,
    pub engine_id: EngineKind,
    pub engine_short: String,
    pub path: String,
    pub russified: bool,
    pub intact: bool,
    pub can_export: bool,
    pub total: usize,
}

fn normalize_game_root(input: &Path) -> PathBuf {
    let name = input
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(name.as_str(), "game" | "www")
        && let Some(parent) = input.parent()
    {
        return parent.to_path_buf();
    }
    input.to_path_buf()
}

pub fn detect_game(raw_path: &Path) -> DetectResult {
    if !raw_path.exists() || !raw_path.is_dir() {
        return DetectResult {
            ok: false,
            error: Some("Указанная папка с игрой не существует.".into()),
            name: String::new(),
            title: String::new(),
            engine: String::new(),
            engine_id: EngineKind::Unknown,
            engine_short: "unknown".into(),
            path: raw_path.display().to_string(),
            russified: false,
            intact: true,
            can_export: false,
            total: 0,
        };
    }

    let root = normalize_game_root(raw_path);
    let folder_name = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Игра")
        .to_string();

    let make_ok = |kind: EngineKind, russified: bool| DetectResult {
        ok: true,
        error: None,
        name: folder_name.clone(),
        title: folder_name.clone(),
        engine: kind.display_name().into(),
        engine_id: kind,
        engine_short: kind.short_id().into(),
        path: root.display().to_string(),
        russified,
        intact: true,
        can_export: russified,
        total: 0,
    };

    let dir_has_files = |dir: &Path| -> bool {
        WalkDir::new(dir)
            .max_depth(4)
            .into_iter()
            .flatten()
            .any(|e| e.file_type().is_file())
    };

    let has_renpy_files = root.join("game").is_dir()
        && WalkDir::new(root.join("game"))
            .max_depth(3)
            .into_iter()
            .flatten()
            .any(|e| {
                e.file_type().is_file()
                    && e.path()
                        .extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|ext| matches!(ext, "rpy" | "rpyc" | "rpa"))
            });

    if root.join("renpy").is_dir() || has_renpy_files {
        let game_dir = root.join("game");
        let russified = game_dir.join("zz_kotodama.rpy").is_file()
            || game_dir.join("kotodama_tl.json").is_file()
            || dir_has_files(&game_dir.join("tl").join("russian"));
        return make_ok(EngineKind::RenPy, russified);
    }

    if root.join("www").join("data").join("System.json").is_file()
        || root.join("data").join("System.json").is_file()
    {
        let russified = root.join("www").join("data").join("CommonEvents.json.bak").is_file()
            || root.join("data").join("CommonEvents.json.bak").is_file();
        return make_ok(EngineKind::RpgMakerMvMz, russified);
    }

    if root.join("Game.rgss3a").is_file() || root.join("Data").join("System.rvdata2").is_file() {
        return make_ok(EngineKind::RpgMakerVxAce, false);
    }

    if root.join("UnityPlayer.dll").is_file() || root.join("GameAssembly.dll").is_file() {
        let russified = root
            .join("BepInEx")
            .join("Translation")
            .join("ru")
            .join("Text")
            .join("Kotodama.txt")
            .is_file()
            || dir_has_files(&root.join("BepInEx").join("plugins"));
        return make_ok(EngineKind::Unity, russified);
    }

    let mut is_godot = false;
    let mut is_unreal = false;
    let mut has_kotodama_patch = false;
    for entry in WalkDir::new(&root).max_depth(6).into_iter().flatten() {
        if entry.file_type().is_dir() {
            continue;
        }
        let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if fname == "z_kotodama.pck" || fname == "z_kotodama_p.pak" {
            has_kotodama_patch = true;
        }
        if fname.ends_with(".pck") {
            // A .pck extension alone is not enough: many games ship sound/archive packs
            // with this extension (for example SoundData/pc/*.pck in Assassin's Creed II).
            // Godot's PCK container always starts with the "GDPC" magic.
            if is_godot_pck(entry.path()) {
                is_godot = true;
            }
        }
        if fname.ends_with(".utoc") || fname.ends_with(".ucas") {
            is_unreal = true;
        } else if fname.ends_with(".pak") && is_unreal_pak(entry.path(), &fname) {
            // Chromium/Qt apps also contain a lot of *.pak files
            // (resources.pak, chrome_100_percent.pak, locales/*.pak); those are not UE packs.
            is_unreal = true;
        } else if fname.ends_with(".uproject") {
            is_unreal = true;
        }
    }

    if is_godot {
        return make_ok(EngineKind::Godot, has_kotodama_patch);
    }
    if is_unreal {
        return make_ok(EngineKind::Unreal, has_kotodama_patch);
    }

    DetectResult {
        ok: false,
        error: Some("Движок игры не распознан. Выберите папку с .exe игры.".into()),
        name: folder_name.clone(),
        title: folder_name,
        engine: EngineKind::Unknown.display_name().into(),
        engine_id: EngineKind::Unknown,
        engine_short: "unknown".into(),
        path: root.display().to_string(),
        russified: false,
        intact: true,
        can_export: false,
        total: 0,
    }
}

fn is_godot_pck(path: &Path) -> bool {
    use std::io::Read;

    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && &magic == b"GDPC"
}

fn is_unreal_pak(path: &Path, name_lower: &str) -> bool {
    if name_lower.starts_with("pakchunk") || name_lower.contains("-windows") {
        return true;
    }
    path.ancestors().skip(1).any(|ancestor| {
        ancestor
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("Paks"))
    })
}

pub fn extract_entries(game_dir: &Path, kind: EngineKind) -> Result<Vec<ExtractedEntry>> {
    match kind {
        EngineKind::RenPy => renpy::extract_renpy(game_dir),
        EngineKind::RpgMakerMvMz => rpgmaker::extract_mv_mz(game_dir),
        EngineKind::RpgMakerVxAce => rpgmaker::extract_vx_ace(game_dir),
        EngineKind::Godot => godot::extract_godot(game_dir),
        EngineKind::Unreal => unreal::extract_unreal(game_dir),
        EngineKind::Unity => unity::extract_unity(game_dir),
        EngineKind::Unknown => bail!("Неизвестный движок игры"),
    }
}

pub fn inject_entries(
    game_dir: &Path,
    kind: EngineKind,
    id_to_tr: &HashMap<String, String>,
    pairs: &[(String, String)],
    backup_root: Option<&Path>,
    resources_dir: Option<&Path>,
) -> Result<InjectionOutcome> {
    match kind {
        EngineKind::RenPy => renpy::inject_renpy(game_dir, pairs, backup_root),
        EngineKind::RpgMakerMvMz => rpgmaker::inject_mv_mz(game_dir, id_to_tr, backup_root),
        EngineKind::Godot => godot::inject_godot(game_dir, pairs, backup_root),
        EngineKind::Unreal => unreal::inject_unreal(game_dir, id_to_tr, backup_root),
        EngineKind::Unity => unity::inject_unity(game_dir, resources_dir, pairs, backup_root),
        EngineKind::RpgMakerVxAce => {
            bail!("Прямая запись в VX Ace .rvdata2 в разработке; используйте редактор строк")
        }
        EngineKind::Unknown => bail!("Неизвестный движок игры"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

    fn fixture(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kotodama_engine_test_{}_{}_{}",
            label,
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_fixture(path: &Path, data: &[u8]) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, data).unwrap();
    }

    #[test]
    fn detects_nonexistent_dir_safely() {
        let res = detect_game(Path::new(r"c:\__nonexistent_kotodama_game__"));
        assert!(!res.ok);
        assert_eq!(res.engine_id, EngineKind::Unknown);
    }

    #[test]
    fn ignores_chromium_pak_and_non_godot_sound_pck() {
        let root = fixture("false_positives");
        write_fixture(&root.join("chrome_100_percent.pak"), b"not unreal");
        write_fixture(&root.join("resources.pak"), b"not unreal");
        write_fixture(&root.join("locales/en-US.pak"), b"not unreal");
        write_fixture(&root.join("SoundData/pc/sounds_eng.pck"), b"not a Godot PCK");
        write_fixture(&root.join("Program.exe"), b"MZ");

        let res = detect_game(&root);
        assert!(!res.ok);
        assert_eq!(res.engine_id, EngineKind::Unknown);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_godot_by_pck_magic() {
        let root = fixture("godot");
        write_fixture(&root.join("Game.exe"), b"MZ");
        write_fixture(&root.join("Game.pck"), b"GDPC\x00\x00\x00\x00");

        let res = detect_game(&root);
        assert!(res.ok);
        assert_eq!(res.engine_id, EngineKind::Godot);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_unreal_by_paks_folder_and_utoc() {
        let root = fixture("unreal");
        write_fixture(
            &root.join("Game/Content/Paks/pakchunk0-WindowsNoEditor.pak"),
            b"unreal",
        );
        let res = detect_game(&root);
        assert!(res.ok);
        assert_eq!(res.engine_id, EngineKind::Unreal);
        let _ = std::fs::remove_dir_all(&root);

        let root = fixture("unreal_iostore");
        write_fixture(&root.join("Game/Content/Paks/global.utoc"), b"unreal");
        let res = detect_game(&root);
        assert!(res.ok);
        assert_eq!(res.engine_id, EngineKind::Unreal);
        let _ = std::fs::remove_dir_all(&root);
    }
}
