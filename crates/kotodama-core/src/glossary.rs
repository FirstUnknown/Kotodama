use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use anyhow::Result;
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlossaryTerm {
    pub id: u64,
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub category: String,
}

pub struct GlossaryManager;

static GLOSSARY_LOCK: Mutex<()> = Mutex::new(());

fn lock_glossary() -> MutexGuard<'static, ()> {
    GLOSSARY_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl GlossaryManager {
    pub fn default_terms() -> Vec<GlossaryTerm> {
        vec![
            GlossaryTerm { id: 1, source: "Health Potion".into(), target: "Зелье здоровья".into(), category: "Предмет".into() },
            GlossaryTerm { id: 2, source: "Mana Potion".into(), target: "Зелье маны".into(), category: "Предмет".into() },
            GlossaryTerm { id: 3, source: "Inventory".into(), target: "Инвентарь".into(), category: "Интерфейс".into() },
            GlossaryTerm { id: 4, source: "Settings".into(), target: "Настройки".into(), category: "Интерфейс".into() },
            GlossaryTerm { id: 5, source: "Save Game".into(), target: "Сохранить игру".into(), category: "Интерфейс".into() },
            GlossaryTerm { id: 6, source: "Load Game".into(), target: "Загрузить игру".into(), category: "Интерфейс".into() },
            GlossaryTerm { id: 7, source: "New Game".into(), target: "Новая игра".into(), category: "Интерфейс".into() },
        ]
    }

    fn load_for_write(path: &Path) -> Result<Vec<GlossaryTerm>> {
        if !path.is_file() {
            return Ok(Self::default_terms());
        }
        let raw = fs::read_to_string(path)?;
        let clean = raw.trim_start_matches('\u{feff}').trim();
        if clean.is_empty() {
            return Ok(Vec::new());
        }
        Ok(serde_json::from_str::<Vec<GlossaryTerm>>(clean)?)
    }

    pub fn load(path: &Path) -> Vec<GlossaryTerm> {
        if !path.is_file() {
            let defaults = Self::default_terms();
            let _ = Self::save(path, &defaults);
            return defaults;
        }
        Self::load_for_write(path).unwrap_or_default()
    }

    pub fn save(path: &Path, terms: &[GlossaryTerm]) -> Result<()> {
        let _guard = lock_glossary();
        Self::save_unlocked(path, terms)
    }

    fn save_unlocked(path: &Path, terms: &[GlossaryTerm]) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(terms)?)?;
        if let Ok(file) = fs::File::open(&tmp) {
            let _ = file.sync_all();
        }
        fs::rename(&tmp, path)?;
        Ok(())
    }

    fn upsert(terms: &mut Vec<GlossaryTerm>, source: &str, target: &str, category: &str) -> Option<GlossaryTerm> {
        let src = source.trim();
        let tgt = target.trim();
        let cat = category.trim();
        if src.is_empty() || tgt.is_empty() {
            return None;
        }
        let src_low = src.to_lowercase();
        if let Some(existing) = terms.iter_mut().find(|t| t.source.trim().to_lowercase() == src_low) {
            existing.target = tgt.to_string();
            if !cat.is_empty() {
                existing.category = cat.to_string();
            }
            return Some(existing.clone());
        }
        let next_id = terms.iter().map(|t| t.id).max().unwrap_or(0) + 1;
        let item = GlossaryTerm {
            id: next_id,
            source: src.to_string(),
            target: tgt.to_string(),
            category: cat.to_string(),
        };
        terms.push(item.clone());
        Some(item)
    }

    pub fn add(path: &Path, source: &str, target: &str, category: &str) -> Result<Option<GlossaryTerm>> {
        let _guard = lock_glossary();
        let mut terms = Self::load_for_write(path)?;
        let added = Self::upsert(&mut terms, source, target, category);
        if added.is_some() {
            Self::save_unlocked(path, &terms)?;
        }
        Ok(added)
    }

    pub fn add_many(path: &Path, items: &[(String, String, String)]) -> Result<(usize, Vec<GlossaryTerm>)> {
        let _guard = lock_glossary();
        let mut terms = Self::load_for_write(path)?;
        let mut added = 0usize;
        for (src, tgt, cat) in items {
            if Self::upsert(&mut terms, src, tgt, cat).is_some() {
                added += 1;
            }
        }
        Self::save_unlocked(path, &terms)?;
        Ok((added, terms))
    }

    pub fn edit(path: &Path, id: u64, source: &str, target: &str, category: &str) -> Result<bool> {
        let _guard = lock_glossary();
        let src = source.trim();
        let tgt = target.trim();
        if src.is_empty() || tgt.is_empty() {
            return Ok(false);
        }
        let mut terms = Self::load_for_write(path)?;
        let Some(item) = terms.iter_mut().find(|t| t.id == id) else {
            return Ok(false);
        };
        item.source = src.to_string();
        item.target = tgt.to_string();
        item.category = category.trim().to_string();
        Self::save_unlocked(path, &terms)?;
        Ok(true)
    }

    pub fn delete(path: &Path, id: u64) -> Result<Vec<GlossaryTerm>> {
        let _guard = lock_glossary();
        let mut terms = Self::load_for_write(path)?;
        terms.retain(|t| t.id != id);
        Self::save_unlocked(path, &terms)?;
        Ok(terms)
    }

    pub fn clear(path: &Path) -> Result<()> {
        let _guard = lock_glossary();
        Self::save_unlocked(path, &[])
    }

    pub fn import_content(path: &Path, content: &str, fmt: &str) -> Result<(usize, Vec<GlossaryTerm>)> {
        let _guard = lock_glossary();
        let mut terms = Self::load_for_write(path)?;
        let mut added = 0usize;
        let clean_content = content.trim_start_matches('\u{feff}').trim();

        if fmt.eq_ignore_ascii_case("json") {
            let parsed: Vec<serde_json::Value> = serde_json::from_str(clean_content)?;
            for item in parsed {
                let src = item.get("source").and_then(|v| v.as_str()).unwrap_or("");
                let tgt = item.get("target").and_then(|v| v.as_str()).unwrap_or("");
                let cat = item.get("category").and_then(|v| v.as_str()).unwrap_or("");
                if Self::upsert(&mut terms, src, tgt, cat).is_some() {
                    added += 1;
                }
            }
        } else {
            let delim = if clean_content.lines().next().unwrap_or("").contains(';') {
                b';'
            } else {
                b','
            };
            let mut reader = csv::ReaderBuilder::new()
                .has_headers(false)
                .flexible(true)
                .delimiter(delim)
                .from_reader(clean_content.as_bytes());
            for rec in reader.records().flatten() {
                if rec.len() >= 2 {
                    let src = rec.get(0).unwrap_or("").trim_start_matches('\u{feff}').trim();
                    let tgt = rec.get(1).unwrap_or("").trim();
                    let cat = rec.get(2).unwrap_or("").trim();
                    if matches!(src.to_lowercase().as_str(), "source" | "original" | "термин" | "оригинал") {
                        continue;
                    }
                    if Self::upsert(&mut terms, src, tgt, cat).is_some() {
                        added += 1;
                    }
                }
            }
        }

        Self::save_unlocked(path, &terms)?;
        Ok((added, terms))
    }

    pub fn export_content(path: &Path, fmt: &str) -> Result<String> {
        let terms = Self::load(path);
        if fmt.eq_ignore_ascii_case("json") {
            return Ok(serde_json::to_string_pretty(&terms)?);
        }
        let mut wtr = csv::Writer::from_writer(Vec::new());
        wtr.write_record(["Оригинал", "Перевод", "Категория"])?;
        for t in &terms {
            wtr.write_record([&t.source, &t.target, &t.category])?;
        }
        let raw = String::from_utf8(wtr.into_inner()?)?;
        Ok(raw)
    }

    /// Build compiled word-boundary replacements sorted longest-first to avoid partial overlaps.
    pub fn compile_replacements(terms: &[GlossaryTerm]) -> Vec<(regex::Regex, String)> {
        let mut merged: HashMap<String, (String, String)> = HashMap::new();
        for t in terms {
            let s = t.source.trim();
            let dst = t.target.trim();
            if !s.is_empty() && !dst.is_empty() {
                merged.insert(s.to_lowercase(), (s.to_string(), dst.to_string()));
            }
        }
        let mut pairs: Vec<(String, String)> = merged.into_values().collect();
        pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
        pairs
            .into_iter()
            .filter_map(|(s, dst)| {
                let pre = if s.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_') { r"\b" } else { "" };
                let post = if s.chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_') { r"\b" } else { "" };
                let pat = format!("{pre}{}{post}", regex::escape(&s));
                RegexBuilder::new(&pat)
                    .case_insensitive(true)
                    .build()
                    .ok()
                    .map(|re| (re, dst))
            })
            .collect()
    }

    /// Replace glossary terms literally (using `NoExpand` so `$` in targets never expands capture groups).
    pub fn apply_rules(text: &str, rules: &[(regex::Regex, String)]) -> String {
        let mut out = text.to_string();
        for (re, dst) in rules {
            out = re
                .replace_all(&out, regex::NoExpand(dst.as_str()))
                .into_owned();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glossary_longest_first_word_boundaries() {
        let terms = vec![
            GlossaryTerm { id: 1, source: "Potion".into(), target: "Настой".into(), category: "".into() },
            GlossaryTerm { id: 2, source: "Health Potion".into(), target: "Зелье здоровья".into(), category: "".into() },
        ];
        let rules = GlossaryManager::compile_replacements(&terms);
        let mut text = "Take Health Potion and Potion now.".to_string();
        for (re, dst) in &rules {
            text = re.replace_all(&text, dst.as_str()).into_owned();
        }
        assert_eq!(text, "Take Зелье здоровья and Настой now.");
    }

    #[test]
    fn glossary_edit_and_delete_roundtrip() {
        let tmp = std::env::temp_dir().join("kotodama_glossary_test.json");
        let _ = fs::remove_file(&tmp);
        let added = GlossaryManager::add(&tmp, "Mana", "Мана", "Магия").unwrap().unwrap();
        assert_eq!(GlossaryManager::edit(&tmp, added.id, "Mana", "Магия", "РПГ").unwrap(), true);
        let loaded = GlossaryManager::load(&tmp);
        assert_eq!(loaded.len(), 8); // 7 seeded defaults + 1 added
        let edited = loaded.iter().find(|t| t.id == added.id).unwrap();
        assert_eq!(edited.target, "Магия");
        assert_eq!(edited.category, "РПГ");
        let after_del = GlossaryManager::delete(&tmp, added.id).unwrap();
        assert_eq!(after_del.len(), 7);
        assert!(!after_del.iter().any(|t| t.id == added.id));
        let _ = fs::remove_file(&tmp);
    }
}
