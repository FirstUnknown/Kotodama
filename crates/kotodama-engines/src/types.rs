use std::path::Path;
use std::sync::OnceLock;

use anyhow::Result;
use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedEntry {
    pub id: String,
    pub source: String,
    pub speaker: Option<String>,
    pub kind: String,
    pub scene: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InjectionOutcome {
    pub files_modified: Vec<String>,
    pub files_added: Vec<String>,
    pub warnings: Vec<String>,
}

fn strip_tags_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"\{\{[^}]+\}\}|\{[^}]+\}|\[(?:'[^'\n]{0,40}'|"[^"\n]{0,40}")\.[a-zA-Z_][a-zA-Z0-9_]*\([^\]\n]{0,80}\)\]|\[(?:[a-zA-Z_][a-zA-Z0-9_.!|():,]*(?:\[[^\]]+\][a-zA-Z0-9_.!|():,]*)*|/[a-zA-Z][a-zA-Z0-9_]*|[a-zA-Z][a-zA-Z0-9_]*=[^\]\n]{1,32}|\d+)\]|</?[a-zA-Z][a-zA-Z0-9_]*(?:\s+[^<>\n]{0,40}|=[^<>\n]{0,40}|/)?>|\\[a-zA-Z]{1,4}\[\d+(?:,\s*\d+)*\]|\\(?:[nrtVNCPIWGvcpwgi]\[?\d*\]?|[\.\|!><\{\}\\\$\^])|%(?:\([a-zA-Z0-9_]+\))?[-+0#]*\d*(?:\.\d+)?[sdifuxXeEgGcr%]"#,
        )
        .expect("strip tags regex")
    })
}

/// Filter out technical identifiers, asset paths, pure variables/tags, colors, and non-text strings.
pub fn is_meaningful_text(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.len() > 4000 {
        return false;
    }
    let low = trimmed.to_ascii_lowercase();
    if low.starts_with("http://")
        || low.starts_with("https://")
        || low.starts_with("res://")
        || low.starts_with("user://")
        || (low.starts_with('#') && trimmed.len() <= 9 && trimmed[1..].chars().all(|c| c.is_ascii_hexdigit()))
    {
        return false;
    }
    // File/asset names and relative paths (even with spaces in filenames like "audio/voice/gasp 4 light.ogg")
    for ext in [
        ".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".tga", ".ico", ".svg",
        ".ogg", ".mp3", ".wav", ".opus", ".flac", ".m4a", ".aac", ".wma",
        ".webm", ".mp4", ".mkv", ".avi", ".mov",
        ".ttf", ".otf", ".woff", ".woff2",
        ".json", ".rpy", ".rpyc", ".rpa", ".rpyb", ".rpym",
        ".tscn", ".tres", ".gd", ".shader", ".glsl",
        ".xml", ".csv", ".yaml", ".yml", ".ini", ".cfg", ".dll", ".exe", ".bat", ".sh", ".py", ".js", ".css",
    ] {
        if low.ends_with(ext) {
            return false;
        }
    }
    if !trimmed.contains('\n')
        && trimmed.contains('/')
        && [
            "audio/", "voice/", "voices/", "images/", "img/", "bgm/", "bgs/", "sfx/", "se/",
            "me/", "gui/", "fonts/", "movies/", "video/", "shaders/", "screens/",
        ]
        .iter()
        .any(|pref| low.starts_with(pref))
    {
        return false;
    }

    // Must still have alphabetic prose left after stripping inline engine tags and [variable] interpolations.
    let plain_cow = strip_tags_regex().replace_all(trimmed, " ");
    let plain = plain_cow.trim();
    if !plain.chars().any(|c| c.is_alphabetic()) {
        return false;
    }
    // Single snake_case or CamelCase code identifier without spaces or punctuation
    if !plain.contains(' ')
        && !plain.chars().any(|c| matches!(c, '.' | '!' | '?' | ',' | ':'))
    {
        if plain.contains('_') {
            return false;
        }
        if plain.chars().all(|c| c.is_alphanumeric()) {
            let has_lower = plain.chars().any(|c| c.is_lowercase());
            let upper_cnt = plain.chars().filter(|c| c.is_uppercase()).count();
            // Reject CamelCase identifiers (e.g. gameOver, playerHP) while allowing ALL-CAPS UI words (START, SAVE, LOAD)
            if has_lower && upper_cnt >= 2 {
                return false;
            }
            if !has_lower {
                let up = plain.to_ascii_uppercase();
                const SKIP_UPPER: &[&str] = &[
                    "HP", "MP", "TP", "SP", "XP", "EXP", "LV", "LVL", "ID", "UI", "AP", "DP",
                    "ATK", "DEF", "MAT", "MDF", "AGI", "LUK", "HIT", "EVA", "CRI", "FPS",
                    "URL", "PNG", "JPG", "WAV", "OGG", "JSON", "RGB", "RGBA", "UUID",
                ];
                if SKIP_UPPER.contains(&up.as_str()) {
                    return false;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meaningful_text_keeps_allcaps_ui_and_rejects_identifiers() {
        assert!(is_meaningful_text("START"));
        assert!(is_meaningful_text("CONTINUE"));
        assert!(is_meaningful_text("OPTIONS"));
        assert!(is_meaningful_text("SAVE"));
        assert!(is_meaningful_text("Money: [inventory.money]"));
        assert!(is_meaningful_text("[General Equipment] A vest made of tanned hide."));
        assert!(!is_meaningful_text("HP"));
        assert!(!is_meaningful_text("gameOverMenu"));
        assert!(!is_meaningful_text("snake_case_id"));
        assert!(!is_meaningful_text("audio/voice/gasp 4 female light.ogg"));
        assert!(!is_meaningful_text("images/cg scene 1.png"));
        assert!(!is_meaningful_text("[ccpoints]"));
        assert!(!is_meaningful_text("[item[0].name]: [item[0].desc]"));
        assert!(!is_meaningful_text("[gui.about!t]\n"));
        assert!(!is_meaningful_text("$['{0:.2f}'.format(stock_tebl)]"));
        assert!(!is_meaningful_text("[tips_amount:.2f]"));
        assert!(!is_meaningful_text("[npcIdentity.likes[0]]"));
        assert!(is_meaningful_text("You have $['{0:.2f}'.format(stockbroker_account)] in cash."));
        assert!(is_meaningful_text("I'm an [npcIdentity.likes[0]] [npcIdentity.job]!"));
        assert!(!is_meaningful_text(r"\C[13]\P[1]\C[0]"));
    }
}

/// Snapshot helper callback trait/alias so engines don't depend directly on kotodama-core.
/// Returns an error if a snapshot copy fails: silently skipping would make
/// later restores lose the only original copy of the file.
pub fn backup_copy_if_missing(
    game_dir: &Path,
    target: &Path,
    backup_root: Option<&Path>,
) -> Result<()> {
    if let Some(root) = backup_root
        && target.is_file()
        && let Ok(rel) = target.strip_prefix(game_dir)
    {
        let bak_file = root.join("files").join(rel);
        if !bak_file.exists() {
            if let Some(parent) = bak_file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(target, bak_file)?;
        }
    }
    Ok(())
}
