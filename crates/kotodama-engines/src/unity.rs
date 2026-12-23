use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use anyhow::{bail, Result};
use serde_json::{json, Value};
use walkdir::WalkDir;
use zip::ZipArchive;

use crate::types::{is_meaningful_text, ExtractedEntry, InjectionOutcome};

/// Names of Unity UI/game-object assets are often generic (`Accept Button`,
/// `Gallery Images Viewport`, ...). They are not visible text and translating
/// them only pollutes the project and the XUnity table.
fn looks_like_unity_asset_name(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return true;
    }
    let low = t.to_lowercase();
    if low.contains(", assembly-csharp")
        || low.contains(", unityengine")
        || low.contains("unity logo")
        || low.contains(" sdf")
        || low.starts_with("sdf")
        || low.contains("textmeshpro")
    {
        return true;
    }
    // Strip instance suffixes: `(TMP)`, `(11)`, `(1)`, `(TMP) (1)`.
    let mut base = t;
    let mut had_suffix = false;
    loop {
        let Some(open) = base.rfind('(') else { break };
        let Some(close) = base.rfind(')') else { break };
        if close != base.len() - 1 || open > close {
            break;
        }
        let inside = base[open + 1..close].trim();
        let suffix = inside.chars().all(|c| c.is_ascii_digit())
            || matches!(inside.to_ascii_lowercase().as_str(), "tmp" | "tmp_text" | "text" | "tmpro" | "textmeshpro");
        if !suffix {
            break;
        }
        had_suffix = true;
        base = base[..open].trim_end();
    }
    let words: Vec<&str> = base.split_whitespace().collect();
    if words.len() >= 2 || had_suffix {
        let last = words.last().unwrap().trim_end_matches(':').to_lowercase();
        if matches!(
            last.as_str(),
            "button" | "buttons" | "screen" | "header" | "description" | "slider" | "toggle"
                | "dropdown" | "label" | "panel" | "image" | "icon" | "text" | "viewport"
                | "container" | "list" | "area" | "bar" | "field" | "group" | "manager"
                | "controller" | "camera" | "canvas" | "light" | "sound" | "prefab" | "sprite"
                | "atlas" | "material" | "shader" | "object" | "target" | "holder" | "root"
                | "content" | "background" | "overlay" | "mask" | "layout" | "options" | "actions"
                | "sets" | "set" | "preventer" | "extender"
        ) {
            return true;
        }
    }
    if low.starts_with("scrollbar ")
        || low.starts_with("global light ")
        || low.starts_with("divider ")
        || low.starts_with("screen 1")
        || low.starts_with("screen 2")
    {
        return true;
    }
    false
}

/// Developer/log text from C# string literals is not shown to the player.
fn looks_like_unity_log_string(s: &str) -> bool {
    let t = s.trim();
    let low = t.to_ascii_lowercase();
    t.starts_with("DEBUG ")
        || low.starts_with("debug ")
        || low.starts_with("error:")
        || low.starts_with("error ")
        || low.starts_with("warning:")
        || low.contains("exception message")
        || low.contains("stacktrace")
        || low.contains("stack trace")
        || low.contains("pressed and should not be available")
        || low.contains("is being called")
        || low.contains(" is being ")
        || low.contains("called.")
        || t.contains("()")
        || low.contains(" is true")
        || low.contains(" is false")
        || low.contains("downcast")
        || low.contains("not found")
        || low.contains("not specified")
        || low.contains("is null")
        || t.starts_with("Oops!")
        || low.contains(" has failed.")
        || low.contains(" is null.")
        || low.contains(" assembly-csharp")
        || low.contains(", assembly-csharp")
}

fn read_u16(data: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(off..off + 2)?.try_into().ok()?))
}

fn read_u32(data: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?))
}

fn read_compressed_uint(data: &[u8], pos: usize) -> Option<(usize, usize)> {
    let b0 = *data.get(pos)? as usize;
    if b0 & 0x80 == 0 {
        return Some((b0, pos + 1));
    }
    if b0 & 0xC0 == 0x80 {
        let b1 = *data.get(pos + 1)? as usize;
        return Some((((b0 & 0x3F) << 8) | b1, pos + 2));
    }
    if b0 & 0xE0 == 0xC0 {
        let b1 = *data.get(pos + 1)? as usize;
        let b2 = *data.get(pos + 2)? as usize;
        let b3 = *data.get(pos + 3)? as usize;
        return Some((((b0 & 0x1F) << 24) | (b1 << 16) | (b2 << 8) | b3, pos + 4));
    }
    None
}

/// Decode the .NET metadata `#US` (user string) heap. C# string literals are
/// stored there as UTF-16LE with a compressed length prefix and a terminal byte.
fn read_dotnet_us_heap(heap: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut pos = 1usize; // the heap starts with an empty string
    while pos < heap.len() {
        let Some((len, next)) = read_compressed_uint(heap, pos) else {
            break;
        };
        if len == 0 || next + len > heap.len() {
            pos = next.max(pos + 1);
            continue;
        }
        if len & 1 == 1 && len >= 3 {
            let bytes = &heap[next..next + len - 1];
            let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            if let Ok(s) = String::from_utf16(&units)
                && !s.is_empty()
            {
                out.push(s);
            }
        }
        pos = next + len;
    }
    out
}

/// Parse a managed .NET PE assembly and return its C# string literals.
pub fn extract_dotnet_user_strings(data: &[u8]) -> Vec<String> {
    let mut result = Vec::new();
    if data.len() < 64 || &data[..2] != b"MZ" {
        return result;
    }
    let Some(pe) = read_u32(data, 0x3c).map(|v| v as usize) else { return result };
    if data.get(pe..pe + 4) != Some(b"PE\0\0") {
        return result;
    }
    let Some(nsec) = read_u16(data, pe + 6).map(|v| v as usize) else { return result };
    let Some(optsz) = read_u16(data, pe + 20).map(|v| v as usize) else { return result };
    let opt = pe + 24;
    let Some(magic) = read_u16(data, opt) else { return result };
    let dd = opt + match magic {
        0x10b => 96,
        0x20b => 112,
        _ => return result,
    };
    let Some(cli_rva) = read_u32(data, dd + 14 * 8) else { return result };
    let Some(cli_size) = read_u32(data, dd + 14 * 8 + 4) else { return result };
    if cli_rva == 0 || cli_size == 0 {
        return result;
    }
    let secs_start = opt + optsz;
    let mut sections: Vec<(u32, u32, u32, u32)> = Vec::with_capacity(nsec);
    for i in 0..nsec {
        let s = secs_start + i * 40;
        let Some(vsize) = read_u32(data, s + 8) else { return result };
        let Some(vaddr) = read_u32(data, s + 12) else { return result };
        let Some(rawsize) = read_u32(data, s + 16) else { return result };
        let Some(rawptr) = read_u32(data, s + 20) else { return result };
        sections.push((vaddr, vsize.max(rawsize), rawptr, rawsize));
    }
    let rva_to_off = |rva: usize| -> Option<usize> {
        sections.iter().find_map(|&(va, vs, rp, _rs)| {
            let va = va as usize;
            let vs = vs as usize;
            if rva >= va && rva < va + vs {
                Some(rp as usize + rva - va)
            } else {
                None
            }
        })
    };
    let Some(cli) = rva_to_off(cli_rva as usize) else { return result };
    let Some(md_rva) = read_u32(data, cli + 8) else { return result };
    let Some(md) = rva_to_off(md_rva as usize) else { return result };
    if data.get(md..md + 4) != Some(b"BSJB") {
        return result;
    }
    let Some(vlen) = read_u32(data, md + 12).map(|v| v as usize) else { return result };
    let mut p = md + 16 + vlen;
    let Some(streams) = read_u16(data, p + 2).map(|v| v as usize) else { return result };
    p += 4;
    let mut us_heap: Option<(usize, usize)> = None;
    for _ in 0..streams {
        let Some(off) = read_u32(data, p).map(|v| v as usize) else { return result };
        let Some(size) = read_u32(data, p + 4).map(|v| v as usize) else { return result };
        p += 8;
        let Some(nul) = data.get(p..).and_then(|s| s.iter().position(|&b| b == 0)) else { return result };
        let name = &data[p..p + nul];
        p = md + ((p + nul + 1 - md + 3) & !3);
        if name == b"#US" {
            us_heap = Some((md + off, size));
        }
    }
    if let Some((off, size)) = us_heap
        && off + size <= data.len()
    {
        result = read_dotnet_us_heap(&data[off..off + size]);
    }
    result
}

fn is_framework_assembly(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    [
        "system", "unity", "mono", "mscorlib", "netstandard", "microsoft", "newtonsoft",
        "purchasing", "bepinex", "0harmony", "exini", "xunity", "i18n", "accessibility",
        "presentation", "windowsbase",
    ]
    .iter()
    .any(|p| low.starts_with(p))
}

/// Locate Unity `*_Data` folder next to executable.
pub fn find_unity_data_dir(game_dir: &Path) -> Option<std::path::PathBuf> {
    fs::read_dir(game_dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir() && p.file_name().unwrap_or_default().to_string_lossy().ends_with("_Data"))
}

pub fn is_il2cpp(game_dir: &Path) -> bool {
    game_dir.join("GameAssembly.dll").is_file()
}

/// Read UnityFS bundle signature and decode LZ4 compressed blocks if present.
pub fn scan_unity_fs_strings(bundle_path: &Path, seen: &mut HashSet<String>, out: &mut Vec<ExtractedEntry>) -> Result<()> {
    let mut f = File::open(bundle_path)?;
    let max_read = 24 * 1024 * 1024;
    let mut raw = Vec::new();
    let _ = f.by_ref().take(max_read).read_to_end(&mut raw);
    if raw.len() < 32 || !raw.starts_with(b"UnityFS\0") {
        return Ok(());
    }

    let scene = bundle_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();

    // Parse UnityFS header (version >= 6)
    let mut pos = 8usize;
    if pos + 4 <= raw.len() {
        pos += 4; // format_version (BE)
        for _ in 0..2 {
            while pos < raw.len() && raw[pos] != 0 {
                pos += 1;
            }
            pos += 1; // skip NUL
        }
        if pos + 20 <= raw.len() {
            let _bundle_sz = u64::from_be_bytes(raw[pos..pos + 8].try_into().unwrap_or([0; 8]));
            let comp_info_sz = u32::from_be_bytes(raw[pos + 8..pos + 12].try_into().unwrap_or([0; 4])) as usize;
            let uncomp_info_sz = u32::from_be_bytes(raw[pos + 12..pos + 16].try_into().unwrap_or([0; 4])) as usize;
            let flags = u32::from_be_bytes(raw[pos + 16..pos + 20].try_into().unwrap_or([0; 4]));
            let info_start = pos + 20;
            let comp_kind = flags & 0x3f;
            if matches!(comp_kind, 2 | 3)
                && (flags & 0x80) == 0
                && info_start + comp_info_sz <= raw.len()
                && uncomp_info_sz <= 16 * 1024 * 1024
            {
                if let Ok(decompressed_info) =
                    lz4_flex::block::decompress(&raw[info_start..info_start + comp_info_sz], uncomp_info_sz)
                {
                    collect_len_prefixed_unity_strings(&decompressed_info, &scene, seen, out);
                }
            }
        }
    }

    collect_len_prefixed_unity_strings(&raw, &scene, seen, out);
    Ok(())
}

/// Unity SerializedFile / level* / TextAsset strings are stored as 4-byte LE length-prefixed UTF-8 padded to 4 bytes.
fn collect_len_prefixed_unity_strings(
    raw: &[u8],
    scene: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<ExtractedEntry>,
) {
    let mut i = 0usize;
    while i + 8 < raw.len() {
        let len = u32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]) as usize;
        if (4..=1024).contains(&len) && i + 4 + len <= raw.len() {
            let slice = &raw[i + 4..i + 4 + len];
            if let Ok(s) = std::str::from_utf8(slice)
                && s.chars().all(|c| !c.is_control() || c == '\n' || c == '\t')
                && s.contains(' ')
                && is_meaningful_text(s)
                && !looks_like_unity_asset_name(s)
                && !looks_like_unity_log_string(s)
                && seen.insert(s.to_string())
            {
                let idx = out.len();
                out.push(ExtractedEntry {
                    id: format!("unity:{scene}:{idx}"),
                    source: s.to_string(),
                    speaker: None,
                    kind: if s.len() > 28 { "dialogue".into() } else { "ui".into() },
                    scene: scene.into(),
                });
                let aligned = (len + 3) & !3;
                i += 4 + aligned;
                continue;
            }
        }
        i += 4;
    }
}

pub fn extract_unity(game_dir: &Path) -> Result<Vec<ExtractedEntry>> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();

    // 1. Existing XUnity.AutoTranslator translation files (`BepInEx/Translation/{en,ru}/Text/*.txt`)
    let tl_root = game_dir.join("BepInEx").join("Translation");
    if tl_root.is_dir() {
        for entry in WalkDir::new(&tl_root).into_iter().flatten() {
            let p = entry.path();
            let fname = p.file_name().unwrap_or_default().to_string_lossy();
            if p.is_file()
                && p.extension().and_then(|e| e.to_str()) == Some("txt")
                && fname != "Kotodama.txt"
                && let Ok(content) = fs::read_to_string(p)
            {
                let scene = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                for line in content.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
                        continue;
                    }
                    if let Some((raw_src, _dst)) = trimmed.split_once('=') {
                        let src = raw_src.replace("\\n", "\n").replace("\\=", "=");
                        if is_meaningful_text(&src)
                            && seen.insert(src.clone())
                        {
                            let idx = entries.len();
                            entries.push(ExtractedEntry {
                                id: format!("xunity:{idx}"),
                                source: src,
                                speaker: None,
                                kind: "dialogue".into(),
                                scene: scene.clone(),
                            });
                        }
                    }
                }
            }
        }
    }

    // 2. Unity asset files inside *_Data/ (`resources.assets`, `sharedassets*.assets`, `level*`, `*.bundle`)
    if let Some(data_dir) = find_unity_data_dir(game_dir) {
        // 2a. Managed assemblies: C# string literals (dialogue templates use `{0}`).
        let managed = data_dir.join("Managed");
        if managed.is_dir() {
            for entry in WalkDir::new(&managed).max_depth(1).into_iter().flatten() {
                let p = entry.path();
                if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("dll") {
                    continue;
                }
                let fname = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                if is_framework_assembly(&fname) {
                    continue;
                }
                let Ok(data) = fs::read(p) else { continue };
                for s in extract_dotnet_user_strings(&data) {
                    if !is_meaningful_text(&s)
                        || looks_like_unity_asset_name(&s)
                        || looks_like_unity_log_string(&s)
                        || s.contains(" = ")
                        || !seen.insert(s.clone())
                    {
                        continue;
                    }
                    let idx = entries.len();
                    entries.push(ExtractedEntry {
                        id: format!("dotnet:{fname}:{idx}"),
                        source: s.clone(),
                        speaker: None,
                        kind: if s.len() > 40 || s.contains('\n') { "dialogue".into() } else { "ui".into() },
                        scene: fname.clone(),
                    });
                }
            }
        }

        // 2b. Unity asset files (`resources.assets`, `sharedassets*.assets`, `level*`, `*.bundle`)
        for entry in WalkDir::new(&data_dir).max_depth(3).into_iter().flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            if name.ends_with(".assets") || name.starts_with("level") || name.ends_with(".bundle") {
                if name.ends_with(".bundle") {
                    let _ = scan_unity_fs_strings(p, &mut seen, &mut entries);
                } else if let Ok(raw) = File::open(p).and_then(|f| {
                    let mut buf = Vec::new();
                    f.take(24 * 1024 * 1024).read_to_end(&mut buf)?;
                    Ok(buf)
                }) {
                    collect_len_prefixed_unity_strings(&raw, &name, &mut seen, &mut entries);
                }
            }
        }
    }

    Ok(entries)
}

fn unpack_zip_to(
    zip_path: &Path,
    dst_dir: &Path,
    added: &mut Vec<String>,
    modified: &mut Vec<String>,
    game_dir: &Path,
    backup_root: Option<&Path>,
) -> Result<()> {
    let file = File::open(zip_path)?;
    let mut arch = ZipArchive::new(file)?;
    for i in 0..arch.len() {
        let mut entry = arch.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else { continue };
        let out_path = dst_dir.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
        } else {
            let existed = out_path.is_file();
            if existed {
                journal_modified_file(backup_root, game_dir, &out_path)?;
            } else {
                journal_added_file(backup_root, game_dir, &out_path)?;
            }
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out_f = File::create(&out_path)?;
            std::io::copy(&mut entry, &mut out_f)?;
            if existed {
                modified.push(out_path.display().to_string());
            } else if let Ok(r) = out_path.strip_prefix(game_dir) {
                added.push(r.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    Ok(())
}

fn placeholder_spans(s: &str) -> Option<Vec<(usize, usize, usize)>> {
    let bytes = s.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                let Some(rel) = bytes[i + 1..].iter().position(|&b| b == b'}') else {
                    return None;
                };
                let end = i + 1 + rel;
                let inner = &s[i + 1..end];
                if inner.is_empty() || !inner.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                spans.push((i, end + 1, inner.parse::<usize>().ok()?));
                i = end + 1;
            }
            b'}' => return None,
            _ => i += 1,
        }
    }
    Some(spans)
}

fn escape_xunity_regex_literal(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        match ch {
            '\n' => out.push_str("\\x0A"),
            '\r' => out.push_str("\\x0D"),
            '\t' => out.push_str("\\x09"),
            '"' => out.push_str("\\x22"),
            '=' => out.push_str("\\x3D"),
            '\\' | '.' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

fn escape_xunity_key(s: &str) -> String {
    s.replace('\r', "")
        .replace('\n', "\\n")
        .replace('=', "\\=")
}

fn escape_xunity_replacement(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        match ch {
            '\r' => {}
            '\n' => out.push_str("\\n"),
            '$' => out.push_str("$$"),
            other => out.push(other),
        }
    }
    out
}

/// XUnity only sees the already formatted text (`string.Format`), so a plain
/// template line containing `{0}` would never match. Generate an `r:"..."=...`
/// regex translation that captures every `{N}` and substitutes the translated
/// placeholders with `${gN}`.
fn placeholder_regex_line(src: &str, dst: &str) -> Option<(String, String)> {
    let src_spans = placeholder_spans(src)?;
    if src_spans.is_empty() {
        return None;
    }
    let dst_spans = placeholder_spans(dst)?;
    let src_ids: HashSet<usize> = src_spans.iter().map(|x| x.2).collect();
    let dst_ids: HashSet<usize> = dst_spans.iter().map(|x| x.2).collect();
    if !src_ids.is_subset(&dst_ids) {
        return None;
    }

    let mut pattern = String::from("^");
    let mut replacements: HashMap<usize, String> = HashMap::new();
    let mut prev = 0usize;
    let mut group_no = 0usize;
    for &(start, end, n) in &src_spans {
        pattern.push_str(&escape_xunity_regex_literal(&src[prev..start]));
        let name = format!("g{group_no}");
        group_no += 1;
        pattern.push_str(&format!("(?<{name}>[\\s\\S]*?)"));
        replacements.entry(n).or_insert(name);
        prev = end;
    }
    pattern.push_str(&escape_xunity_regex_literal(&src[prev..]));
    pattern.push('$');

    let mut repl = String::new();
    prev = 0;
    for &(start, end, n) in &dst_spans {
        repl.push_str(&escape_xunity_replacement(&dst[prev..start]));
        let name = replacements.get(&n)?;
        repl.push_str(&format!("${{{name}}}"));
        prev = end;
    }
    repl.push_str(&escape_xunity_replacement(&dst[prev..]));
    Some((pattern, repl))
}

// --- Backup journal -----------------------------------------------------------------
// Engines cannot depend on kotodama-core, so this mirrors the on-disk manifest
// written by BackupManager. Every snapshot and manifest update happens BEFORE
// the corresponding game file is overwritten, so a mid-run error or crash still
// leaves a manifest that restore can use. Unknown manifest fields are preserved.

fn journal_manifest_path(backup_root: &Path) -> std::path::PathBuf {
    backup_root.join("manifest.json")
}

fn load_journal_manifest(backup_root: &Path, game_dir: &Path) -> Result<Value> {
    let mp = journal_manifest_path(backup_root);
    if !mp.is_file() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        return Ok(json!({
            "game_dir": game_dir.display().to_string(),
            "created_at": now,
            "modified_files": [],
            "added_files": [],
        }));
    }
    let raw = fs::read_to_string(&mp)?;
    let mut value: Value = serde_json::from_str(&raw)?;
    let Some(obj) = value.as_object_mut() else {
        bail!("Повреждён манифест бэкапа: {}", mp.display());
    };
    if !obj.contains_key("game_dir") {
        obj.insert("game_dir".into(), json!(game_dir.display().to_string()));
    }
    if !obj.contains_key("created_at") {
        obj.insert("created_at".into(), json!(0));
    }
    for key in ["modified_files", "added_files"] {
        match obj.get_mut(key) {
            Some(Value::Array(_)) => {}
            Some(_) => bail!("Повреждён манифест бэкапа: поле {key} должно быть массивом"),
            None => {
                obj.insert(key.into(), Value::Array(Vec::new()));
            }
        }
    }
    Ok(value)
}

fn save_journal_manifest(backup_root: &Path, manifest: &Value) -> Result<()> {
    fs::create_dir_all(backup_root)?;
    let mp = journal_manifest_path(backup_root);
    let tmp = backup_root.join("manifest.json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(manifest)?)?;
    if let Ok(file) = File::open(&tmp) {
        let _ = file.sync_all();
    }
    fs::rename(&tmp, &mp)?;
    Ok(())
}

fn journal_contains(manifest: &Value, key: &str, rel: &str) -> bool {
    manifest
        .get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().any(|v| v.as_str() == Some(rel)))
        .unwrap_or(false)
}

fn journal_push(manifest: &mut Value, key: &str, rel: &str) {
    if let Some(items) = manifest.get_mut(key).and_then(Value::as_array_mut)
        && !items.iter().any(|v| v.as_str() == Some(rel))
    {
        items.push(json!(rel));
    }
}

fn journal_remove(manifest: &mut Value, key: &str, rel: &str) {
    if let Some(items) = manifest.get_mut(key).and_then(Value::as_array_mut) {
        items.retain(|v| v.as_str() != Some(rel));
    }
}

fn journal_rel_path(game_dir: &Path, target: &Path) -> Result<String> {
    let rel = target
        .strip_prefix(game_dir)
        .map_err(|_| anyhow::anyhow!("Цель вне папки игры: {}", target.display()))?;
    let rel = rel.to_string_lossy().replace('\\', "/");
    if rel.is_empty()
        || Path::new(&rel)
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        bail!("Некорректный путь файла игры: {}", target.display());
    }
    Ok(rel)
}

fn journal_marker_path(root: &Path, rel: &str) -> std::path::PathBuf {
    root.join("completed").join(format!("{rel}.ok"))
}

fn journal_marker_matches(root: &Path, rel: &str, snapshot: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(journal_marker_path(root, rel)) else {
        return false;
    };
    let Ok(expected) = raw.trim().parse::<u64>() else {
        return false;
    };
    fs::metadata(snapshot).map(|m| m.len()).ok() == Some(expected)
}

fn write_journal_marker(root: &Path, rel: &str, snapshot: &Path) -> Result<()> {
    let marker = journal_marker_path(root, rel);
    if let Some(parent) = marker.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = marker.with_extension("ok.tmp");
    fs::write(&tmp, fs::metadata(snapshot)?.len().to_string())?;
    if let Ok(file) = File::open(&tmp) {
        let _ = file.sync_all();
    }
    fs::rename(&tmp, &marker)?;
    Ok(())
}

fn journal_read_chunk(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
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

/// Byte-for-byte comparison of source and staged snapshot before the atomic
/// rename; length alone would miss same-length corrupt/partial copies.
fn journal_files_identical(a: &Path, b: &Path) -> Result<bool> {
    if fs::metadata(a)?.len() != fs::metadata(b)?.len() {
        return Ok(false);
    }
    let mut fa = File::open(a)?;
    let mut fb = File::open(b)?;
    let mut ba = [0u8; 64 * 1024];
    let mut bb = [0u8; 64 * 1024];
    loop {
        let na = journal_read_chunk(&mut fa, &mut ba)?;
        let nb = journal_read_chunk(&mut fb, &mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

fn quarantine_untrusted_snapshot(root: &Path, rel: &str) -> Result<()> {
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
    let _ = fs::remove_file(journal_marker_path(root, rel));
    Ok(())
}

/// Stage the snapshot under backup/tmp (outside the scanned files tree), verify
/// it byte-for-byte, fsync, atomically rename into files/, then write the
/// completion marker. Partial copies are cleaned up on every error path.
fn copy_snapshot_atomic(root: &Path, src: &Path, rel: &str, dst: &Path) -> Result<()> {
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
        if let Ok(file) = File::open(&tmp) {
            let _ = file.sync_all();
        }
        if !journal_files_identical(src, &tmp)? {
            bail!("Резервная копия {rel} не совпадает с исходником; файл не изменён");
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&tmp, dst)?;
        renamed = true;
        write_journal_marker(root, rel, dst)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
        if renamed {
            let _ = fs::remove_file(dst);
            let _ = fs::remove_file(journal_marker_path(root, rel));
        }
    }
    result
}

/// Snapshot a file that already exists and record it in the manifest before it is
/// overwritten. Returns an error if the snapshot or manifest cannot be written.
pub(crate) fn journal_modified_file(
    backup_root: Option<&Path>,
    game_dir: &Path,
    target: &Path,
) -> Result<()> {
    let Some(root) = backup_root else {
        return Ok(());
    };
    if !target.is_file() {
        return Ok(());
    }
    let rel = journal_rel_path(game_dir, target)?;
    let bak = root.join("files").join(&rel);
    let mut manifest = load_journal_manifest(root, game_dir)?;
    let was_added = journal_contains(&manifest, "added_files", &rel);
    let was_modified = journal_contains(&manifest, "modified_files", &rel);
    let had_backup = bak.is_file();
    if was_added && !had_backup {
        // Kotodama created this file: it stays in added_files and is removed on restore.
        return Ok(());
    }
    let marker_valid = had_backup && journal_marker_matches(root, &rel, &bak);
    // Manifest membership is the legacy completion record; new snapshots also
    // need a valid completion marker. A bare file under files/ is not trusted.
    let trusted = was_added || was_modified || marker_valid;
    if had_backup && !trusted {
        quarantine_untrusted_snapshot(root, &rel)?;
    }
    if was_added && had_backup {
        // A snapshot proves this path existed before Kotodama: older manifests
        // may have listed it as added. Promote it to modified so restore keeps
        // the original instead of deleting it.
        journal_remove(&mut manifest, "added_files", &rel);
        if !journal_contains(&manifest, "modified_files", &rel) {
            journal_push(&mut manifest, "modified_files", &rel);
        }
        save_journal_manifest(root, &manifest)?;
        return Ok(());
    }
    if !bak.is_file() {
        copy_snapshot_atomic(root, target, &rel, &bak)?;
    }
    if !journal_contains(&manifest, "modified_files", &rel) {
        journal_push(&mut manifest, "modified_files", &rel);
        save_journal_manifest(root, &manifest)?;
    }
    Ok(())
}

/// Record a brand-new file before Kotodama creates it, so a partial run can
/// still clean it up on restore.
pub(crate) fn journal_added_file(
    backup_root: Option<&Path>,
    game_dir: &Path,
    target: &Path,
) -> Result<()> {
    let Some(root) = backup_root else {
        return Ok(());
    };
    let rel = journal_rel_path(game_dir, target)?;
    let mut manifest = load_journal_manifest(root, game_dir)?;
    if journal_contains(&manifest, "modified_files", &rel)
        || journal_contains(&manifest, "added_files", &rel)
    {
        return Ok(());
    }
    let bak = root.join("files").join(&rel);
    if bak.is_file() {
        if journal_marker_matches(root, &rel, &bak) {
            journal_push(&mut manifest, "modified_files", &rel);
            save_journal_manifest(root, &manifest)?;
            return Ok(());
        }
        // Never classify an unverified orphan snapshot as an original.
        quarantine_untrusted_snapshot(root, &rel)?;
    }
    journal_push(&mut manifest, "added_files", &rel);
    save_journal_manifest(root, &manifest)?;
    Ok(())
}

pub fn inject_unity(
    game_dir: &Path,
    resources_dir: Option<&Path>,
    pairs: &[(String, String)],
    backup_root: Option<&Path>,
) -> Result<InjectionOutcome> {
    let mut files_added = Vec::new();
    let mut files_modified = Vec::new();
    let mut warnings = Vec::new();

    // Auto-install BepInEx + XUnity.AutoTranslator if missing and archives exist in resources/unity/
    if !game_dir.join("BepInEx").is_dir() {
        if let Some(res) = resources_dir {
            let unity_res = res.join("unity");
            let il2cpp = is_il2cpp(game_dir);
            let bep_zip = if il2cpp {
                unity_res.join("BepInEx-Unity.IL2CPP-win-x64-6.0.0-be.788+5b766a3.zip")
            } else {
                unity_res.join("BepInEx_win_x64_5.4.23.5.zip")
            };
            let xunity_zip = if il2cpp {
                unity_res.join("XUnity.AutoTranslator-BepInEx-IL2CPP-5.6.2.zip")
            } else {
                unity_res.join("XUnity.AutoTranslator-BepInEx-5.6.2.zip")
            };

            if bep_zip.is_file() {
                unpack_zip_to(&bep_zip, game_dir, &mut files_added, &mut files_modified, game_dir, backup_root)?;
            } else {
                warnings.push(format!("Не найден архив BepInEx: {}", bep_zip.display()));
            }
            if xunity_zip.is_file() {
                unpack_zip_to(&xunity_zip, game_dir, &mut files_added, &mut files_modified, game_dir, backup_root)?;
            }
        }
    }

    let tl_dir = game_dir.join("BepInEx").join("Translation").join("ru").join("Text");
    fs::create_dir_all(&tl_dir)?;
    let tl_file = tl_dir.join("Kotodama.txt");
    let tl_existed = tl_file.is_file();
    if tl_existed {
        journal_modified_file(backup_root, game_dir, &tl_file)?;
        files_modified.push(tl_file.display().to_string());
    } else {
        journal_added_file(backup_root, game_dir, &tl_file)?;
    }

    let mut seen: HashMap<String, String> = HashMap::new();
    let mut regex_lines: HashMap<String, String> = HashMap::new();
    for (src, dst) in pairs {
        if !src.trim().is_empty() && !dst.trim().is_empty() {
            let s_esc = escape_xunity_key(src);
            let d_esc = dst.replace('\r', "").replace('\n', "\\n");
            seen.insert(s_esc, d_esc);
            if let Some((pattern, repl)) = placeholder_regex_line(src, dst) {
                regex_lines.insert(pattern, repl);
            }
        }
    }

    let mut lines: Vec<String> = seen.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    lines.extend(
        regex_lines
            .into_iter()
            .map(|(pattern, repl)| format!("r:\"{pattern}\"={repl}")),
    );
    lines.sort();
    fs::write(&tl_file, format!("// Kotodama Translation Table\n{}\n", lines.join("\n")))?;
    if !tl_existed {
        files_added.push("BepInEx/Translation/ru/Text/Kotodama.txt".into());
    }

    let cfg_dir = game_dir.join("BepInEx").join("config");
    fs::create_dir_all(&cfg_dir)?;
    let ini_path = cfg_dir.join("AutoTranslatorConfig.ini");
    if !ini_path.is_file() {
        journal_added_file(backup_root, game_dir, &ini_path)?;
        let ini_body = "\
[Service]
Endpoint=

[General]
Language=ru
FromLanguage=en

[TextFrameworks]
EnableUGUI=True
EnableNGUI=True
EnableTextMeshPro=True
EnableTextMesh=True
EnableIMGUI=False

[Behaviour]
OverrideFont=PT_Sans.ttf
ResizeUIFontSize=True
";
        fs::write(&ini_path, ini_body)?;
        files_added.push("BepInEx/config/AutoTranslatorConfig.ini".into());
    }

    Ok(InjectionOutcome {
        files_modified,
        files_added,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unity_len_prefixed_scanner_extracts_clean_dialogue() {
        let mut buf = Vec::new();
        let text = b"Welcome to the Academy!";
        buf.extend_from_slice(&(text.len() as u32).to_le_bytes());
        buf.extend_from_slice(text);
        buf.extend_from_slice(&[0u8; 4]);

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        collect_len_prefixed_unity_strings(&buf, "resources.assets", &mut seen, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].source, "Welcome to the Academy!");
    }

    #[test]
    fn dotnet_us_heap_parses_utf16_strings() {
        let mut heap = vec![0u8];
        for text in ["Hello {0}!", "A second line."] {
            let mut units = Vec::new();
            for u in text.encode_utf16() {
                units.extend_from_slice(&u.to_le_bytes());
            }
            heap.push((units.len() + 1) as u8); // compressed length + terminal byte
            heap.extend_from_slice(&units);
            heap.push(0);
        }
        let strings = read_dotnet_us_heap(&heap);
        assert_eq!(strings, vec!["Hello {0}!", "A second line."]);
    }

    #[test]
    fn placeholder_regex_matches_formatted_dialogue() {
        let (pattern, repl) =
            placeholder_regex_line("Hello {0}, welcome to {1}!", "Привет, {0}, добро пожаловать в {1}!").unwrap();
        let re = regex::Regex::new(&pattern).unwrap();
        let caps = re.captures("Hello Amelia, welcome to the island!").unwrap();
        assert_eq!(caps.name("g0").unwrap().as_str(), "Amelia");
        assert_eq!(caps.name("g1").unwrap().as_str(), "the island");
        assert!(repl.contains("${g0}") && repl.contains("${g1}"));
        assert!(repl.contains("Привет"));
        assert!(placeholder_regex_line("Hello {0}", "Привет, мир!").is_none());
    }

    #[test]
    fn placeholder_regex_escapes_metacharacters_and_repeated_names() {
        let (pattern, repl) = placeholder_regex_line("Cost: {0} (USD)? {0}.", "Цена: {0} (долл.)? {0}.").unwrap();
        let re = regex::Regex::new(&pattern).unwrap();
        assert!(re.is_match("Cost: 10 (USD)? 10."));
        assert!(!re.is_match("Cost: 10 USD"));
        assert!(repl.matches("${g0}").count() == 2);
    }

    #[test]
    fn unity_asset_filter_drops_editor_names_but_keeps_prose() {
        assert!(looks_like_unity_asset_name("Accept Button"));
        assert!(looks_like_unity_asset_name("Gallery Images Viewport"));
        assert!(looks_like_unity_asset_name("Text (TMP)"));
        assert!(looks_like_unity_asset_name("File Button (11)"));
        assert!(looks_like_unity_asset_name("SaveLoadScreen, Assembly-CSharp"));
        assert!(!looks_like_unity_asset_name("Save Successful!"));
        assert!(!looks_like_unity_asset_name("I settle into {0}'s stomach rather easily."));
        assert!(looks_like_unity_log_string("DEBUG MaxAllRelations pressed.  "));
        assert!(looks_like_unity_log_string("ERROR: Consensual Predator is null. Activating outside controls."));
        assert!(!looks_like_unity_log_string("I feel stronger somehow, what happened..?"));
    }

    #[test]
    fn inject_unity_writes_placeholder_regex_translation() {
        let base = std::env::temp_dir().join(format!(
            "kotodama_unity_regex_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let pairs = vec![("Hello {0}!".to_string(), "Привет, {0}!".to_string())];
        inject_unity(&base, None, &pairs, None).unwrap();
        let txt = fs::read_to_string(
            base.join("BepInEx").join("Translation").join("ru").join("Text").join("Kotodama.txt"),
        )
        .unwrap();
        assert!(txt.contains("Hello {0}!"), "exact template line missing: {txt}");
        assert!(
            txt.contains(r#"r:"^Hello (?<g0>[\s\S]*?)!$"=Привет, ${g0}!"#),
            "regex line missing: {txt}"
        );
        let _ = fs::remove_dir_all(&base);
    }

    fn unique_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kotodama_unity_journal_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn inject_unity_classifies_preexisting_kotodama_table_as_modified() {
        let base = unique_dir("preexisting");
        let game = base.join("game");
        let backup_root = base.join("project").join("backup");
        let tl = game
            .join("BepInEx")
            .join("Translation")
            .join("ru")
            .join("Text")
            .join("Kotodama.txt");
        fs::create_dir_all(tl.parent().unwrap()).unwrap();
        fs::create_dir_all(game.join("BepInEx").join("config")).unwrap();
        fs::write(&tl, "user original").unwrap();

        let outcome = inject_unity(
            &game,
            None,
            &[("Hello".to_string(), "Privet".to_string())],
            Some(&backup_root),
        )
        .unwrap();
        assert!(
            outcome.files_modified.iter().any(|p| Path::new(p) == tl),
            "pre-existing Kotodama.txt must be reported modified: {:?}",
            outcome.files_modified
        );
        assert!(
            !outcome.files_added.iter().any(|p| p.ends_with("Kotodama.txt")),
            "pre-existing Kotodama.txt must not be classified added: {:?}",
            outcome.files_added
        );
        assert!(outcome.files_added.iter().any(|p| p.ends_with("AutoTranslatorConfig.ini")));

        let manifest: Value = serde_json::from_str(
            &fs::read_to_string(backup_root.join("manifest.json")).unwrap(),
        )
        .unwrap();
        let has = |key: &str, rel: &str| {
            manifest[key]
                .as_array()
                .map(|a| a.iter().any(|v| v.as_str() == Some(rel)))
                .unwrap_or(false)
        };
        assert!(has(
            "modified_files",
            "BepInEx/Translation/ru/Text/Kotodama.txt"
        ));
        assert!(!has("added_files", "BepInEx/Translation/ru/Text/Kotodama.txt"));
        assert!(has(
            "added_files",
            "BepInEx/config/AutoTranslatorConfig.ini"
        ));
        assert_eq!(
            fs::read_to_string(
                backup_root
                    .join("files")
                    .join("BepInEx")
                    .join("Translation")
                    .join("ru")
                    .join("Text")
                    .join("Kotodama.txt")
            )
            .unwrap(),
            "user original"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inject_unity_journals_before_a_midrun_error() {
        let base = unique_dir("midrun");
        let game = base.join("game");
        let backup_root = base.join("project").join("backup");
        let tl = game
            .join("BepInEx")
            .join("Translation")
            .join("ru")
            .join("Text")
            .join("Kotodama.txt");
        fs::create_dir_all(tl.parent().unwrap()).unwrap();
        fs::write(&tl, "user original").unwrap();
        // A file where the config directory should be makes the very next step fail.
        fs::write(game.join("BepInEx").join("config"), "not a directory").unwrap();

        let res = inject_unity(
            &game,
            None,
            &[("Hello".to_string(), "Privet".to_string())],
            Some(&backup_root),
        );
        assert!(res.is_err());
        let manifest: Value = serde_json::from_str(
            &fs::read_to_string(backup_root.join("manifest.json")).unwrap(),
        )
        .unwrap();
        assert!(
            manifest["modified_files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some("BepInEx/Translation/ru/Text/Kotodama.txt")),
            "manifest must already cover the file written before the failure"
        );
        assert_eq!(
            fs::read_to_string(
                backup_root
                    .join("files")
                    .join("BepInEx")
                    .join("Translation")
                    .join("ru")
                    .join("Text")
                    .join("Kotodama.txt")
            )
            .unwrap(),
            "user original"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn unity_journal_replaces_unverified_orphan_snapshot_with_verified_copy() {
        let base = unique_dir("partial_orphan");
        let game = base.join("game");
        let backup_root = base.join("project").join("backup");
        let rel = "BepInEx/Translation/ru/Text/Kotodama.txt";
        let tl = game.join(rel);
        fs::create_dir_all(tl.parent().unwrap()).unwrap();
        fs::create_dir_all(game.join("BepInEx").join("config")).unwrap();
        fs::write(&tl, "user original").unwrap();
        fs::create_dir_all(backup_root.join("files")).unwrap();
        fs::create_dir_all(backup_root.join("tmp")).unwrap();
        fs::write(
            backup_root.join("manifest.json"),
            serde_json::json!({
                "game_dir": game.display().to_string(),
                "created_at": 0,
                "modified_files": [],
                "added_files": []
            })
            .to_string(),
        )
        .unwrap();
        // Fault injection: an unverified short snapshot sits at the final path
        // without a completion marker, plus a partial staging file under tmp.
        let snapshot = backup_root.join("files").join(rel);
        fs::create_dir_all(snapshot.parent().unwrap()).unwrap();
        fs::write(&snapshot, "user").unwrap();
        fs::write(backup_root.join("tmp").join("orphan.tmp"), "user").unwrap();

        let outcome = inject_unity(
            &game,
            None,
            &[("Hello".to_string(), "Privet".to_string())],
            Some(&backup_root),
        )
        .unwrap();
        assert!(outcome.files_modified.iter().any(|p| Path::new(p) == tl));
        assert_eq!(
            fs::read_to_string(&snapshot).unwrap(),
            "user original",
            "journal must replace an unverified partial with a verified full snapshot"
        );
        assert!(
            backup_root
                .join("completed")
                .join(format!("{rel}.ok"))
                .is_file(),
            "verified snapshot must have a completion marker"
        );
        let manifest: Value = serde_json::from_str(
            &fs::read_to_string(backup_root.join("manifest.json")).unwrap(),
        )
        .unwrap();
        assert!(
            manifest["modified_files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some(rel))
        );
        assert!(
            fs::read_dir(backup_root.join("quarantine"))
                .map(|d| d.flatten().count())
                .unwrap_or(0)
                >= 1,
            "the unverified orphan must be quarantined, not trusted"
        );
        let _ = fs::remove_dir_all(&base);
    }
}
