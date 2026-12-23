use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde_json::Value;

use crate::types::{backup_copy_if_missing, is_meaningful_text, ExtractedEntry, InjectionOutcome};

const DB_FILES: [&str; 8] = [
    "Actors.json",
    "Classes.json",
    "Skills.json",
    "Items.json",
    "Weapons.json",
    "Armors.json",
    "Enemies.json",
    "States.json",
];

const DB_FIELDS: [&str; 8] = [
    "name",
    "description",
    "nickname",
    "profile",
    "message1",
    "message2",
    "message3",
    "message4",
];

fn is_technical_flag_value(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "untitled"
            | "subtitle"
            | "walk"
            | "idle"
            | "run"
            | "attack"
            | "skills"
            | "guard"
            | "item"
            | "escape"
            | "command window"
            | "end"
            | "cast 4"
            | "window"
            | "cast"
            | "step"
            | "custom"
            | "decision2"
            | "cursor1"
            | "key"
            | "defense"
    )
}

pub fn data_root(game_dir: &Path) -> Option<PathBuf> {
    let www = game_dir.join("www").join("data");
    if www.is_dir() {
        return Some(www);
    }
    let direct = game_dir.join("data");
    if direct.is_dir() {
        return Some(direct);
    }
    None
}

pub fn extract_mv_mz(game_dir: &Path) -> Result<Vec<ExtractedEntry>> {
    let mut entries = Vec::new();
    let Some(data_dir) = data_root(game_dir) else {
        // Fallback: try VX Ace RGSS3A / rvdata2
        return extract_vx_ace(game_dir);
    };

    // 1. Database files (Actors, Items, Skills, etc.)
    for fname in DB_FILES {
        let fp = data_dir.join(fname);
        if !fp.is_file() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&fp) else { continue };
        let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&raw) else { continue };
        for (idx, item) in arr.iter().enumerate() {
            let Some(obj) = item.as_object() else { continue };
            for field in DB_FIELDS {
                if let Some(val) = obj.get(field).and_then(|v| v.as_str())
                    && is_meaningful_text(val)
                    && !is_technical_flag_value(val)
                {
                    entries.push(ExtractedEntry {
                        id: format!("db:{fname}:{idx}:{field}"),
                        source: val.to_string(),
                        speaker: None,
                        kind: if field == "name" { "ui".into() } else { "dialogue".into() },
                        scene: fname.into(),
                    });
                }
            }
        }
    }

    // 2. System.json
    let sys_path = data_dir.join("System.json");
    if sys_path.is_file()
        && let Ok(raw) = fs::read_to_string(&sys_path)
        && let Ok(mut sys_val) = serde_json::from_str::<Value>(&raw)
    {
        if let Some(title) = sys_val.get("gameTitle").and_then(|v| v.as_str())
            && is_meaningful_text(title)
        {
            entries.push(ExtractedEntry {
                id: "sys:gameTitle".into(),
                source: title.to_string(),
                speaker: None,
                kind: "ui".into(),
                scene: "System.json".into(),
            });
        }
        for arr_key in ["armorTypes", "equipTypes", "skillTypes", "weaponTypes", "elements"] {
            if let Some(arr) = sys_val.get(arr_key).and_then(|v| v.as_array()) {
                for (idx, item) in arr.iter().enumerate() {
                    if let Some(s) = item.as_str()
                        && is_meaningful_text(s)
                    {
                        entries.push(ExtractedEntry {
                            id: format!("sys:{arr_key}:{idx}"),
                            source: s.to_string(),
                            speaker: None,
                            kind: "ui".into(),
                            scene: "System.json".into(),
                        });
                    }
                }
            }
        }
        if let Some(terms) = sys_val.get_mut("terms").and_then(|v| v.as_object()) {
            for (section, val) in terms.iter() {
                match val {
                    Value::Array(arr) => {
                        for (idx, item) in arr.iter().enumerate() {
                            if let Some(s) = item.as_str()
                                && is_meaningful_text(s)
                            {
                                entries.push(ExtractedEntry {
                                    id: format!("sys:terms:{section}:{idx}"),
                                    source: s.to_string(),
                                    speaker: None,
                                    kind: "ui".into(),
                                    scene: "System.json".into(),
                                });
                            }
                        }
                    }
                    Value::Object(map) => {
                        for (k, item) in map {
                            if let Some(s) = item.as_str()
                                && is_meaningful_text(s)
                            {
                                entries.push(ExtractedEntry {
                                    id: format!("sys:terms:{section}:{k}"),
                                    source: s.to_string(),
                                    speaker: None,
                                    kind: "ui".into(),
                                    scene: "System.json".into(),
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // 3. CommonEvents.json
    let ce_path = data_dir.join("CommonEvents.json");
    if ce_path.is_file()
        && let Ok(raw) = fs::read_to_string(&ce_path)
        && let Ok(Value::Array(events)) = serde_json::from_str::<Value>(&raw)
    {
        for (ev_idx, ev) in events.iter().enumerate() {
            if let Some(list) = ev.get("list").and_then(|v| v.as_array()) {
                extract_event_list(list, &format!("ce:{ev_idx}"), "CommonEvents.json", &mut entries);
            }
        }
    }

    // 4. Map*.json
    if let Ok(read_dir) = fs::read_dir(&data_dir) {
        let mut map_files: Vec<PathBuf> = read_dir
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let n = p.file_name().unwrap_or_default().to_string_lossy();
                n.starts_with("Map") && n.ends_with(".json") && n != "MapInfos.json"
            })
            .collect();
        map_files.sort();

        for mp in map_files {
            let fname = mp.file_name().unwrap().to_string_lossy().to_string();
            let Ok(raw) = fs::read_to_string(&mp) else { continue };
            let Ok(map_val) = serde_json::from_str::<Value>(&raw) else { continue };
            if let Some(display_name) = map_val.get("displayName").and_then(|v| v.as_str())
                && is_meaningful_text(display_name)
            {
                entries.push(ExtractedEntry {
                    id: format!("map:{fname}:displayName"),
                    source: display_name.to_string(),
                    speaker: None,
                    kind: "ui".into(),
                    scene: fname.clone(),
                });
            }
            if let Some(events) = map_val.get("events").and_then(|v| v.as_array()) {
                for (ev_idx, ev) in events.iter().enumerate() {
                    if let Some(pages) = ev.get("pages").and_then(|v| v.as_array()) {
                        for (pg_idx, pg) in pages.iter().enumerate() {
                            if let Some(list) = pg.get("list").and_then(|v| v.as_array()) {
                                extract_event_list(
                                    list,
                                    &format!("map:{fname}:{ev_idx}:{pg_idx}"),
                                    &fname,
                                    &mut entries,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(entries)
}

fn extract_event_list(list: &[Value], prefix: &str, scene: &str, out: &mut Vec<ExtractedEntry>) {
    let mut i = 0usize;
    let mut cur_speaker: Option<String> = None;

    while i < list.len() {
        let cmd = &list[i];
        let code = cmd.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        let params = cmd.get("parameters").and_then(|v| v.as_array());

        match code {
            // Show Text header: parameters[4] in MZ is speaker name
            101 => {
                cur_speaker = params
                    .and_then(|p| p.get(4))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                if let Some(ref spk) = cur_speaker
                    && is_meaningful_text(spk)
                {
                    out.push(ExtractedEntry {
                        id: format!("{prefix}:spk:{i}"),
                        source: spk.clone(),
                        speaker: Some(spk.clone()),
                        kind: "speaker".into(),
                        scene: scene.into(),
                    });
                }
            }
            // Dialogue lines (401) / Scrolling text (405): group consecutive lines
            401 | 405 => {
                let start_idx = i;
                let mut lines = Vec::new();
                while i < list.len() {
                    let c = list[i].get("code").and_then(|v| v.as_i64()).unwrap_or(0);
                    if c != code {
                        break;
                    }
                    let line = list[i]
                        .get("parameters")
                        .and_then(|p| p.get(0))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    lines.push(line);
                    i += 1;
                }
                let joined = lines.join("\n");
                if is_meaningful_text(&joined) {
                    out.push(ExtractedEntry {
                        id: format!("{prefix}:dlg:{start_idx}:{}", lines.len()),
                        source: joined,
                        speaker: cur_speaker.clone(),
                        kind: "dialogue".into(),
                        scene: scene.into(),
                    });
                }
                continue;
            }
            // Show Choices
            102 => {
                if let Some(choices) = params.and_then(|p| p.first()).and_then(|v| v.as_array()) {
                    for (ci, ch) in choices.iter().enumerate() {
                        if let Some(s) = ch.as_str()
                            && is_meaningful_text(s)
                        {
                            out.push(ExtractedEntry {
                                id: format!("{prefix}:choice:{i}:{ci}"),
                                source: s.to_string(),
                                speaker: Some("Выбор".into()),
                                kind: "choice".into(),
                                scene: scene.into(),
                            });
                        }
                    }
                }
            }
            // Actor name / nickname / profile change (320 / 324 / 325)
            320 | 324 | 325 => {
                if let Some(s) = params.and_then(|p| p.get(1)).and_then(|v| v.as_str())
                    && is_meaningful_text(s)
                {
                    out.push(ExtractedEntry {
                        id: format!("{prefix}:cmd{code}:{i}"),
                        source: s.to_string(),
                        speaker: None,
                        kind: "dialogue".into(),
                        scene: scene.into(),
                    });
                }
            }
            // MV plugin command: YEP_GabWindow shows short floating messages
            // ("GabText ...") without a normal Show Text command.
            356 => {
                if let Some(command) = params
                    .and_then(|p| p.first())
                    .and_then(|v| v.as_str())
                    && let Some(text) = gab_text_from_plugin_command(command)
                {
                    out.push(ExtractedEntry {
                        id: format!("{prefix}:gab:{i}"),
                        source: text.to_string(),
                        speaker: None,
                        kind: "dialogue".into(),
                        scene: scene.into(),
                    });
                }
            }
            _ => {}
        }
        i += 1;
    }
}

/// Text argument of the YEP_GabWindow `GabText <message>` plugin command.
fn gab_text_from_plugin_command(command: &str) -> Option<&str> {
    let rest = command.trim_start().strip_prefix("GabText")?;
    if !rest.is_empty() && !rest.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    let text = rest.trim();
    (!text.is_empty()).then_some(text)
}

pub fn inject_mv_mz(
    game_dir: &Path,
    translations: &HashMap<String, String>,
    backup_root: Option<&Path>,
) -> Result<InjectionOutcome> {
    let Some(data_dir) = data_root(game_dir) else {
        bail!("Папка data/ RPG Maker MV/MZ не найдена");
    };
    let mut files_added = Vec::new();
    let mut push_bak = |bak: &Path| {
        if let Ok(rel) = bak.strip_prefix(game_dir) {
            files_added.push(rel.to_string_lossy().replace('\\', "/"));
        }
    };

    let mut files_modified = Vec::new();
    let mut warnings = Vec::new();

    // 1. DB files
    for fname in DB_FILES {
        let fp = data_dir.join(fname);
        if !fp.is_file() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&fp) else { continue };
        let Ok(mut val) = serde_json::from_str::<Value>(&raw) else { continue };
        let mut changed = false;
        if let Some(arr) = val.as_array_mut() {
            for (idx, item) in arr.iter_mut().enumerate() {
                if let Some(obj) = item.as_object_mut() {
                    for field in DB_FIELDS {
                        let key = format!("db:{fname}:{idx}:{field}");
                        if let Some(tr) = translations.get(&key)
                            && !tr.trim().is_empty()
                            && obj.contains_key(field)
                        {
                            obj.insert(field.into(), Value::String(tr.clone()));
                            changed = true;
                        }
                    }
                }
            }
        }
        if changed {
            backup_copy_if_missing(game_dir, &fp, backup_root)?;
            let bak = fp.with_extension("json.bak");
            if !bak.exists() {
                crate::unity::journal_added_file(backup_root, game_dir, &bak)?;
                if fs::copy(&fp, &bak).is_ok() {
                    push_bak(&bak);
                }
            }
            fs::write(&fp, serde_json::to_string(&val)?)?;
            files_modified.push(fp.display().to_string());
        }
    }

    // 2. System.json
    let sys_path = data_dir.join("System.json");
    if sys_path.is_file()
        && let Ok(raw) = fs::read_to_string(&sys_path)
        && let Ok(mut sys_val) = serde_json::from_str::<Value>(&raw)
    {
        let mut changed = false;
        if let Some(tr) = translations.get("sys:gameTitle")
            && !tr.trim().is_empty()
        {
            sys_val["gameTitle"] = Value::String(tr.clone());
            changed = true;
        }
        for arr_key in ["armorTypes", "equipTypes", "skillTypes", "weaponTypes", "elements"] {
            if let Some(arr) = sys_val.get_mut(arr_key).and_then(|v| v.as_array_mut()) {
                for (idx, item) in arr.iter_mut().enumerate() {
                    let key = format!("sys:{arr_key}:{idx}");
                    if let Some(tr) = translations.get(&key)
                        && !tr.trim().is_empty()
                    {
                        *item = Value::String(tr.clone());
                        changed = true;
                    }
                }
            }
        }
        if let Some(terms) = sys_val.get_mut("terms").and_then(|v| v.as_object_mut()) {
            for (section, val) in terms.iter_mut() {
                match val {
                    Value::Array(arr) => {
                        for (idx, item) in arr.iter_mut().enumerate() {
                            let key = format!("sys:terms:{section}:{idx}");
                            if let Some(tr) = translations.get(&key)
                                && !tr.trim().is_empty()
                            {
                                *item = Value::String(tr.clone());
                                changed = true;
                            }
                        }
                    }
                    Value::Object(map) => {
                        for (k, item) in map.iter_mut() {
                            let key = format!("sys:terms:{section}:{k}");
                            if let Some(tr) = translations.get(&key)
                                && !tr.trim().is_empty()
                            {
                                *item = Value::String(tr.clone());
                                changed = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if changed {
            backup_copy_if_missing(game_dir, &sys_path, backup_root)?;
            fs::write(&sys_path, serde_json::to_string(&sys_val)?)?;
            files_modified.push(sys_path.display().to_string());
        }
    }

    // 3. CommonEvents.json
    let ce_path = data_dir.join("CommonEvents.json");
    if ce_path.is_file()
        && let Ok(raw) = fs::read_to_string(&ce_path)
        && let Ok(mut ce_val) = serde_json::from_str::<Value>(&raw)
    {
        let mut changed = false;
        if let Some(events) = ce_val.as_array_mut() {
            for (ev_idx, ev) in events.iter_mut().enumerate() {
                if let Some(list) = ev.get_mut("list").and_then(|v| v.as_array_mut())
                    && inject_event_list(list, &format!("ce:{ev_idx}"), translations)
                {
                    changed = true;
                }
            }
        }
        if changed {
            backup_copy_if_missing(game_dir, &ce_path, backup_root)?;
            let bak = ce_path.with_extension("json.bak");
            if !bak.exists() {
                crate::unity::journal_added_file(backup_root, game_dir, &bak)?;
                if fs::copy(&ce_path, &bak).is_ok() {
                    push_bak(&bak);
                }
            }
            fs::write(&ce_path, serde_json::to_string(&ce_val)?)?;
            files_modified.push(ce_path.display().to_string());
        }
    }

    // 4. Map*.json
    if let Ok(read_dir) = fs::read_dir(&data_dir) {
        for entry in read_dir.flatten() {
            let mp = entry.path();
            let fname = mp.file_name().unwrap_or_default().to_string_lossy().to_string();
            if !(fname.starts_with("Map") && fname.ends_with(".json") && fname != "MapInfos.json") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&mp) else { continue };
            let Ok(mut map_val) = serde_json::from_str::<Value>(&raw) else { continue };
            let mut changed = false;
            if let Some(tr) = translations.get(&format!("map:{fname}:displayName"))
                && !tr.trim().is_empty()
            {
                map_val["displayName"] = Value::String(tr.clone());
                changed = true;
            }
            if let Some(events) = map_val.get_mut("events").and_then(|v| v.as_array_mut()) {
                for (ev_idx, ev) in events.iter_mut().enumerate() {
                    if let Some(pages) = ev.get_mut("pages").and_then(|v| v.as_array_mut()) {
                        for (pg_idx, pg) in pages.iter_mut().enumerate() {
                            if let Some(list) = pg.get_mut("list").and_then(|v| v.as_array_mut())
                                && inject_event_list(
                                    list,
                                    &format!("map:{fname}:{ev_idx}:{pg_idx}"),
                                    translations,
                                )
                            {
                                changed = true;
                            }
                        }
                    }
                }
            }
            if changed {
                backup_copy_if_missing(game_dir, &mp, backup_root)?;
                fs::write(&mp, serde_json::to_string(&map_val)?)?;
                files_modified.push(mp.display().to_string());
            }
        }
    }

    if files_modified.is_empty() {
        warnings.push("Не найдено изменённых файлов RPG Maker для записи.".into());
    }

    Ok(InjectionOutcome {
        files_modified,
        files_added,
        warnings,
    })
}

fn inject_event_list(list: &mut [Value], prefix: &str, translations: &HashMap<String, String>) -> bool {
    let mut changed = false;
    let mut i = 0usize;
    while i < list.len() {
        let code = list[i].get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        match code {
            101 => {
                if let Some(tr) = translations.get(&format!("{prefix}:spk:{i}"))
                    && !tr.trim().is_empty()
                    && let Some(params) = list[i].get_mut("parameters").and_then(|v| v.as_array_mut())
                    && params.len() > 4
                {
                    params[4] = Value::String(tr.clone());
                    changed = true;
                }
            }
            401 | 405 => {
                let start_idx = i;
                let mut count = 0usize;
                while i < list.len() && list[i].get("code").and_then(|v| v.as_i64()).unwrap_or(0) == code {
                    count += 1;
                    i += 1;
                }
                let key = format!("{prefix}:dlg:{start_idx}:{count}");
                if let Some(tr) = translations.get(&key)
                    && !tr.trim().is_empty()
                {
                    let tr_lines: Vec<&str> = tr.split('\n').collect();
                    for offset in 0..count {
                        let val_str = if offset + 1 == count && tr_lines.len() > offset {
                            // Keep final line (or overflow wrapped lines) intact on the last slot
                            tr_lines[offset..].join("\n")
                        } else {
                            tr_lines.get(offset).copied().unwrap_or("").to_string()
                        };
                        if let Some(params) = list[start_idx + offset].get_mut("parameters").and_then(|v| v.as_array_mut())
                            && !params.is_empty()
                        {
                            params[0] = Value::String(val_str);
                        }
                    }
                    changed = true;
                }
                continue;
            }
            102 => {
                if let Some(params) = list[i].get_mut("parameters").and_then(|v| v.as_array_mut())
                    && let Some(choices) = params.get_mut(0).and_then(|v| v.as_array_mut())
                {
                    for (ci, ch) in choices.iter_mut().enumerate() {
                        if let Some(tr) = translations.get(&format!("{prefix}:choice:{i}:{ci}"))
                            && !tr.trim().is_empty()
                        {
                            *ch = Value::String(tr.clone());
                            changed = true;
                        }
                    }
                }
            }
            320 | 324 | 325 => {
                if let Some(tr) = translations.get(&format!("{prefix}:cmd{code}:{i}"))
                    && !tr.trim().is_empty()
                    && let Some(params) = list[i].get_mut("parameters").and_then(|v| v.as_array_mut())
                    && params.len() > 1
                {
                    params[1] = Value::String(tr.clone());
                    changed = true;
                }
            }
            356 => {
                let is_gab = list[i]
                    .get("parameters")
                    .and_then(|v| v.as_array())
                    .and_then(|p| p.first())
                    .and_then(|v| v.as_str())
                    .is_some_and(|command| gab_text_from_plugin_command(command).is_some());
                if is_gab
                    && let Some(tr) = translations.get(&format!("{prefix}:gab:{i}"))
                    && !tr.trim().is_empty()
                    && let Some(params) = list[i].get_mut("parameters").and_then(|v| v.as_array_mut())
                {
                    params[0] = Value::String(format!("GabText {}", tr.trim()));
                    changed = true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    changed
}

/// Extract readable UTF-8 strings from Ruby Marshal / RGSS3A archives (RPG Maker VX Ace).
pub fn extract_vx_ace(game_dir: &Path) -> Result<Vec<ExtractedEntry>> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();

    // Unpacked Data/*.rvdata2 first
    let data_dir = game_dir.join("Data");
    if data_dir.is_dir()
        && let Ok(read_dir) = fs::read_dir(&data_dir)
    {
        for entry in read_dir.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("rvdata2")
                && let Ok(raw) = fs::read(&p)
            {
                let fname = p.file_name().unwrap().to_string_lossy().to_string();
                collect_ruby_marshal_strings(&raw, &fname, &mut seen, &mut entries);
            }
        }
    }

    // Encrypted Game.rgss3a archive fallback
    let rgss3a = game_dir.join("Game.rgss3a");
    if entries.is_empty() && rgss3a.is_file() {
        let raw = fs::read(&rgss3a)?;
        for (name, payload) in read_rgss3a_entries(&raw)? {
            if name.ends_with(".rvdata2") {
                collect_ruby_marshal_strings(&payload, &name, &mut seen, &mut entries);
            }
        }
    }

    Ok(entries)
}

fn read_rgss3a_entries(data: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    if data.len() < 12 || &data[..8] != b"RGSSAD\x00\x03" {
        bail!("Неверный заголовок архива RGSS3A");
    }
    let seed = u32::from_le_bytes(data[8..12].try_into()?);
    let master_key = seed.wrapping_mul(9).wrapping_add(3);
    let mut pos = 12usize;
    let mut index = Vec::new();

    while pos + 16 <= data.len() {
        let off = u32::from_le_bytes(data[pos..pos + 4].try_into()?) ^ master_key;
        if off == 0 {
            break;
        }
        let size = u32::from_le_bytes(data[pos + 4..pos + 8].try_into()?) ^ master_key;
        let file_key = u32::from_le_bytes(data[pos + 8..pos + 12].try_into()?) ^ master_key;
        let name_len = (u32::from_le_bytes(data[pos + 12..pos + 16].try_into()?) ^ master_key) as usize;
        pos += 16;
        if pos + name_len > data.len() {
            break;
        }
        let mut name_bytes = Vec::with_capacity(name_len);
        for i in 0..name_len {
            let kbyte = ((master_key >> ((i % 4) * 8)) & 0xff) as u8;
            name_bytes.push(data[pos + i] ^ kbyte);
        }
        pos += name_len;
        let name = String::from_utf8_lossy(&name_bytes).replace('\\', "/");
        index.push((name, off as usize, size as usize, file_key));
    }

    let mut out = Vec::with_capacity(index.len());
    for (name, off, size, mut fkey) in index {
        if off + size > data.len() {
            continue;
        }
        let mut buf = data[off..off + size].to_vec();
        let mut idx = 0usize;
        while idx < buf.len() {
            let kbytes = fkey.to_le_bytes();
            for j in 0..4 {
                if idx + j < buf.len() {
                    buf[idx + j] ^= kbytes[j];
                }
            }
            fkey = fkey.wrapping_mul(7).wrapping_add(3);
            idx += 4;
        }
        out.push((name, buf));
    }
    Ok(out)
}

/// Lightweight scanner for Ruby Marshal UTF-8 string literals inside `.rvdata2`.
fn collect_ruby_marshal_strings(
    raw: &[u8],
    scene: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<ExtractedEntry>,
) {
    if raw.len() < 4 || raw[0] != 0x04 || raw[1] != 0x08 {
        return;
    }
    let mut i = 2usize;
    while i + 2 < raw.len() {
        // Marshal string tag `"` (0x22) followed by Ruby fixnum length
        if raw[i] == b'"'
            && let Some((len, next_pos)) = read_ruby_fixnum(raw, i + 1)
            && len > 0
            && len < 4096
            && next_pos + len <= raw.len()
        {
            if let Ok(s) = std::str::from_utf8(&raw[next_pos..next_pos + len])
                && is_meaningful_text(s)
                && seen.insert(format!("{scene}:{s}"))
            {
                let idx = out.len();
                out.push(ExtractedEntry {
                    id: format!("rvdata2:{scene}:{idx}"),
                    source: s.to_string(),
                    speaker: None,
                    kind: "dialogue".into(),
                    scene: scene.into(),
                });
            }
            i = next_pos + len;
            continue;
        }
        i += 1;
    }
}

fn read_ruby_fixnum(data: &[u8], pos: usize) -> Option<(usize, usize)> {
    let b = *data.get(pos)? as i8;
    if b == 0 {
        return Some((0, pos + 1));
    }
    if b >= 6 {
        return Some(((b - 5) as usize, pos + 1));
    }
    match b {
        1 => Some((*data.get(pos + 1)? as usize, pos + 2)),
        2 => {
            let v = u16::from_le_bytes([*data.get(pos + 1)?, *data.get(pos + 2)?]);
            Some((v as usize, pos + 3))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruby_fixnum_parses_short_strings() {
        let data = [b'"', 10, b'H', b'e', b'l', b'l', b'o'];
        assert_eq!(read_ruby_fixnum(&data, 1), Some((5, 2)));
    }

    #[test]
    fn mv_dialogue_injection_preserves_single_and_final_lines() {
        let mut list = vec![
            serde_json::json!({"code": 401, "indent": 0, "parameters": ["Hello!"]}),
            serde_json::json!({"code": 101, "indent": 0, "parameters": ["", 0, 0, 2]}),
            serde_json::json!({"code": 401, "indent": 0, "parameters": ["Line one"]}),
            serde_json::json!({"code": 401, "indent": 0, "parameters": ["Line two"]}),
        ];
        let mut tr = HashMap::new();
        tr.insert("ce:0:dlg:0:1".to_string(), "Привет!".to_string());
        tr.insert("ce:0:dlg:2:2".to_string(), "Первая\nВторая".to_string());
        assert!(inject_event_list(&mut list, "ce:0", &tr));
        assert_eq!(list[0]["parameters"][0], "Привет!");
        assert_eq!(list[2]["parameters"][0], "Первая");
        assert_eq!(list[3]["parameters"][0], "Вторая");
    }

    #[test]
    fn rgss3a_index_keeps_constant_master_key() {
        let seed: u32 = 12345;
        let mk = seed.wrapping_mul(9).wrapping_add(3);
        let mut archive = Vec::new();
        archive.extend_from_slice(b"RGSSAD\x00\x03");
        archive.extend_from_slice(&seed.to_le_bytes());

        let mut push_entry = |name: &str, payload: &[u8], fkey: u32, off: u32| {
            archive.extend_from_slice(&(off ^ mk).to_le_bytes());
            archive.extend_from_slice(&((payload.len() as u32) ^ mk).to_le_bytes());
            archive.extend_from_slice(&(fkey ^ mk).to_le_bytes());
            archive.extend_from_slice(&((name.len() as u32) ^ mk).to_le_bytes());
            for (i, b) in name.as_bytes().iter().enumerate() {
                archive.push(*b ^ ((mk >> ((i % 4) * 8)) & 0xff) as u8);
            }
        };
        // Header + 2 entries + 4-byte 0 terminator
        let p0 = b"abc";
        let p1 = b"xyz";
        let hdr0 = 16 + "Data/A.rvdata2".len() as u32;
        let hdr1 = 16 + "Data/B.rvdata2".len() as u32;
        let off0 = 12 + hdr0 + hdr1 + 4;
        let off1 = off0 + p0.len() as u32;
        push_entry("Data/A.rvdata2", p0, 11, off0);
        push_entry("Data/B.rvdata2", p1, 22, off1);
        archive.extend_from_slice(&(0u32 ^ mk).to_le_bytes());
        archive.extend_from_slice(p0);
        archive.extend_from_slice(p1);

        let entries = read_rgss3a_entries(&archive).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].0, "Data/A.rvdata2");
        assert_eq!(entries[1].0, "Data/B.rvdata2");
    }

    #[test]
    fn gab_text_plugin_command_is_extracted_and_injected() {
        let mut list = vec![
            serde_json::json!({
                "code": 356,
                "indent": 0,
                "parameters": ["GabText \\C[10]Hello\\C[0] there. "]
            }),
            serde_json::json!({
                "code": 356,
                "indent": 0,
                "parameters": ["GabFaceName portrait"]
            }),
        ];
        let mut entries = Vec::new();
        extract_event_list(&list, "ce:7", "CommonEvents.json", &mut entries);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "ce:7:gab:0");
        assert_eq!(entries[0].source, "\\C[10]Hello\\C[0] there.");
        assert_eq!(entries[0].kind, "dialogue");

        let mut tr = HashMap::new();
        tr.insert("ce:7:gab:0".to_string(), "\\C[10]Привет\\C[0] мир.".to_string());
        assert!(inject_event_list(&mut list, "ce:7", &tr));
        assert_eq!(list[0]["parameters"][0], "GabText \\C[10]Привет\\C[0] мир.");
        assert_eq!(list[1]["parameters"][0], "GabFaceName portrait");
    }
}
