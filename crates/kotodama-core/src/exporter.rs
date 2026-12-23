use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    pub size: u64,
    pub files_count: usize,
    pub engine: String,
    pub message: String,
}

pub struct StandaloneExporter;

impl StandaloneExporter {
    pub fn export_zip(
        game_dir: &Path,
        patches_dir: &Path,
        author: &str,
        include_fonts: bool,
        credit: bool,
    ) -> Result<ExportResult> {
        if !game_dir.is_dir() {
            return Ok(ExportResult {
                ok: false,
                error: Some(format!("Папка игры не найдена: {}", game_dir.display())),
                path: None,
                filename: None,
                size: 0,
                files_count: 0,
                engine: String::new(),
                message: String::new(),
            });
        }

        fs::create_dir_all(patches_dir)?;
        let game_name = game_dir.file_name().and_then(|s| s.to_str()).unwrap_or("Game");
        let clean_raw: String = game_name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
            .collect();
        let clean_name = clean_raw.trim_matches('_');
        let clean_name = if clean_name.is_empty() { "Game" } else { clean_name };

        let mut files_to_pack: Vec<(PathBuf, String)> = Vec::new();
        let mut engine_type = "Универсальный".to_string();
        let mut shortcuts = "- Локализация активируется автоматически при старте игры.".to_string();

        // 1. Ren'Py
        if game_dir.join("game").is_dir() {
            engine_type = "Ren'Py".into();
            shortcuts = "- Alt+T : Переключение языка (Русский / Английский) во время игры.".into();
            for rel in ["game/kotodama_tl.json", "game/zz_kotodama.rpy"] {
                let p = game_dir.join(rel);
                if p.is_file() {
                    files_to_pack.push((p, rel.into()));
                }
            }
            for dir_rel in ["game/tl/russian", "game/fonts"] {
                if !include_fonts && dir_rel != "game/tl/russian" {
                    continue;
                }
                let d = game_dir.join(dir_rel);
                if d.is_dir() {
                    for entry in WalkDir::new(&d).into_iter().flatten() {
                        if entry.file_type().is_file()
                            && let Ok(rel) = entry.path().strip_prefix(game_dir)
                        {
                            let arc = rel.to_string_lossy().replace('\\', "/");
                            if !include_fonts && arc.ends_with("/font_override.rpy") {
                                continue;
                            }
                            files_to_pack.push((entry.into_path(), arc));
                        }
                    }
                }
            }
        }
        // 2. RPG Maker MV/MZ
        else if game_dir.join("www").join("data").join("System.json").is_file()
            || game_dir.join("data").join("System.json").is_file()
        {
            engine_type = "RPG Maker".into();
            shortcuts = "- Русский текст встроен в файлы data/*.json игры.".into();
            let has_www = game_dir.join("www").join("data").is_dir();
            let (data_rel, js_rel, fonts_rel) = if has_www {
                ("www/data", "www/js", "www/fonts")
            } else {
                ("data", "js", "fonts")
            };
            if let Ok(entries) = fs::read_dir(game_dir.join(data_rel)) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("json") {
                        let name = p.file_name().unwrap().to_string_lossy();
                        files_to_pack.push((p.clone(), format!("{data_rel}/{name}")));
                    }
                }
            }
            let plugins_js = game_dir.join(js_rel).join("plugins.js");
            if plugins_js.is_file() {
                files_to_pack.push((plugins_js, format!("{js_rel}/plugins.js")));
            }
            for pname in ["Kotodama.js", "KotodamaChoices.js"] {
                let pp = game_dir.join(js_rel).join("plugins").join(pname);
                if pp.is_file() {
                    files_to_pack.push((pp, format!("{js_rel}/plugins/{pname}")));
                }
            }
            if include_fonts && let Ok(entries) = fs::read_dir(game_dir.join(fonts_rel)) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    let name = p.file_name().unwrap_or_default().to_string_lossy();
                    if p.is_file() && !name.ends_with(".bak") {
                        files_to_pack.push((p.clone(), format!("{fonts_rel}/{name}")));
                    }
                }
            }
        }

        // 3. Unity (BepInEx)
        if game_dir.join("BepInEx").is_dir() {
            engine_type = "Unity (BepInEx)".into();
            shortcuts = "- Alt+T : Переключение перевода XUnity в игре.".into();
            for top in ["doorstop_config.ini", "winhttp.dll", "version.dll", ".doorstop_version"] {
                let tf = game_dir.join(top);
                if tf.is_file() {
                    files_to_pack.push((tf, top.into()));
                }
            }
            for entry in WalkDir::new(game_dir.join("BepInEx")).into_iter().flatten() {
                if entry.file_type().is_file()
                    && let Ok(rel) = entry.path().strip_prefix(game_dir)
                {
                    let arc = rel.to_string_lossy().replace('\\', "/");
                    if include_fonts || !arc.contains("/Fonts/") {
                        files_to_pack.push((entry.into_path(), arc));
                    }
                }
            }
        }

        // 4. Unreal / Godot mod packs (depth 6 to reach <Project>/Content/Paks/~mods/z_Kotodama_P.pak)
        for entry in WalkDir::new(game_dir).max_depth(6).into_iter().flatten() {
            let is_mod = {
                let name = entry.file_name().to_string_lossy();
                if name == "z_Kotodama_P.pak" {
                    engine_type = "Unreal Engine".into();
                    true
                } else if name == "z_kotodama.pck" || name == "override.cfg" {
                    engine_type = "Godot Engine".into();
                    true
                } else {
                    false
                }
            };
            if is_mod && let Ok(rel) = entry.path().strip_prefix(game_dir) {
                let arc = rel.to_string_lossy().replace('\\', "/");
                files_to_pack.push((entry.into_path(), arc));
            }
        }
        if include_fonts && engine_type == "Godot Engine" {
            let pt = game_dir.join("PT_Sans.ttf");
            if pt.is_file() {
                files_to_pack.push((pt, "PT_Sans.ttf".into()));
            }
        }

        let mut seen = HashSet::new();
        let mut unique = Vec::new();
        for (src, arc) in files_to_pack {
            if src.is_file() && seen.insert(arc.clone()) {
                unique.push((src, arc));
            }
        }

        if unique.is_empty() {
            return Ok(ExportResult {
                ok: false,
                error: Some("Не найдено переведённых файлов для сборки патча. Сначала переведите игру!".into()),
                path: None,
                filename: None,
                size: 0,
                files_count: 0,
                engine: engine_type,
                message: String::new(),
            });
        }

        let filename = format!("{clean_name}_Kotodama_Patch.zip");
        let out_zip = patches_dir.join(&filename);
        let file = File::create(&out_zip)?;
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let credit_line = if credit {
            format!("Автор локализации: {author}\n")
        } else {
            String::new()
        };
        let readme = format!(
            "==============================================================\n\
             Русификатор для игры: {game_name}\n\
             Движок игры: {engine_type}\n\
             {credit_line}\
             Собрано с помощью Kotodama (言霊) 5.0 (Rust)\n\
             ==============================================================\n\n\
             ИНСТРУКЦИЯ:\n\
             1. Распакуйте все файлы из архива в корневую папку игры (рядом с .exe) с заменой.\n\n\
             УПРАВЛЕНИЕ:\n\
             {shortcuts}\n"
        );
        zip.start_file("README_RUS.txt", options)?;
        zip.write_all(readme.as_bytes())?;

        let mut buf = Vec::new();
        for (src, arc) in &unique {
            zip.start_file(arc, options)?;
            buf.clear();
            File::open(src)?.read_to_end(&mut buf)?;
            zip.write_all(&buf)?;
        }
        zip.finish()?;

        let size = fs::metadata(&out_zip).map(|m| m.len()).unwrap_or(0);
        let files_count = unique.len();
        Ok(ExportResult {
            ok: true,
            error: None,
            path: Some(out_zip.display().to_string()),
            filename: Some(filename.clone()),
            size,
            files_count,
            engine: engine_type,
            message: format!(
                "Патч успешно собран: {filename} ({files_count} файлов, {:.1} КБ)",
                size as f64 / 1024.0
            ),
        })
    }
}
