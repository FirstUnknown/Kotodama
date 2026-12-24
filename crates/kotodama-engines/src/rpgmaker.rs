use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Result, bail};
use regex::Regex;
use serde_json::Value;

use crate::types::{ExtractedEntry, InjectionOutcome, backup_copy_if_missing, is_meaningful_text};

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
        let Ok(raw) = fs::read_to_string(&fp) else {
            continue;
        };
        let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        for (idx, item) in arr.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                continue;
            };
            for field in DB_FIELDS {
                if let Some(val) = obj.get(field).and_then(|v| v.as_str())
                    && is_meaningful_text(val)
                    && !is_technical_flag_value(val)
                {
                    entries.push(ExtractedEntry {
                        id: format!("db:{fname}:{idx}:{field}"),
                        source: val.to_string(),
                        speaker: None,
                        kind: if field == "name" {
                            "ui".into()
                        } else {
                            "dialogue".into()
                        },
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
        for arr_key in [
            "armorTypes",
            "equipTypes",
            "skillTypes",
            "weaponTypes",
            "elements",
        ] {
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
        if let Some(currency) = sys_val.get("currencyUnit").and_then(|v| v.as_str())
            && is_meaningful_text(currency)
            && !has_cyrillic(currency)
        {
            entries.push(ExtractedEntry {
                id: "sys:currencyUnit".into(),
                source: currency.to_string(),
                speaker: None,
                kind: "ui".into(),
                scene: "System.json".into(),
            });
        }
        if let Some(variables) = sys_val.get("variables").and_then(|v| v.as_array()) {
            for (idx, item) in variables.iter().enumerate() {
                if let Some(name) = item.as_str()
                    && is_meaningful_text(name)
                    && !has_cyrillic(name)
                {
                    entries.push(ExtractedEntry {
                        id: format!("sys:variables:{idx}"),
                        source: name.to_string(),
                        speaker: None,
                        kind: "ui".into(),
                        scene: "System.json".into(),
                    });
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
                extract_event_list(
                    list,
                    &format!("ce:{ev_idx}"),
                    "CommonEvents.json",
                    &mut entries,
                );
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
            let Ok(raw) = fs::read_to_string(&mp) else {
                continue;
            };
            let Ok(map_val) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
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
                                extract_active_messages(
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

    let plugins_path = data_dir.parent().map(|p| p.join("js").join("plugins.js"));
    if let Some(path) = plugins_path
        && let Ok(raw) = fs::read_to_string(&path)
        && let Some(plugins) = parse_plugins_js(&raw)
    {
        extract_plugin_entries(&plugins, &mut entries);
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
                if let Some(command) = params.and_then(|p| p.first()).and_then(|v| v.as_str())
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
        let Ok(raw) = fs::read_to_string(&fp) else {
            continue;
        };
        let Ok(mut val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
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
        for arr_key in [
            "armorTypes",
            "equipTypes",
            "skillTypes",
            "weaponTypes",
            "elements",
        ] {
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
        if let Some(currency) = translations.get("sys:currencyUnit")
            && !currency.trim().is_empty()
        {
            sys_val["currencyUnit"] = Value::String(currency.clone());
            changed = true;
        }
        if let Some(variables) = sys_val.get_mut("variables").and_then(|v| v.as_array_mut()) {
            for (idx, item) in variables.iter_mut().enumerate() {
                let key = format!("sys:variables:{idx}");
                if let Some(tr) = translations.get(&key)
                    && !tr.trim().is_empty()
                {
                    *item = Value::String(tr.clone());
                    changed = true;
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
            let fname = mp
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if !(fname.starts_with("Map") && fname.ends_with(".json") && fname != "MapInfos.json") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&mp) else {
                continue;
            };
            let Ok(mut map_val) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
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
                            if let Some(list) = pg.get_mut("list").and_then(|v| v.as_array_mut()) {
                                let prefix = format!("map:{fname}:{ev_idx}:{pg_idx}");
                                if inject_event_list(list, &prefix, translations) {
                                    changed = true;
                                }
                                if inject_active_messages(list, &prefix, translations) {
                                    changed = true;
                                }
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

    let plugins_path = data_dir.parent().map(|p| p.join("js").join("plugins.js"));
    if let Some(path) = plugins_path
        && let Ok(raw) = fs::read_to_string(&path)
        && let Some(mut plugins) = parse_plugins_js(&raw)
        && inject_plugin_entries(&mut plugins, translations)
        && let Some(new_raw) = serialize_plugins_js(&raw, &plugins)
    {
        backup_copy_if_missing(game_dir, &path, backup_root)?;
        fs::write(&path, new_raw)?;
        files_modified.push(path.display().to_string());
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

fn inject_event_list(
    list: &mut [Value],
    prefix: &str,
    translations: &HashMap<String, String>,
) -> bool {
    let mut changed = false;
    let mut i = 0usize;
    while i < list.len() {
        let code = list[i].get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        match code {
            101 => {
                if let Some(tr) = translations.get(&format!("{prefix}:spk:{i}"))
                    && !tr.trim().is_empty()
                    && let Some(params) =
                        list[i].get_mut("parameters").and_then(|v| v.as_array_mut())
                    && params.len() > 4
                {
                    params[4] = Value::String(tr.clone());
                    changed = true;
                }
            }
            401 | 405 => {
                let start_idx = i;
                let mut count = 0usize;
                while i < list.len()
                    && list[i].get("code").and_then(|v| v.as_i64()).unwrap_or(0) == code
                {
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
                        if let Some(params) = list[start_idx + offset]
                            .get_mut("parameters")
                            .and_then(|v| v.as_array_mut())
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
                    && let Some(params) =
                        list[i].get_mut("parameters").and_then(|v| v.as_array_mut())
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
                    && let Some(params) =
                        list[i].get_mut("parameters").and_then(|v| v.as_array_mut())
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

fn has_cyrillic(s: &str) -> bool {
    s.chars().any(|c| ('\u{0400}'..='\u{04ff}').contains(&c))
}

fn parse_json_string_or_container(s: &str) -> Option<Value> {
    let t = s.trim();
    if t.len() < 2 {
        return None;
    }
    let quoted = t.starts_with('"') && t.ends_with('"');
    let container =
        (t.starts_with('{') && t.ends_with('}')) || (t.starts_with('[') && t.ends_with(']'));
    if !quoted && !container {
        return None;
    }
    let value: Value = serde_json::from_str(t).ok()?;
    if (quoted && value.is_string()) || (container && (value.is_object() || value.is_array())) {
        Some(value)
    } else {
        None
    }
}

/// Walk a plugin parameter value, transparently decoding nested JSON-string layers.
/// Path uses `/` for object keys and array indices and does not change across wrappers.
fn collect_encoded_text(value: &Value, path: &str, depth: u8, out: &mut Vec<(String, String)>) {
    if depth > 12 {
        return;
    }
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                collect_encoded_text(child, &format!("{path}/{key}"), depth + 1, out);
            }
        }
        Value::Array(items) => {
            for (idx, child) in items.iter().enumerate() {
                collect_encoded_text(child, &format!("{path}/{idx}"), depth + 1, out);
            }
        }
        Value::String(text) => {
            if matches!(text.trim(), "true" | "false" | "null") {
                return;
            }
            if let Some(inner) = parse_json_string_or_container(text) {
                collect_encoded_text(&inner, path, depth + 1, out);
                return;
            }
            if is_meaningful_text(text) {
                out.push((path.to_string(), text.clone()));
            }
        }
        _ => {}
    }
}

/// Rewrite only leaves whose path has a non-empty translation. Nested JSON is parsed and
/// re-encoded with the original wrapper shape (quoted string / array / object).
fn rewrite_encoded_json(
    value: &mut Value,
    path: &str,
    translations: &HashMap<String, String>,
    depth: u8,
) -> bool {
    if depth > 12 {
        return false;
    }
    match value {
        Value::Object(map) => {
            let mut changed = false;
            for (key, child) in map.iter_mut() {
                changed |=
                    rewrite_encoded_json(child, &format!("{path}/{key}"), translations, depth + 1);
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for (idx, child) in items.iter_mut().enumerate() {
                changed |=
                    rewrite_encoded_json(child, &format!("{path}/{idx}"), translations, depth + 1);
            }
            changed
        }
        Value::String(text) => {
            if matches!(text.trim(), "true" | "false" | "null") {
                return false;
            }
            if let Some(mut inner) = parse_json_string_or_container(text) {
                let changed = rewrite_encoded_json(&mut inner, path, translations, depth + 1);
                if changed {
                    if let Ok(encoded) = serde_json::to_string(&inner) {
                        *text = encoded;
                        return true;
                    }
                }
                return false;
            }
            if let Some(tr) = translations.get(path)
                && !tr.trim().is_empty()
            {
                *text = tr.clone();
                return true;
            }
            false
        }
        _ => false,
    }
}

fn parse_plugins_js(raw: &str) -> Option<Vec<Value>> {
    let var_pos = raw.find("var $plugins")?;
    let start = raw[var_pos..].find('[')? + var_pos;
    let end = raw.rfind(']')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Vec<Value>>(&raw[start..=end]).ok()
}

fn serialize_plugins_js(raw: &str, plugins: &[Value]) -> Option<String> {
    let var_pos = raw.find("var $plugins")?;
    let start = raw[var_pos..].find('[')? + var_pos;
    let end = raw.rfind(']')?;
    if end <= start {
        return None;
    }
    let mut out = String::with_capacity(raw.len());
    out.push_str(&raw[..start]);
    out.push_str(&serde_json::to_string(plugins).ok()?);
    out.push_str(&raw[end + 1..]);
    Some(out)
}

fn parse_plugin_object_param(params: &Value, key: &str) -> Option<Value> {
    let raw = params.get(key)?.as_str()?;
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    value.is_object().then_some(value)
}

fn collect_plugin_leaves(value: &Value, path: &str, out: &mut Vec<(String, String)>) {
    collect_encoded_text(value, path, 0, out);
}

fn collect_plugin_top_fields(params: &Value, keys: &[&str], out: &mut Vec<(String, String)>) {
    for key in keys {
        if let Some(value) = params.get(key) {
            collect_plugin_leaves(value, key, out);
        }
    }
}

fn last_path_part(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or("")
}

fn extract_plugin_entries(plugins: &[Value], out: &mut Vec<ExtractedEntry>) {
    for (plugin_idx, plugin) in plugins.iter().enumerate() {
        if plugin.get("status").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let Some(name) = plugin.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(params) = plugin.get("parameters") else {
            continue;
        };
        let mut candidates: Vec<(String, String)> = Vec::new();
        match name {
            "WAY_Achievements" => {
                collect_plugin_top_fields(params, &["titleText"], &mut candidates);
                if let Some(list) = params.get("achievementList") {
                    let mut raw = Vec::new();
                    collect_plugin_leaves(list, "achievementList", &mut raw);
                    // `category` is an internal filter key persisted in WAY_Achievements saves.
                    // Translating it (and `categories`) leaves old saves with a category that
                    // no longer matches the category list, so the achievement list turns empty.
                    let allowed = ["name", "description", "notCompletedDescription"];
                    for (path, text) in raw {
                        if allowed.contains(&last_path_part(&path)) {
                            candidates.push((path, text));
                        }
                    }
                }
            }
            "YEP_QuestJournal" => {
                for (key, field) in [
                    ("Quest List Window", "Type Order"),
                    ("Quest Title Window", "No Quest Title"),
                    ("Quest Data Window", "No Data Text"),
                    ("Quest Data Window", "Quest Data Format"),
                ] {
                    if let Some(obj) = parse_plugin_object_param(params, key)
                        && let Some(value) = obj.get(field)
                    {
                        collect_plugin_leaves(value, &format!("{key}/{field}"), &mut candidates);
                    }
                }
                for idx in 1..=100 {
                    let key = format!("Quest {idx}");
                    if let Some(obj) = parse_plugin_object_param(params, &key) {
                        collect_plugin_leaves(&obj, &key, &mut candidates);
                    }
                }
            }
            "YEP_SaveCore" => {
                collect_plugin_top_fields(
                    params,
                    &["Playtime", "Save Count", "Confirm Yes", "Confirm No"],
                    &mut candidates,
                );
            }
            "FELSKI_AUTOSAVE" => {
                collect_plugin_top_fields(
                    params,
                    &["Auto Save Text", "Save After Map Change Text"],
                    &mut candidates,
                );
            }
            "YEP_X_MapQuestWindow" => {
                collect_plugin_top_fields(
                    params,
                    &["Set Active", "Currently Active", "Clear Active"],
                    &mut candidates,
                );
            }
            "YEP_KeyboardConfig" => {
                collect_plugin_top_fields(
                    params,
                    &[
                        "Key Help",
                        "Default Layout",
                        "WASD Layout",
                        "Finish Config",
                        "OK Key",
                        "Cancel Key",
                        "Menu Key",
                        "Shift Key",
                        "PageUp Text",
                        "PageDown Text",
                    ],
                    &mut candidates,
                );
            }
            "YEP_X_ItemCategories" => {
                collect_plugin_top_fields(
                    params,
                    &[
                        "Hidden Item A",
                        "Hidden Item B",
                        "Consumable",
                        "Nonconsumable",
                        "Always Usable",
                        "Battle Usable",
                        "Field Usable",
                        "Never Usable",
                    ],
                    &mut candidates,
                );
            }
            "YEP_KeyNameEntry" => {
                collect_plugin_top_fields(params, &["KeyboardMsg"], &mut candidates);
            }
            "PKD_HelpInMessages" => {
                if let Some(value) = params.get("Help Messages") {
                    collect_plugin_leaves(value, "Help Messages", &mut candidates);
                }
                if let Some(value) = params.get("Auto Wrap Sentences") {
                    collect_plugin_leaves(value, "Auto Wrap Sentences", &mut candidates);
                }
                candidates.retain(|(path, _)| {
                    matches!(last_path_part(path), "Text" | "Sentence" | "Name" | "Title")
                });
            }
            _ => continue,
        }

        let prefix = format!("plugin:{plugin_idx}:{name}");
        for (path, source) in candidates {
            if !is_meaningful_text(&source)
                || has_cyrillic(&source)
                || !source.chars().any(|c| c.is_ascii_alphabetic())
            {
                continue;
            }
            out.push(ExtractedEntry {
                id: format!("{prefix}:{path}"),
                source,
                speaker: None,
                kind: "ui".into(),
                scene: "plugins.js".into(),
            });
        }
    }
}

fn inject_plugin_entries(plugins: &mut [Value], translations: &HashMap<String, String>) -> bool {
    let mut changed = false;
    for (plugin_idx, plugin) in plugins.iter_mut().enumerate() {
        let Some(name) = plugin
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        let prefix = format!("plugin:{plugin_idx}:{name}");
        if let Some(params) = plugin.get_mut("parameters").and_then(Value::as_object_mut) {
            for (key, value) in params.iter_mut() {
                changed |= rewrite_encoded_json(value, &format!("{prefix}:{key}"), translations, 0);
            }
        }
    }
    changed
}

fn active_message_regex() -> &'static Regex {
    static ACTIVE_MESSAGE: OnceLock<Regex> = OnceLock::new();
    ACTIVE_MESSAGE.get_or_init(|| {
        Regex::new(r"(?is)<(?:アクティブメッセージ|ActiveMessage)\s*[:\s]\s*([^>]+)>")
            .expect("valid KMS ActiveMessage regex")
    })
}

fn leading_comment_texts(list: &[Value]) -> Vec<String> {
    let mut texts = Vec::new();
    for cmd in list {
        let code = cmd.get("code").and_then(Value::as_i64).unwrap_or(0);
        if code != 108 && code != 408 {
            break;
        }
        texts.push(
            cmd.get("parameters")
                .and_then(Value::as_array)
                .and_then(|p| p.first())
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        );
    }
    texts
}

fn extract_active_messages(
    list: &[Value],
    prefix: &str,
    scene: &str,
    out: &mut Vec<ExtractedEntry>,
) {
    let joined = leading_comment_texts(list).join("\n");
    if joined.is_empty() {
        return;
    }
    for (ordinal, caps) in active_message_regex().captures_iter(&joined).enumerate() {
        let Some(capture) = caps.get(1) else {
            continue;
        };
        let source = capture.as_str();
        if !source.chars().any(|c| c.is_ascii_alphabetic()) || !is_meaningful_text(source) {
            continue;
        }
        out.push(ExtractedEntry {
            id: format!("{prefix}:active:{ordinal}"),
            source: source.to_string(),
            speaker: None,
            kind: "dialogue".into(),
            scene: scene.to_string(),
        });
    }
}

fn inject_active_messages(
    list: &mut [Value],
    prefix: &str,
    translations: &HashMap<String, String>,
) -> bool {
    let original_texts = leading_comment_texts(list);
    if original_texts.is_empty() {
        return false;
    }
    let joined = original_texts.join("\n");
    let mut spans = Vec::with_capacity(original_texts.len());
    let mut pos = 0usize;
    for (cmd_idx, text) in original_texts.iter().enumerate() {
        let end = pos + text.len();
        spans.push((cmd_idx, pos, end));
        pos = end + 1;
    }
    let matches: Vec<(usize, usize, usize, usize)> = active_message_regex()
        .captures_iter(&joined)
        .filter_map(|caps| {
            let whole = caps.get(0)?;
            let capture = caps.get(1)?;
            Some((whole.start(), whole.end(), capture.start(), capture.end()))
        })
        .collect();
    let mut changed = false;

    for (ordinal, (m_start, m_end, cap_start, cap_end)) in matches.into_iter().enumerate().rev() {
        let Some(tr) = translations.get(&format!("{prefix}:active:{ordinal}")) else {
            continue;
        };
        if tr.trim().is_empty() {
            continue;
        }
        let Some(first) = spans
            .iter()
            .position(|(_, s, e)| *e > m_start && *s < m_end)
        else {
            continue;
        };
        let Some(last) = spans
            .iter()
            .rposition(|(_, s, e)| *e > m_start && *s < m_end)
        else {
            continue;
        };
        let mut replacement = String::new();
        replacement.push_str(&joined[m_start..cap_start]);
        replacement.push_str(tr);
        replacement.push_str(&joined[cap_end..m_end]);

        if first == last {
            let (cmd_idx, start, _) = spans[first];
            let local_start = m_start - start;
            let local_end = m_end - start;
            if let Some(params) = list[cmd_idx]
                .get_mut("parameters")
                .and_then(Value::as_array_mut)
                && let Some(Value::String(current)) = params.first_mut()
                && local_end <= current.len()
                && current.is_char_boundary(local_start)
                && current.is_char_boundary(local_end)
            {
                current.replace_range(local_start..local_end, &replacement);
                changed = true;
            }
        } else {
            let (first_idx, first_start, _) = spans[first];
            let (last_idx, last_start, _) = spans[last];
            let first_text = list[first_idx]
                .get("parameters")
                .and_then(Value::as_array)
                .and_then(|p| p.first())
                .and_then(Value::as_str)
                .unwrap_or("");
            let last_text = list[last_idx]
                .get("parameters")
                .and_then(Value::as_array)
                .and_then(|p| p.first())
                .and_then(Value::as_str)
                .unwrap_or("");
            let (ok_first, ok_last) = (
                m_start >= first_start
                    && m_start - first_start <= first_text.len()
                    && first_text.is_char_boundary(m_start - first_start),
                m_end >= last_start
                    && m_end - last_start <= last_text.len()
                    && last_text.is_char_boundary(m_end - last_start),
            );
            if ok_first && ok_last {
                let new_first = format!("{}{}", &first_text[..m_start - first_start], replacement);
                let new_last_suffix = last_text[m_end - last_start..].to_string();
                let new_first = format!("{new_first}{new_last_suffix}");
                if let Some(params) = list[first_idx]
                    .get_mut("parameters")
                    .and_then(Value::as_array_mut)
                    && let Some(Value::String(s)) = params.first_mut()
                {
                    *s = new_first;
                }
                for command in &mut list[first_idx + 1..=last_idx] {
                    if let Some(Value::String(s)) = command
                        .get_mut("parameters")
                        .and_then(Value::as_array_mut)
                        .and_then(|p| p.first_mut())
                    {
                        s.clear();
                    }
                }
                changed = true;
            }
        }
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
        let name_len =
            (u32::from_le_bytes(data[pos + 12..pos + 16].try_into()?) ^ master_key) as usize;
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
        tr.insert(
            "ce:7:gab:0".to_string(),
            "\\C[10]Привет\\C[0] мир.".to_string(),
        );
        assert!(inject_event_list(&mut list, "ce:7", &tr));
        assert_eq!(list[0]["parameters"][0], "GabText \\C[10]Привет\\C[0] мир.");
        assert_eq!(list[1]["parameters"][0], "GabFaceName portrait");
    }

    #[test]
    fn nested_plugin_json_text_roundtrips_without_touching_condition() {
        let achievement = serde_json::json!({
            "name": "Hero",
            "description": "\"Hello there\"",
            "notCompletedDescription": "Not yet.",
            "condition": "$gameVariables.value(1) === 1"
        });
        let achievement_list = serde_json::json!([achievement.to_string()]);
        let mut encoded = Value::String(achievement_list.to_string());
        let mut leaves = Vec::new();
        collect_encoded_text(&encoded, "achievementList", 0, &mut leaves);
        assert!(leaves.iter().any(|(path, text)| {
            path == "achievementList/0/description" && text == "Hello there"
        }));
        assert!(
            leaves
                .iter()
                .any(|(path, _)| path == "achievementList/0/condition")
        );

        let mut tr = HashMap::new();
        tr.insert(
            "achievementList/0/description".to_string(),
            "Привет\nмир".to_string(),
        );
        assert!(rewrite_encoded_json(
            &mut encoded,
            "achievementList",
            &tr,
            0
        ));

        let list: Value = serde_json::from_str(encoded.as_str().unwrap()).unwrap();
        let decoded: Value = serde_json::from_str(list[0].as_str().unwrap()).unwrap();
        assert_eq!(decoded["description"], "\"Привет\\nмир\"");
        assert_eq!(decoded["condition"], "$gameVariables.value(1) === 1");
        assert_eq!(decoded["notCompletedDescription"], "Not yet.");
    }

    #[test]
    fn way_achievement_category_keys_are_not_translatable() {
        let achievement = serde_json::json!({
            "name": "Hero",
            "description": "Done",
            "notCompletedDescription": "Not yet",
            "category": "all",
            "condition": "true"
        });
        let list = serde_json::json!([achievement.to_string()]).to_string();
        let plugins = vec![serde_json::json!({
            "name": "WAY_Achievements",
            "status": true,
            "parameters": {
                "titleText": "\\i[87]Achievements",
                "categories": "[\"all\"]",
                "achievementList": list
            }
        })];
        let mut out = Vec::new();
        extract_plugin_entries(&plugins, &mut out);
        let ids: Vec<&str> = out.iter().map(|e| e.id.as_str()).collect();
        assert!(ids.iter().any(|id| id.ends_with("titleText")));
        assert!(ids.iter().any(|id| id.ends_with("/description")));
        assert!(!ids.iter().any(|id| id.ends_with("/category")));
        assert!(!ids.iter().any(|id| id.ends_with(":categories/0")));
    }

    #[test]
    fn active_message_multiline_comment_is_extracted_and_injected() {
        let mut list = vec![
            serde_json::json!({"code": 108, "indent": 0, "parameters": ["<ActiveMessage:Hello there"]}),
            serde_json::json!({"code": 408, "indent": 0, "parameters": ["friend!>"]}),
            serde_json::json!({"code": 0, "indent": 0, "parameters": []}),
        ];
        let mut entries = Vec::new();
        extract_active_messages(&list, "map:Map001.json:1:0", "Map001.json", &mut entries);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "map:Map001.json:1:0:active:0");
        assert_eq!(entries[0].source, "Hello there\nfriend!");

        let mut tr = HashMap::new();
        tr.insert(
            "map:Map001.json:1:0:active:0".to_string(),
            "Hi\nthere!".to_string(),
        );
        assert!(inject_active_messages(
            &mut list,
            "map:Map001.json:1:0",
            &tr
        ));
        assert_eq!(list[0]["parameters"][0], "<ActiveMessage:Hi\nthere!>");
        assert_eq!(list[1]["parameters"][0], "");

        let mut after = Vec::new();
        extract_active_messages(&list, "map:Map001.json:1:0", "Map001.json", &mut after);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].source, "Hi\nthere!");
    }
}
