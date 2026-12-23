use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use kotodama_engines::{detect_game, EngineKind};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::paths::Settings;
use crate::project::TranslationProject;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryGame {
    pub title: String,
    pub name: String,
    pub path: String,
    pub engine: String,
    pub engine_title: String,
    pub supported: bool,
    pub russified: bool,
    pub hidden: bool,
    pub can_export: bool,
    pub sources: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub appid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    pub cover_custom: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translated: Option<usize>,
}

pub struct InspectedFolder {
    pub title: String,
    pub name: String,
    pub path: String,
    pub engine: String,
    pub engine_title: String,
    pub supported: bool,
    pub russified: bool,
    pub can_export: bool,
}

fn norm_key(p: &str) -> String {
    p.trim().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

fn file_to_data_url(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    };
    let meta = fs::metadata(path).ok()?;
    if meta.len() > 6 * 1024 * 1024 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = *chunk.get(1).unwrap_or(&0) as usize;
        let b2 = *chunk.get(2).unwrap_or(&0) as usize;
        let n = (b0 << 16) | (b1 << 8) | b2;
        b64.push(TBL[(n >> 18) & 63] as char);
        b64.push(TBL[(n >> 12) & 63] as char);
        b64.push(if chunk.len() > 1 { TBL[(n >> 6) & 63] as char } else { '=' });
        b64.push(if chunk.len() > 2 { TBL[n & 63] as char } else { '=' });
    }
    Some(format!("data:{mime};base64,{b64}"))
}

fn has_game_exe(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for e in entries.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let low = fname.to_ascii_lowercase();
        if !low.ends_with(".exe") {
            continue;
        }
        if low.starts_with("unins")
            || low.starts_with("setup")
            || low.contains("crashhandler")
            || low.contains("kotodama")
            || low.contains("russificator")
            || low.contains("vcredist")
            || low.contains("dxwebsetup")
            || low.contains("ue4prereq")
            || low.contains("ueprereq")
            || low.contains("redist")
            || low == "7za.exe"
            || low == "uemodmanager.exe"
        {
            continue;
        }
        return true;
    }
    false
}

fn detect_extra_engine(dir: &Path) -> Option<(&'static str, &'static str)> {
    if dir.join("data.win").is_file() {
        return Some(("gamemaker", "GameMaker"));
    }
    if dir.join("Data.wolf").is_file() || dir.join("Data").join("BasicData").join("Game.dat").is_file() {
        return Some(("wolf", "Wolf RPG"));
    }
    // Chromium's locales/*.pak + icudtl.dat are also bundled by Qt WebEngine, CEF
    // and other desktop applications. Require an actual NW.js/Electron runtime marker
    // instead of classifying every Chromium-based program as a game engine.
    if dir.join("nw.dll").is_file()
        || dir.join("nw_elf.dll").is_file()
        || dir.join("nw.exe").is_file()
        || dir.join("package.nw").is_dir()
    {
        return Some(("nwjs", "NW.js / Chromium"));
    }
    if dir.join("resources").join("app.asar").is_file()
        || dir.join("resources").join("app").is_dir()
        || dir.join("electron.exe").is_file()
    {
        return Some(("electron", "Electron / Chromium"));
    }
    None
}

fn clean_display_title(raw_title: &str, game_path: &Path, stop_parent: Option<&Path>) -> String {
    let low = raw_title.trim().to_ascii_lowercase();
    if matches!(low.as_str(), "win" | "win64" | "win32" | "windows" | "bin" | "game" | "pc")
        && let Some(parent) = game_path.parent()
        && stop_parent.is_none_or(|sp| norm_key(&parent.display().to_string()) != norm_key(&sp.display().to_string()))
        && let Some(pname) = parent.file_name().and_then(|s| s.to_str())
    {
        return pname.to_string();
    }
    raw_title.to_string()
}

fn is_skippable_subdir(name_low: &str) -> bool {
    name_low.starts_with('.')
        || name_low.ends_with("_data")
        || name_low.starts_with("kotodama")
        || matches!(
            name_low,
            "bepinex"
                | "monobleedingedge"
                | "swiftshader"
                | "locales"
                | "renpy"
                | "lib"
                | "www"
                | "game"
                | "data"
                | "engine"
                | "content"
                | "movies"
                | "audio"
                | "bgm"
                | "bgs"
                | "me"
                | "se"
                | "img"
                | "pictures"
                | "fonts"
                | "plugins"
                | "save"
                | "saves"
                | "screenshots"
                | "logs"
                | "cache"
                | "artworks"
                | "mods"
                | "update"
                | "__pycache__"
                | "node_modules"
                | "src"
                | "target"
                | "d3d12"
                | "x64"
                | "x86"
                | "cs"
                | "de"
                | "es"
                | "fr"
                | "it"
                | "ja"
                | "ko"
                | "pl"
                | "pt-br"
                | "ru"
                | "tr"
                | "zh-hans"
                | "zh-hant"
                | "ffw_editor"
                | "russificatordata"
        )
}

fn is_desktop_or_user_root(folder: &Path) -> bool {
    let name = folder
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "desktop" | "рабочий стол" | "downloads" | "загрузки" | "documents" | "документы"
    )
}

fn is_utility_folder(name_low: &str) -> bool {
    name_low.starts_with("kotodama")
        || name_low.starts_with("russificator")
        || name_low.contains("dlss")
        || name_low.contains("resaver")
        || name_low.contains("mod")
        || matches!(
            name_low,
            "opt client" | "scskiller" | "neuralscreen" | "ffwe" | "ls addon" | "mm"
        )
}

fn run_reg_query(args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("reg");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn parse_reg_value(stdout: &str, key_name: &str) -> Option<String> {
    let pat = format!(r"(?im)^\s*{}\s+REG_[A-Z_]+\s+(.+?)\s*$", regex::escape(key_name));
    let re = Regex::new(&pat).ok()?;
    re.captures(stdout)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_string())
}

pub fn discover_steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    fn add_root(roots: &mut Vec<PathBuf>, seen: &mut HashSet<String>, p: PathBuf) {
        if p.is_dir() && seen.insert(norm_key(&p.display().to_string())) {
            roots.push(p);
        }
    }

    if let Some(out) = run_reg_query(&["query", r"HKCU\Software\Valve\Steam", "/v", "SteamPath"])
        && let Some(val) = parse_reg_value(&out, "SteamPath")
    {
        add_root(&mut roots, &mut seen, PathBuf::from(val.replace('/', "\\")));
    }
    if let Some(out) = run_reg_query(&["query", r"HKLM\SOFTWARE\WOW6432Node\Valve\Steam", "/v", "InstallPath"])
        && let Some(val) = parse_reg_value(&out, "InstallPath")
    {
        add_root(&mut roots, &mut seen, PathBuf::from(val));
    }
    for cand in [
        r"C:\Program Files (x86)\Steam",
        r"C:\Program Files\Steam",
        r"D:\Steam",
        r"E:\Steam",
        r"D:\SteamLibrary",
        r"E:\SteamLibrary",
    ] {
        add_root(&mut roots, &mut seen, PathBuf::from(cand));
    }

    // Also parse steamapps\libraryfolders.vdf from discovered Steam roots
    let mut extra = Vec::new();
    let vdf_re = Regex::new(r#"(?im)^\s*"path"\s+"([^"]+)""#).expect("vdf path regex");
    for root in &roots {
        let vdf = root.join("steamapps").join("libraryfolders.vdf");
        if let Ok(raw) = fs::read_to_string(&vdf) {
            for cap in vdf_re.captures_iter(&raw) {
                let p = cap[1].replace("\\\\", "\\");
                extra.push(PathBuf::from(p));
            }
        }
    }
    for p in extra {
        add_root(&mut roots, &mut seen, p);
    }
    roots
}

pub fn parse_vdf_kv_fields(raw: &str) -> HashMap<String, String> {
    let kv_re = Regex::new(r#"(?m)^\s*"([^"]+)"\s+"([^"]*)"\s*$"#).expect("acf kv regex");
    let mut out = HashMap::new();
    for cap in kv_re.captures_iter(raw) {
        out.insert(cap[1].to_ascii_lowercase(), cap[2].replace("\\\\", "\\"));
    }
    out
}

fn discover_steam_games() -> Vec<(String, String, Option<String>, Option<String>)> {
    let mut out = Vec::new();
    for root in discover_steam_roots() {
        let steamapps = root.join("steamapps");
        let Ok(entries) = fs::read_dir(&steamapps) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            let Some(fname) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !(fname.starts_with("appmanifest_") && fname.ends_with(".acf")) {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&p) else {
                continue;
            };
            let fields = parse_vdf_kv_fields(&raw);
            let appid = fields.get("appid").cloned().unwrap_or_default();
            let name = fields.get("name").cloned().unwrap_or_default();
            let installdir = fields.get("installdir").cloned().unwrap_or_default();
            if appid.is_empty() || installdir.is_empty() {
                continue;
            }
            let low_name = name.to_ascii_lowercase();
            if appid == "228980"
                || low_name.contains("steamworks common")
                || low_name.starts_with("proton ")
                || low_name.contains("steam linux runtime")
            {
                continue;
            }
            let game_dir = steamapps.join("common").join(&installdir);
            if game_dir.is_dir() {
                out.push((
                    game_dir.display().to_string(),
                    "steam".to_string(),
                    if name.is_empty() { None } else { Some(name) },
                    Some(appid),
                ));
            }
        }
    }
    out
}

fn discover_epic_games() -> Vec<(String, String, Option<String>, Option<String>)> {
    let mut out = Vec::new();
    let dir = Path::new(r"C:\ProgramData\Epic\EpicGamesLauncher\Data\Manifests");
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("item") {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&p)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            && let Some(loc) = val.get("InstallLocation").and_then(|v| v.as_str())
        {
            let lp = Path::new(loc);
            if lp.is_dir() {
                let name = val
                    .get("DisplayName")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                out.push((loc.to_string(), "epic".to_string(), name, None));
            }
        }
    }
    out
}

fn discover_gog_and_registry_games() -> Vec<(String, String, Option<String>, Option<String>)> {
    let mut out = Vec::new();

    for key in [
        r"HKLM\SOFTWARE\WOW6432Node\GOG.com\Games",
        r"HKLM\SOFTWARE\GOG.com\Games",
    ] {
        if let Some(raw) = run_reg_query(&["query", key, "/s"]) {
            for block in raw.split("\r\n\r\n").chain(raw.split("\n\n")) {
                if let Some(path) = parse_reg_value(block, "path")
                    && Path::new(&path).is_dir()
                {
                    let title = parse_reg_value(block, "gameName");
                    out.push((path, "gog".to_string(), title, None));
                }
            }
        }
    }

    for key in [
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall",
        r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    ] {
        if let Some(raw) = run_reg_query(&["query", key, "/s", "/v", "InstallLocation"]) {
            for block in raw.split("HKEY_") {
                if let Some(loc) = parse_reg_value(block, "InstallLocation") {
                    let loc_trimmed = loc.trim().trim_matches('"');
                    let lp = Path::new(loc_trimmed);
                    if !lp.is_dir() {
                        continue;
                    }
                    let low = loc_trimmed.to_ascii_lowercase();
                    if low.contains("\\windows\\")
                        || low.contains("\\common files\\")
                        || low.contains("kotodama")
                        || low.contains("russificator")
                        || low.contains("nvidia")
                        || low.contains("microsoft")
                    {
                        continue;
                    }
                    if detect_game(lp).ok || detect_extra_engine(lp).is_some() {
                        out.push((loc_trimmed.to_string(), "registry".to_string(), None, None));
                    }
                }
            }
        }
    }

    out
}

pub struct LibraryScanner;

impl LibraryScanner {
    pub fn find_steam_cover_data_url(appid: &str) -> Option<String> {
        let clean = appid.trim();
        if clean.is_empty() || !clean.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        for root in discover_steam_roots() {
            let cache = root.join("appcache").join("librarycache");
            if !cache.is_dir() {
                continue;
            }
            let candidates = [
                cache.join(clean).join("library_600x900.jpg"),
                cache.join(clean).join("header_russian.jpg"),
                cache.join(clean).join("header.jpg"),
                cache.join(format!("{clean}_library_600x900.jpg")),
                cache.join(format!("{clean}_header.jpg")),
                cache.join(format!("{clean}.jpg")),
            ];
            for c in candidates {
                if c.is_file()
                    && let Some(url) = file_to_data_url(&c)
                {
                    return Some(url);
                }
            }
        }
        None
    }

    pub fn inspect_folder(path: &Path, allow_overlay: bool) -> Option<InspectedFolder> {
        if !path.is_dir() {
            return None;
        }
        let det = detect_game(path);
        if det.ok && det.engine_id != EngineKind::Unknown {
            let clean_title = clean_display_title(&det.title, Path::new(&det.path), None);
            return Some(InspectedFolder {
                title: clean_title.clone(),
                name: clean_title,
                path: det.path,
                engine: det.engine_short,
                engine_title: det.engine,
                supported: true,
                russified: det.russified,
                can_export: det.can_export,
            });
        }
        let folder_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Игра")
            .to_string();
        if let Some((eng, eng_title)) = detect_extra_engine(path) {
            let clean_title = clean_display_title(&folder_name, path, None);
            return Some(InspectedFolder {
                title: clean_title.clone(),
                name: clean_title,
                path: path.display().to_string(),
                engine: eng.to_string(),
                engine_title: eng_title.to_string(),
                supported: false,
                russified: false,
                can_export: false,
            });
        }
        if allow_overlay && has_game_exe(path) {
            let clean_title = clean_display_title(&folder_name, path, None);
            return Some(InspectedFolder {
                title: clean_title.clone(),
                name: clean_title,
                path: path.display().to_string(),
                engine: String::new(),
                engine_title: "Живой перевод".to_string(),
                supported: false,
                russified: false,
                can_export: false,
            });
        }
        None
    }

    pub fn scan(settings: &Settings) -> Vec<LibraryGame> {
        Self::scan_with_projects(settings, None)
    }

    pub fn scan_with_projects(settings: &Settings, projects_dir: Option<&Path>) -> Vec<LibraryGame> {
        let mut index_by_path: HashMap<String, usize> = HashMap::new();
        let mut games: Vec<LibraryGame> = Vec::new();
        let hidden_set: HashSet<String> = settings
            .library_hidden
            .iter()
            .map(|p| norm_key(p))
            .collect();
        let covers_map: HashMap<String, String> = settings
            .library_covers
            .iter()
            .map(|(k, v)| (norm_key(k), v.clone()))
            .collect();

        let mut project_stats: HashMap<String, (usize, usize)> = HashMap::new();
        if let Some(pdir) = projects_dir {
            for (proj_path, gdir, _name, _eng, cnt) in TranslationProject::list_projects(pdir) {
                let tr_cnt = TranslationProject::load(&proj_path)
                    .map(|pr| pr.entries.iter().filter(|e| !e.translation.trim().is_empty()).count())
                    .unwrap_or(0);
                project_stats.insert(norm_key(&gdir), (cnt, tr_cnt));
            }
        }

        let mut push_or_merge =
            |cand: &Path,
             source: &str,
             title_override: Option<String>,
             appid_opt: Option<String>,
             allow_overlay: bool,
             stop_parent: Option<&Path>| {
                let Some(insp) = Self::inspect_folder(cand, allow_overlay) else {
                    return;
                };
                let key = norm_key(&insp.path);
                let resolved_title = title_override
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| clean_display_title(&insp.title, Path::new(&insp.path), stop_parent));
                if let Some(&existing_idx) = index_by_path.get(&key) {
                    let g = &mut games[existing_idx];
                    if !g.sources.contains(&source.to_string()) {
                        g.sources.push(source.to_string());
                    }
                    if matches!(source, "steam" | "gog" | "epic") {
                        g.title = resolved_title.clone();
                        g.name = resolved_title;
                    }
                    if g.appid.is_none() && appid_opt.is_some() {
                        g.appid = appid_opt.clone();
                        if !g.cover_custom && g.cover.is_none()
                            && let Some(ref aid) = g.appid
                        {
                            g.cover = Self::find_steam_cover_data_url(aid)
                                .or_else(|| Some(format!("https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/{aid}/header.jpg")));
                        }
                    }
                    return;
                }

                let hidden = hidden_set.contains(&key);
                let custom_path = covers_map.get(&key);
                let custom_cover = custom_path.and_then(|p| file_to_data_url(Path::new(p)));
                let cover_custom = custom_cover.is_some();
                let cover = custom_cover.or_else(|| {
                    appid_opt.as_ref().and_then(|aid| {
                        Self::find_steam_cover_data_url(aid).or_else(|| {
                            Some(format!(
                                "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/{aid}/header.jpg"
                            ))
                        })
                    })
                });
                let (total, translated) = match project_stats.get(&key) {
                    Some(&(t, tr)) => (Some(t), Some(tr)),
                    None => (None, None),
                };
                let idx = games.len();
                index_by_path.insert(key, idx);
                games.push(LibraryGame {
                    title: resolved_title.clone(),
                    name: resolved_title,
                    path: insp.path,
                    engine: insp.engine,
                    engine_title: insp.engine_title,
                    supported: insp.supported,
                    russified: insp.russified,
                    hidden,
                    can_export: insp.can_export,
                    sources: vec![source.to_string()],
                    appid: appid_opt,
                    cover,
                    cover_custom,
                    total,
                    translated,
                });
            };

        // 1. Steam, Epic, GOG, Windows Uninstall Registry
        for (p, src, title, appid) in discover_steam_games()
            .into_iter()
            .chain(discover_epic_games())
            .chain(discover_gog_and_registry_games())
        {
            push_or_merge(Path::new(&p), &src, title, appid, src != "registry", None);
        }

        // 2. Explicitly added manual folders
        for p in &settings.library_manual {
            push_or_merge(Path::new(p), "manual", None, None, true, None);
        }

        // 3. Configured user library folders (recursively up to depth 3)
        fn walk_library_dir<F>(
            dir: &Path,
            depth: usize,
            is_user_root: bool,
            lib_root: &Path,
            push_fn: &mut F,
        ) -> bool
        where
            F: FnMut(&Path, &str, Option<String>, Option<String>, bool, Option<&Path>),
        {
            let Ok(entries) = fs::read_dir(dir) else {
                return false;
            };
            let mut found_here_or_below = false;
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                let low = fname.to_ascii_lowercase();
                if is_skippable_subdir(&low) || (is_user_root && is_utility_folder(&low)) {
                    continue;
                }
                if let Some(insp) = LibraryScanner::inspect_folder(&p, false) {
                    let is_wrapper = matches!(insp.engine.as_str(), "godot" | "unreal")
                        && !has_game_exe(&p)
                        && !p.join("Engine").is_dir()
                        && fs::read_dir(&p)
                            .ok()
                            .into_iter()
                            .flatten()
                            .flatten()
                            .any(|ch| {
                                let cp = ch.path();
                                cp.is_dir() && LibraryScanner::inspect_folder(&cp, false).is_some()
                            });
                    if is_wrapper
                        && depth < 3
                        && walk_library_dir(&p, depth + 1, false, lib_root, push_fn)
                    {
                        found_here_or_below = true;
                        continue;
                    }
                    push_fn(&p, "folder", None, None, false, Some(lib_root));
                    found_here_or_below = true;
                    continue;
                }
                let mut child_found = false;
                if depth < 3 {
                    child_found = walk_library_dir(&p, depth + 1, false, lib_root, push_fn);
                }
                if !child_found && !is_user_root && has_game_exe(&p) {
                    push_fn(&p, "folder", None, None, true, Some(lib_root));
                    found_here_or_below = true;
                } else if child_found {
                    found_here_or_below = true;
                }
            }
            found_here_or_below
        }

        for folder in &settings.library_folders {
            let fp = Path::new(folder);
            if fp.is_dir() {
                let user_root = is_desktop_or_user_root(fp);
                walk_library_dir(fp, 1, user_root, fp, &mut push_or_merge);
            }
        }

        games.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
        games
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanner_finds_nested_extra_engines_and_cleans_win_title() {
        let root = std::env::temp_dir().join("kotodama_lib_scan_test");
        let _ = fs::remove_dir_all(&root);
        // Depth 2 Unity inside .../SiNiSistar/win -> title should become "SiNiSistar"
        let win_dir = root.join("SiNiSistar").join("win");
        fs::create_dir_all(&win_dir).unwrap();
        fs::write(win_dir.join("UnityPlayer.dll"), b"unity").unwrap();
        // Depth 2 Godot inside .../LastIndulgence_wrap/LastIndulgence - Alpha
        let godot_dir = root.join("LastIndulgence_wrap").join("LastIndulgence - Alpha");
        fs::create_dir_all(&godot_dir).unwrap();
        fs::write(godot_dir.join("Game.pck"), b"GDPC").unwrap();
        // Level 1 GameMaker (data.win) -> overlay supported
        let gm_dir = root.join("ProjGut");
        fs::create_dir_all(&gm_dir).unwrap();
        fs::write(gm_dir.join("data.win"), b"FORM").unwrap();

        let mut st = Settings::default();
        st.library_folders = vec![root.display().to_string()];
        // Keep test fast and isolated without pulling host Steam? scan covers our temp folder too:
        let found = LibraryScanner::scan(&st);
        let s_game = found.iter().find(|g| norm_key(&g.path) == norm_key(&win_dir.display().to_string()));
        assert_eq!(s_game.map(|g| g.title.as_str()), Some("SiNiSistar"));
        assert!(found.iter().any(|g| norm_key(&g.path) == norm_key(&godot_dir.display().to_string()) && g.engine == "godot"));
        assert!(found.iter().any(|g| norm_key(&g.path) == norm_key(&gm_dir.display().to_string()) && g.engine == "gamemaker"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn acf_parser_reads_steam_fields() {
        let sample = "\"AppState\"\n{\n\t\"appid\"\t\t\"3755860\"\n\t\"name\"\t\t\"BLACK SOULS\"\n\t\"installdir\"\t\t\"BLACK SOULS\"\n}\n";
        let fields = parse_vdf_kv_fields(sample);
        assert_eq!(fields.get("appid").map(String::as_str), Some("3755860"));
        assert_eq!(fields.get("name").map(String::as_str), Some("BLACK SOULS"));
        assert_eq!(fields.get("installdir").map(String::as_str), Some("BLACK SOULS"));
    }
}
