use std::collections::HashMap;
use std::fs;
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

    pub fn load(project_dir: &Path) -> Result<Self> {
        let raw = fs::read_to_string(project_dir.join("project.json"))?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn save(&self, project_dir: &Path) -> Result<()> {
        fs::create_dir_all(project_dir)?;
        let raw = serde_json::to_string_pretty(self)?;
        let path = project_dir.join("project.json");
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, raw)?;
        if let Ok(file) = fs::File::open(&tmp) {
            let _ = file.sync_all();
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
}
