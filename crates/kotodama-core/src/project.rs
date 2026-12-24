use std::collections::HashMap;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Deserializer, Serialize};

fn null_as_empty<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectEntry {
    #[serde(default, deserialize_with = "null_as_empty")]
    pub id: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub source: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub translation: String,
    #[serde(default)]
    pub speaker: Option<String>,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub kind: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    pub scene: String,
    /// `"pending"`, `"ai"`, `"manual"`, `"memory"`, `"failed"`
    #[serde(default = "default_status", deserialize_with = "null_as_empty")]
    pub status: String,
    /// Hash of translation parameters (`model`, `styles`, `age_rating`, `gender`, `glossary`, `ctx`).
    #[serde(default, deserialize_with = "null_as_empty")]
    pub params_sig: String,
}

fn default_status() -> String {
    "pending".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TranslationProject {
    pub game_dir: String,
    pub game_name: String,
    pub engine: String,
    pub mode: String,
    pub entries: Vec<ProjectEntry>,
    pub forced_glossary: HashMap<String, String>,
    /// Per-speaker/character grammatical gender hint: `"m"`, `"f"`, or `"neutral"`.
    pub character_genders: HashMap<String, String>,
}

impl TranslationProject {
    pub fn slug_for_game(game_dir: &Path) -> String {
        let norm = game_dir
            .to_string_lossy()
            .trim()
            .trim_end_matches(['\\', '/'])
            .replace('/', "\\")
            .to_lowercase();
        let name = Path::new(&norm)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("game");
        let clean: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let clean_trimmed = clean.trim_matches('_');
        let slug_prefix = if clean_trimmed.is_empty() { "game" } else { clean_trimmed };
        let hash = Self::fnv1a_64(&norm);
        format!("{slug_prefix}_{:08x}", (hash & 0xffff_ffff))
    }

    fn fnv1a_64(s: &str) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in s.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }

    pub fn project_dir(projects_dir: &Path, game_dir: &Path) -> PathBuf {
        projects_dir.join(Self::slug_for_game(game_dir))
    }

    pub fn find_project_dir(projects_dir: &Path, target_path: &str) -> Option<PathBuf> {
        let candidate = Self::project_dir(projects_dir, Path::new(target_path));
        if candidate.join("project.json").is_file() {
            return Some(candidate);
        }
        let target_norm = target_path.trim().trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
        if let Ok(entries) = fs::read_dir(projects_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let pj = p.join("project.json");
                if pj.is_file()
                    && let Ok(raw) = fs::read_to_string(&pj)
                    && let Ok(proj) = serde_json::from_str::<TranslationProject>(&raw)
                    && proj.game_dir.trim().trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase() == target_norm
                {
                    return Some(p);
                }
            }
        }
        None
    }

    pub fn list_projects(projects_dir: &Path) -> Vec<(PathBuf, String, String, String, usize)> {
        let mut out = Vec::new();
        if let Ok(entries) = fs::read_dir(projects_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let pj = p.join("project.json");
                if pj.is_file()
                    && let Ok(raw) = fs::read_to_string(&pj)
                    && let Ok(proj) = serde_json::from_str::<TranslationProject>(&raw)
                {
                    out.push((p, proj.game_dir, proj.game_name, proj.engine, proj.entries.len()));
                }
            }
        }
        out
    }

    /// Library scan needs total and translated counts only. Parse each
    /// project.json once instead of list_projects(..) followed by load(..).
    pub fn list_project_stats(projects_dir: &Path) -> Vec<(String, usize, usize)> {
        let mut out = Vec::new();
        if let Ok(entries) = fs::read_dir(projects_dir) {
            for entry in entries.flatten() {
                let pj = entry.path().join("project.json");
                if pj.is_file()
                    && let Ok(raw) = fs::read_to_string(&pj)
                    && let Ok(proj) = serde_json::from_str::<TranslationProject>(&raw)
                {
                    let translated = proj
                        .entries
                        .iter()
                        .filter(|e| !e.translation.trim().is_empty())
                        .count();
                    out.push((proj.game_dir, proj.entries.len(), translated));
                }
            }
        }
        out
    }

    pub fn load(project_dir: &Path) -> Result<Self> {
        let raw = fs::read_to_string(project_dir.join("project.json"))?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn save(&self, project_dir: &Path) -> Result<()> {
        fs::create_dir_all(project_dir)?;
        let path = project_dir.join("project.json");
        let tmp = path.with_extension("json.tmp");
        // Serialize straight to a buffered file: a large project no longer
        // needs an extra full-size String in memory just to be written out.
        let write_result = (|| -> Result<()> {
            let file = fs::File::create(&tmp)?;
            let mut writer = BufWriter::new(file);
            serde_json::to_writer_pretty(&mut writer, self)?;
            writer.flush()?;
            writer.get_ref().sync_all()?;
            Ok(())
        })();
        if let Err(error) = write_result {
            let _ = fs::remove_file(&tmp);
            return Err(error);
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_loads_legacy_json_without_character_genders_and_roundtrips() {
        let legacy = r#"{"game_dir":"C:/Game","game_name":"Game","engine":"Ren'Py","mode":"local","entries":[{"id":"1","source":"Hi","translation":"Привет","kind":"dialogue","scene":"s.rpy","status":"ai"}],"forced_glossary":{}}"#;
        let mut p: TranslationProject = serde_json::from_str(legacy).unwrap();
        assert!(p.character_genders.is_empty());
        assert_eq!(p.entries.len(), 1);
        assert_eq!(p.entries[0].params_sig, "");
        p.entries[0].params_sig = "sig_v1".into();
        p.character_genders.insert("Soraya".into(), "f".into());
        p.character_genders.insert("Игрок".into(), "neutral".into());
        let saved = serde_json::to_string(&p).unwrap();
        let reloaded: TranslationProject = serde_json::from_str(&saved).unwrap();
        assert_eq!(reloaded.entries[0].params_sig, "sig_v1");
        assert_eq!(reloaded.character_genders.get("Soraya").map(String::as_str), Some("f"));
        assert_eq!(reloaded.character_genders.get("Игрок").map(String::as_str), Some("neutral"));
    }

    #[test]
    fn project_save_streams_and_roundtrips() {
        let root = std::env::temp_dir().join(format!(
            "kotodama_project_stream_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&root);
        let project = TranslationProject {
            game_dir: "C:/Game".into(),
            game_name: "Game".into(),
            entries: vec![ProjectEntry {
                id: "line-1".into(),
                source: "Hello \"world\"".into(),
                translation: "Привет, мир".into(),
                speaker: None,
                kind: "dialogue".into(),
                scene: "test".into(),
                status: "manual".into(),
                params_sig: String::new(),
            }],
            ..Default::default()
        };
        project.save(&root).unwrap();
        let loaded = TranslationProject::load(&root).unwrap();
        assert_eq!(loaded.entries[0].translation, "Привет, мир");
        assert_eq!(loaded.game_name, "Game");
        assert!(!root.join("project.json.tmp").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn list_project_stats_counts_translated_entries() {
        let root = std::env::temp_dir().join(format!(
            "kotodama_project_stats_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&root);
        let entry = |id: &str, translation: &str| ProjectEntry {
            id: id.into(),
            source: "source".into(),
            translation: translation.into(),
            speaker: None,
            kind: "dialogue".into(),
            scene: "test".into(),
            status: "ai".into(),
            params_sig: String::new(),
        };
        TranslationProject {
            game_dir: "C:/Games/Alpha".into(),
            entries: vec![entry("1", "one"), entry("2", "  "), entry("3", "three")],
            ..Default::default()
        }
        .save(&root.join("alpha"))
        .unwrap();
        TranslationProject {
            game_dir: "C:/Games/Beta".into(),
            entries: vec![entry("1", "one")],
            ..Default::default()
        }
        .save(&root.join("beta"))
        .unwrap();

        let mut stats = TranslationProject::list_project_stats(&root);
        stats.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            stats,
            vec![
                ("C:/Games/Alpha".to_string(), 3, 2),
                ("C:/Games/Beta".to_string(), 1, 1),
            ]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn project_load_survives_arbitrary_json_mutations_without_panicking() {
        let root = std::env::temp_dir().join(format!(
            "kotodama_project_fuzz_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let base = TranslationProject {
            game_dir: "C:/Games/Fuzz".into(),
            entries: vec![ProjectEntry {
                id: "1".into(),
                source: "Hello".into(),
                translation: "Привет".into(),
                speaker: None,
                kind: "dialogue".into(),
                scene: "test".into(),
                status: "ai".into(),
                params_sig: String::new(),
            }],
            ..Default::default()
        };
        let valid = serde_json::to_vec(&base).unwrap();
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        for round in 0..64usize {
            let mut mutated = valid.clone();
            for _ in 0..((round % 5) + 1) {
                rng ^= rng << 7;
                rng ^= rng >> 9;
                let pos = (rng as usize) % mutated.len();
                mutated[pos] ^= (rng & 0xff) as u8;
            }
            if round % 7 == 0 && mutated.len() > 3 {
                let cut = (rng as usize) % mutated.len();
                mutated.truncate(cut.max(1));
            }
            fs::write(root.join("project.json"), &mutated).unwrap();
            let _ = TranslationProject::load(&root);
        }
        let _ = fs::remove_dir_all(&root);
    }
}
