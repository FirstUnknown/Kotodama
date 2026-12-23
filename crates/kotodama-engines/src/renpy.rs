use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{bail, Result};
use flate2::read::ZlibDecoder;
use regex::Regex;
use walkdir::WalkDir;

use crate::types::{is_meaningful_text, ExtractedEntry, InjectionOutcome};

// ---------------------------------------------------------------------------
// Minimal, safe Python Pickle VM in pure Rust (supports Pickle protocols 2..5)
// Used strictly as data for Ren'Py `.rpa` index and `.rpyc` AST statements.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum PickleVal {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    List(Vec<PickleVal>),
    Dict(Vec<(PickleVal, PickleVal)>),
    Global(String, String),
    Object {
        cls: Box<PickleVal>,
        args: Vec<PickleVal>,
        state: Option<Box<PickleVal>>,
    },
    Mark,
}

impl PickleVal {
    fn as_str(&self) -> Option<&str> {
        match self {
            PickleVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            PickleVal::Int(n) => Some(*n),
            _ => None,
        }
    }

    fn dict_get(&self, key: &str) -> Option<&PickleVal> {
        match self {
            PickleVal::Dict(pairs) => pairs
                .iter()
                .rev()
                .find(|(k, _)| k.as_str() == Some(key))
                .map(|(_, v)| v),
            // Python 3 `__reduce_ex__` stores slot state as `(None, {...})` tuple/list.
            PickleVal::List(items) if items.len() == 2 => items.iter().rev().find_map(|it| match it {
                PickleVal::Dict(_) => it.dict_get(key),
                _ => None,
            }),
            PickleVal::Object { state: Some(st), .. } => st.dict_get(key),
            _ => None,
        }
    }
}

pub fn decode_pickle(data: &[u8]) -> Option<PickleVal> {
    #[derive(Clone)]
    enum Node {
        Val(PickleVal),
        List(Vec<usize>),
        Dict(Vec<(usize, usize)>),
        Object {
            cls: usize,
            args: Vec<usize>,
            state: Option<usize>,
            extras: Vec<usize>,
            extra_pairs: Vec<(usize, usize)>,
        },
        Mark,
    }

    let mut nodes: Vec<Node> = Vec::with_capacity(64);
    let mut stack: Vec<usize> = Vec::with_capacity(64);
    let mut memo: HashMap<u32, usize> = HashMap::new();
    let mut pos = 0usize;

    let push_node = |nodes: &mut Vec<Node>, n: Node| -> usize {
        let idx = nodes.len();
        nodes.push(n);
        idx
    };

    let read_u8 = |p: &mut usize| -> Option<u8> {
        let b = *data.get(*p)?;
        *p += 1;
        Some(b)
    };
    let read_u16 = |p: &mut usize| -> Option<u16> {
        let s = data.get(*p..*p + 2)?;
        *p += 2;
        Some(u16::from_le_bytes([s[0], s[1]]))
    };
    let read_i32 = |p: &mut usize| -> Option<i32> {
        let s = data.get(*p..*p + 4)?;
        *p += 4;
        Some(i32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };
    let read_u32 = |p: &mut usize| -> Option<u32> {
        let s = data.get(*p..*p + 4)?;
        *p += 4;
        Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };
    let read_u64 = |p: &mut usize| -> Option<u64> {
        let s = data.get(*p..*p + 8)?;
        *p += 8;
        Some(u64::from_le_bytes(s.try_into().ok()?))
    };
    let read_line = |p: &mut usize| -> Option<String> {
        let start = *p;
        while *p < data.len() && data[*p] != b'\n' {
            *p += 1;
        }
        let line = String::from_utf8_lossy(&data[start..*p]).trim_end_matches('\r').to_string();
        if *p < data.len() {
            *p += 1;
        }
        Some(line)
    };

    let decode_long = |bytes: &[u8]| -> i64 {
        if bytes.is_empty() {
            return 0;
        }
        let neg = (bytes[bytes.len() - 1] & 0x80) != 0;
        let mut val: i64 = if neg { -1 } else { 0 };
        for (i, b) in bytes.iter().enumerate() {
            if i < 8 {
                let shift = i * 8;
                val = (val & !(0xff_i64 << shift)) | ((*b as i64) << shift);
            }
        }
        val
    };

    let unescape_py_str = |raw: &str| -> String {
        let t = raw.trim();
        let inner = if (t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2)
            || (t.starts_with('"') && t.ends_with('"') && t.len() >= 2)
        {
            &t[1..t.len() - 1]
        } else {
            t
        };
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('\\') => out.push('\\'),
                    Some('\'') => out.push('\''),
                    Some('"') => out.push('"'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        out
    };

    fn pop_to_mark(stack: &mut Vec<usize>, nodes: &[Node]) -> Vec<usize> {
        let Some(mark_idx) = stack
            .iter()
            .rposition(|&id| matches!(nodes.get(id), Some(Node::Mark)))
        else {
            return Vec::new();
        };
        let items = stack.split_off(mark_idx + 1);
        stack.pop(); // drop Mark itself
        items
    }

    fn materialize(nodes: &[Node], id: usize, depth: usize) -> PickleVal {
        if depth > 64 {
            return PickleVal::None;
        }
        match nodes.get(id) {
            Some(Node::Val(v)) => v.clone(),
            Some(Node::List(v)) => {
                PickleVal::List(v.iter().map(|&c| materialize(nodes, c, depth + 1)).collect())
            }
            Some(Node::Dict(pairs)) => PickleVal::Dict(
                pairs
                    .iter()
                    .map(|&(k, v)| (materialize(nodes, k, depth + 1), materialize(nodes, v, depth + 1)))
                    .collect(),
            ),
            Some(Node::Object {
                cls,
                args,
                state,
                extras,
                extra_pairs,
            }) => {
                let mut m_state = state.map(|s| Box::new(materialize(nodes, s, depth + 1)));
                if !extras.is_empty() {
                    let mut list_items: Vec<PickleVal> =
                        extras.iter().map(|&c| materialize(nodes, c, depth + 1)).collect();
                    if let Some(ref mut box_st) = m_state
                        && let PickleVal::List(ref mut existing) = **box_st
                    {
                        existing.append(&mut list_items);
                    } else if m_state.is_none() {
                        m_state = Some(Box::new(PickleVal::List(list_items)));
                    }
                }
                if !extra_pairs.is_empty() {
                    let mut map_items: Vec<(PickleVal, PickleVal)> = extra_pairs
                        .iter()
                        .map(|&(k, v)| (materialize(nodes, k, depth + 1), materialize(nodes, v, depth + 1)))
                        .collect();
                    if let Some(ref mut box_st) = m_state
                        && let PickleVal::Dict(ref mut existing) = **box_st
                    {
                        existing.append(&mut map_items);
                    } else if m_state.is_none() {
                        m_state = Some(Box::new(PickleVal::Dict(map_items)));
                    }
                }
                PickleVal::Object {
                    cls: Box::new(materialize(nodes, *cls, depth + 1)),
                    args: args.iter().map(|&a| materialize(nodes, a, depth + 1)).collect(),
                    state: m_state,
                }
            }
            Some(Node::Mark) | None => PickleVal::None,
        }
    }

    let append_to_target = |nodes: &mut Vec<Node>, target: usize, item: usize| match nodes.get_mut(target) {
        Some(Node::List(list)) => list.push(item),
        Some(Node::Object { extras, .. }) => extras.push(item),
        _ => {}
    };
    let setitem_to_target = |nodes: &mut Vec<Node>, target: usize, k: usize, v: usize| match nodes.get_mut(target) {
        Some(Node::Dict(pairs)) => pairs.push((k, v)),
        Some(Node::Object { extra_pairs, .. }) => extra_pairs.push((k, v)),
        _ => {}
    };

    while pos < data.len() {
        let op = read_u8(&mut pos)?;
        match op {
            0x80 => {
                let _proto = read_u8(&mut pos)?;
            }
            0x95 => {
                let _frame_len = read_u64(&mut pos)?;
            }
            b'.' => {
                return stack.pop().map(|id| materialize(&nodes, id, 0));
            }
            b'(' => {
                let id = push_node(&mut nodes, Node::Mark);
                stack.push(id);
            }
            0x31 => {
                // POP_MARK
                let _ = pop_to_mark(&mut stack, &nodes);
            }
            b'N' => {
                let id = push_node(&mut nodes, Node::Val(PickleVal::None));
                stack.push(id);
            }
            0x88 => {
                let id = push_node(&mut nodes, Node::Val(PickleVal::Bool(true)));
                stack.push(id);
            }
            0x89 => {
                let id = push_node(&mut nodes, Node::Val(PickleVal::Bool(false)));
                stack.push(id);
            }
            b'K' => {
                let v = read_u8(&mut pos)? as i64;
                let id = push_node(&mut nodes, Node::Val(PickleVal::Int(v)));
                stack.push(id);
            }
            b'M' => {
                let v = read_u16(&mut pos)? as i64;
                let id = push_node(&mut nodes, Node::Val(PickleVal::Int(v)));
                stack.push(id);
            }
            b'J' => {
                let v = read_i32(&mut pos)? as i64;
                let id = push_node(&mut nodes, Node::Val(PickleVal::Int(v)));
                stack.push(id);
            }
            b'I' => {
                let line = read_line(&mut pos)?;
                let val = if line == "01" {
                    PickleVal::Bool(true)
                } else if line == "00" {
                    PickleVal::Bool(false)
                } else {
                    PickleVal::Int(line.parse().unwrap_or(0))
                };
                let id = push_node(&mut nodes, Node::Val(val));
                stack.push(id);
            }
            b'L' => {
                let line = read_line(&mut pos)?;
                let clean = line.trim_end_matches('L');
                let id = push_node(&mut nodes, Node::Val(PickleVal::Int(clean.parse().unwrap_or(0))));
                stack.push(id);
            }
            0x8a => {
                let n = read_u8(&mut pos)? as usize;
                let s = data.get(pos..pos + n)?;
                pos += n;
                let id = push_node(&mut nodes, Node::Val(PickleVal::Int(decode_long(s))));
                stack.push(id);
            }
            0x8b => {
                let n = read_i32(&mut pos)?.max(0) as usize;
                let s = data.get(pos..pos + n)?;
                pos += n;
                let id = push_node(&mut nodes, Node::Val(PickleVal::Int(decode_long(s))));
                stack.push(id);
            }
            b'G' => {
                let bytes = data.get(pos..pos + 8)?;
                pos += 8;
                let id = push_node(
                    &mut nodes,
                    Node::Val(PickleVal::Float(f64::from_be_bytes(bytes.try_into().ok()?))),
                );
                stack.push(id);
            }
            b'S' | b'V' => {
                let line = read_line(&mut pos)?;
                let id = push_node(&mut nodes, Node::Val(PickleVal::Str(unescape_py_str(&line))));
                stack.push(id);
            }
            b'U' | 0x8c => {
                let n = read_u8(&mut pos)? as usize;
                let s = data.get(pos..pos + n)?;
                pos += n;
                let id = push_node(
                    &mut nodes,
                    Node::Val(PickleVal::Str(String::from_utf8_lossy(s).into_owned())),
                );
                stack.push(id);
            }
            b'T' | b'X' => {
                let n = read_u32(&mut pos)? as usize;
                let s = data.get(pos..pos + n)?;
                pos += n;
                let id = push_node(
                    &mut nodes,
                    Node::Val(PickleVal::Str(String::from_utf8_lossy(s).into_owned())),
                );
                stack.push(id);
            }
            0x8d => {
                let n = read_u64(&mut pos)? as usize;
                let s = data.get(pos..pos + n)?;
                pos += n;
                let id = push_node(
                    &mut nodes,
                    Node::Val(PickleVal::Str(String::from_utf8_lossy(s).into_owned())),
                );
                stack.push(id);
            }
            b'C' => {
                let n = read_u8(&mut pos)? as usize;
                let s = data.get(pos..pos + n)?.to_vec();
                pos += n;
                let id = push_node(&mut nodes, Node::Val(PickleVal::Bytes(s)));
                stack.push(id);
            }
            b'B' => {
                let n = read_u32(&mut pos)? as usize;
                let s = data.get(pos..pos + n)?.to_vec();
                pos += n;
                let id = push_node(&mut nodes, Node::Val(PickleVal::Bytes(s)));
                stack.push(id);
            }
            0x8e => {
                let n = read_u64(&mut pos)? as usize;
                let s = data.get(pos..pos + n)?.to_vec();
                pos += n;
                let id = push_node(&mut nodes, Node::Val(PickleVal::Bytes(s)));
                stack.push(id);
            }
            b']' | b')' | 0x8f => {
                let id = push_node(&mut nodes, Node::List(Vec::new()));
                stack.push(id);
            }
            b'l' | b't' | 0x91 => {
                let items = if op == 0x91 {
                    let _ = pop_to_mark(&mut stack, &nodes);
                    Vec::new()
                } else {
                    pop_to_mark(&mut stack, &nodes)
                };
                let id = push_node(&mut nodes, Node::List(items));
                stack.push(id);
            }
            0x85 => {
                let a = stack.pop()?;
                let id = push_node(&mut nodes, Node::List(vec![a]));
                stack.push(id);
            }
            0x86 => {
                let b = stack.pop()?;
                let a = stack.pop()?;
                let id = push_node(&mut nodes, Node::List(vec![a, b]));
                stack.push(id);
            }
            0x87 => {
                let c = stack.pop()?;
                let b = stack.pop()?;
                let a = stack.pop()?;
                let id = push_node(&mut nodes, Node::List(vec![a, b, c]));
                stack.push(id);
            }
            b'}' => {
                let id = push_node(&mut nodes, Node::Dict(Vec::new()));
                stack.push(id);
            }
            b'd' => {
                let items = pop_to_mark(&mut stack, &nodes);
                let mut pairs = Vec::new();
                for chunk in items.chunks_exact(2) {
                    pairs.push((chunk[0], chunk[1]));
                }
                let id = push_node(&mut nodes, Node::Dict(pairs));
                stack.push(id);
            }
            b'a' => {
                let item = stack.pop()?;
                if let Some(&target) = stack.last() {
                    append_to_target(&mut nodes, target, item);
                }
            }
            b'e' | 0x90 => {
                let items = pop_to_mark(&mut stack, &nodes);
                if let Some(&target) = stack.last() {
                    for it in items {
                        append_to_target(&mut nodes, target, it);
                    }
                }
            }
            b's' => {
                let v = stack.pop()?;
                let k = stack.pop()?;
                if let Some(&target) = stack.last() {
                    setitem_to_target(&mut nodes, target, k, v);
                }
            }
            b'u' => {
                let items = pop_to_mark(&mut stack, &nodes);
                if let Some(&target) = stack.last() {
                    for chunk in items.chunks_exact(2) {
                        setitem_to_target(&mut nodes, target, chunk[0], chunk[1]);
                    }
                }
            }
            b'c' => {
                let m = read_line(&mut pos)?;
                let n = read_line(&mut pos)?;
                let id = push_node(&mut nodes, Node::Val(PickleVal::Global(m, n)));
                stack.push(id);
            }
            0x93 => {
                let n_id = stack.pop()?;
                let m_id = stack.pop()?;
                let m = match materialize(&nodes, m_id, 0) {
                    PickleVal::Str(s) => s,
                    _ => String::new(),
                };
                let n = match materialize(&nodes, n_id, 0) {
                    PickleVal::Str(s) => s,
                    _ => String::new(),
                };
                let id = push_node(&mut nodes, Node::Val(PickleVal::Global(m, n)));
                stack.push(id);
            }
            0x81 | b'R' => {
                let args_id = stack.pop()?;
                let cls = stack.pop()?;
                let args = match nodes.get(args_id) {
                    Some(Node::List(v)) => v.clone(),
                    _ => vec![args_id],
                };
                let id = push_node(
                    &mut nodes,
                    Node::Object {
                        cls,
                        args,
                        state: None,
                        extras: Vec::new(),
                        extra_pairs: Vec::new(),
                    },
                );
                stack.push(id);
            }
            0x92 => {
                // NEWOBJ_EX (cls, args, kwargs)
                let kw_id = stack.pop()?;
                let args_id = stack.pop()?;
                let cls = stack.pop()?;
                let mut args = match nodes.get(args_id) {
                    Some(Node::List(v)) => v.clone(),
                    _ => vec![args_id],
                };
                args.push(kw_id);
                let id = push_node(
                    &mut nodes,
                    Node::Object {
                        cls,
                        args,
                        state: None,
                        extras: Vec::new(),
                        extra_pairs: Vec::new(),
                    },
                );
                stack.push(id);
            }
            b'b' => {
                let st = stack.pop()?;
                if let Some(&target) = stack.last()
                    && let Some(Node::Object { state, .. }) = nodes.get_mut(target)
                {
                    *state = Some(st);
                }
            }
            b'p' => {
                let idx: u32 = read_line(&mut pos)?.parse().unwrap_or(0);
                if let Some(&top) = stack.last() {
                    memo.insert(idx, top);
                }
            }
            b'q' => {
                let idx = read_u8(&mut pos)? as u32;
                if let Some(&top) = stack.last() {
                    memo.insert(idx, top);
                }
            }
            b'r' => {
                let idx = read_u32(&mut pos)?;
                if let Some(&top) = stack.last() {
                    memo.insert(idx, top);
                }
            }
            0x94 => {
                let idx = memo.len() as u32;
                if let Some(&top) = stack.last() {
                    memo.insert(idx, top);
                }
            }
            b'g' => {
                let idx: u32 = read_line(&mut pos)?.parse().unwrap_or(0);
                let id = memo
                    .get(&idx)
                    .copied()
                    .unwrap_or_else(|| push_node(&mut nodes, Node::Val(PickleVal::None)));
                stack.push(id);
            }
            b'h' => {
                let idx = read_u8(&mut pos)? as u32;
                let id = memo
                    .get(&idx)
                    .copied()
                    .unwrap_or_else(|| push_node(&mut nodes, Node::Val(PickleVal::None)));
                stack.push(id);
            }
            b'j' => {
                let idx = read_u32(&mut pos)?;
                let id = memo
                    .get(&idx)
                    .copied()
                    .unwrap_or_else(|| push_node(&mut nodes, Node::Val(PickleVal::None)));
                stack.push(id);
            }
            b'0' => {
                stack.pop();
            }
            b'2' => {
                if let Some(&top) = stack.last() {
                    stack.push(top);
                }
            }
            _ => return None,
        }
    }
    stack.pop().map(|id| materialize(&nodes, id, 0))
}

// ---------------------------------------------------------------------------
// Ren'Py RPA archive reader + RPYC AST + RPY source extraction
// ---------------------------------------------------------------------------

fn is_skipped_renpy_rel(rel: &str) -> bool {
    let norm = rel.replace('\\', "/");
    let lower = norm.trim_start_matches("./").to_ascii_lowercase();
    lower.starts_with("tl/")
        || lower.starts_with("kotodama")
        || lower.starts_with("zz_kotodama")
        || lower.starts_with("saves/")
        || lower.starts_with("cache/")
        || lower.starts_with("python-packages/")
        || lower.contains("/python-packages/")
        || lower.contains("/__pycache__/")
        || lower.starts_with("__pycache__/")
        || lower.starts_with("mod scripts/mod_template/")
        || lower.contains("/mod_template/")
}

fn capitalize_ascii_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn is_protagonist_alias(ident: &str) -> bool {
    matches!(
        ident.to_ascii_lowercase().as_str(),
        "name" | "player" | "player_name" | "playername" | "mc" | "mc_name" | "pc" | "pc_name" | "hero" | "hero_name" | "protagonist" | "protagonist_name" | "pov" | "povname" | "pov_name"
    )
}

fn normalize_renpy_speaker(raw: &str) -> String {
    static TAG_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static DISPLAY_VAR_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static NAME_SUFFIX_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();

    let tag_re = TAG_RE.get_or_init(|| Regex::new(r"\{[^}]*\}").expect("speaker tag regex"));
    let display_var_re = DISPLAY_VAR_RE.get_or_init(|| {
        Regex::new(r"(?i)^\[([A-Za-z_][A-Za-z0-9_]*)\.(?:display_name|name|first_name|fullname|full_name|nickname|title)\]$")
            .expect("speaker display_name regex")
    });
    let name_suffix_re = NAME_SUFFIX_RE.get_or_init(|| {
        Regex::new(r"(?i)^\[([A-Za-z_][A-Za-z0-9_]*)_name\]$").expect("speaker _name regex")
    });

    let stripped = tag_re.replace_all(raw, "");
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return raw.trim().to_string();
    }

    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
        && is_protagonist_alias(inner)
    {
        return "Игрок".to_string();
    }
    if let Some(cap) = display_var_re.captures(trimmed) {
        let ident = &cap[1];
        if is_protagonist_alias(ident) {
            return "Игрок".to_string();
        }
        return capitalize_ascii_first(ident);
    }
    if let Some(cap) = name_suffix_re.captures(trimmed) {
        let ident = &cap[1];
        if is_protagonist_alias(ident) {
            return "Игрок".to_string();
        }
        return capitalize_ascii_first(ident);
    }

    trimmed.to_string()
}

struct RpaScripts {
    rpys: Vec<(String, String)>,
    rpcs: Vec<(String, Vec<u8>)>,
    pys: Vec<(String, String)>,
    jsons: Vec<(String, String)>,
}

/// Read runtime-captured untranslated strings from `game/kotodama_missed.json` if present.
pub fn read_missed_strings(game_dir: &Path) -> Vec<String> {
    let missed_path = game_dir.join("game").join("kotodama_missed.json");
    let Ok(raw) = fs::read_to_string(missed_path) else {
        return Vec::new();
    };
    let Ok(list) = serde_json::from_str::<Vec<String>>(&raw) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in list {
        if is_meaningful_text(&s) && seen.insert(s.clone()) {
            out.push(s);
        }
    }
    out
}

pub fn extract_renpy(game_dir: &Path) -> Result<Vec<ExtractedEntry>> {
    let game_sub = game_dir.join("game");
    if !game_sub.is_dir() {
        bail!("Папка game/ для Ren'Py не найдена");
    }

    let mut loose_rpy: Vec<(String, String)> = Vec::new();
    let mut loose_rpyc: Vec<(String, Vec<u8>)> = Vec::new();
    let mut loose_py: Vec<(String, String)> = Vec::new();
    let mut loose_json: Vec<(String, String)> = Vec::new();
    for entry in WalkDir::new(&game_sub).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.path();
        let rel = p
            .strip_prefix(&game_sub)
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if is_skipped_renpy_rel(&rel) {
            continue;
        }
        match p.extension().and_then(|e| e.to_str()) {
            Some("rpy") => {
                if let Ok(txt) = fs::read_to_string(p) {
                    loose_rpy.push((rel, txt));
                }
            }
            Some("rpyc") => {
                if let Ok(raw) = fs::read(p) {
                    loose_rpyc.push((rel, raw));
                }
            }
            Some("py") => {
                if fs::metadata(p).is_ok_and(|m| m.len() <= 4 * 1024 * 1024)
                    && let Ok(txt) = fs::read_to_string(p)
                {
                    loose_py.push((rel, txt));
                }
            }
            Some("json") => {
                if fs::metadata(p).is_ok_and(|m| m.len() <= 2 * 1024 * 1024)
                    && let Ok(txt) = fs::read_to_string(p)
                {
                    loose_json.push((rel, txt));
                }
            }
            _ => {}
        }
    }
    loose_rpy.sort_by(|a, b| a.0.cmp(&b.0));
    loose_rpyc.sort_by(|a, b| a.0.cmp(&b.0));
    loose_py.sort_by(|a, b| a.0.cmp(&b.0));
    loose_json.sort_by(|a, b| a.0.cmp(&b.0));

    let mut rpa_paths: Vec<std::path::PathBuf> = WalkDir::new(&game_sub)
        .max_depth(2)
        .into_iter()
        .flatten()
        .map(|e| e.into_path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("rpa"))
        .collect();
    rpa_paths.sort();

    let mut rpa_rpy: Vec<(String, String)> = Vec::new();
    let mut rpa_rpyc: Vec<(String, Vec<u8>)> = Vec::new();
    let mut rpa_py: Vec<(String, String)> = Vec::new();
    let mut rpa_json: Vec<(String, String)> = Vec::new();
    for rpa_path in &rpa_paths {
        if let Ok(mut pack) = collect_rpa_scripts(rpa_path) {
            rpa_rpy.append(&mut pack.rpys);
            rpa_rpyc.append(&mut pack.rpcs);
            rpa_py.append(&mut pack.pys);
            rpa_json.append(&mut pack.jsons);
        }
    }
    rpa_rpy.sort_by(|a, b| a.0.cmp(&b.0));
    rpa_rpyc.sort_by(|a, b| a.0.cmp(&b.0));
    rpa_py.sort_by(|a, b| a.0.cmp(&b.0));
    rpa_json.sort_by(|a, b| a.0.cmp(&b.0));

    // Pass 1: gather Character(...) definitions across all scripts before any dialogue extraction
    // so arbitrary archive/directory file order never leaves short variable tags like `b` or `pc`.
    let mut char_names: HashMap<String, String> = HashMap::new();
    for (_, txt) in &loose_rpy {
        parse_rpy_characters(txt, &mut char_names);
    }
    for (_, txt) in &rpa_rpy {
        parse_rpy_characters(txt, &mut char_names);
    }
    for (_, txt) in &loose_py {
        parse_rpy_characters(txt, &mut char_names);
    }
    for (_, txt) in &rpa_py {
        parse_rpy_characters(txt, &mut char_names);
    }
    for (_, raw) in &loose_rpyc {
        parse_rpyc_characters(raw, &mut char_names);
    }
    for (_, raw) in &rpa_rpyc {
        parse_rpyc_characters(raw, &mut char_names);
    }

    // Pass 2: extract dialogue and UI text in deterministic `.rpy`, `.rpyc`, `.py`, `.json`, and runtime missed order.
    let mut seen_texts = HashSet::new();
    let mut entries = Vec::new();
    for (rel, txt) in &loose_rpy {
        extract_rpy_source(txt, rel, &char_names, &mut seen_texts, &mut entries);
    }
    for (fname, txt) in &rpa_rpy {
        extract_rpy_source(txt, fname, &char_names, &mut seen_texts, &mut entries);
    }
    for (rel, raw) in &loose_rpyc {
        extract_rpyc_bytes(raw, rel, &char_names, &mut seen_texts, &mut entries);
    }
    for (fname, raw) in &rpa_rpyc {
        extract_rpyc_bytes(raw, fname, &char_names, &mut seen_texts, &mut entries);
    }
    for (rel, txt) in &loose_py {
        extract_python_code_texts(txt, rel, &char_names, &mut seen_texts, &mut entries);
    }
    for (fname, txt) in &rpa_py {
        extract_python_code_texts(txt, fname, &char_names, &mut seen_texts, &mut entries);
    }
    for (rel, txt) in &loose_json {
        extract_renpy_json_texts(txt, rel, &mut seen_texts, &mut entries);
    }
    for (fname, txt) in &rpa_json {
        extract_renpy_json_texts(txt, fname, &mut seen_texts, &mut entries);
    }
    for s in read_missed_strings(game_dir) {
        push_renpy_entry(
            &s,
            Some("Экран (live)".into()),
            "ui",
            "runtime/kotodama_missed.json",
            &mut seen_texts,
            &mut entries,
        );
    }

    Ok(entries)
}

fn collect_rpa_scripts(rpa_path: &Path) -> Result<RpaScripts> {
    let empty = || RpaScripts {
        rpys: Vec::new(),
        rpcs: Vec::new(),
        pys: Vec::new(),
        jsons: Vec::new(),
    };
    let mut f = File::open(rpa_path)?;
    let mut head = [0u8; 64];
    let n = f.read(&mut head)?;
    let head_str = String::from_utf8_lossy(&head[..n]);
    let first_line = head_str.lines().next().unwrap_or("");
    let parts: Vec<&str> = first_line.split_whitespace().collect();
    if parts.len() < 2 || !parts[0].starts_with("RPA-") {
        return Ok(empty());
    }
    let idx_off = u64::from_str_radix(parts[1], 16).unwrap_or(0);
    let key: u64 = parts.get(2).and_then(|s| u64::from_str_radix(s, 16).ok()).unwrap_or(0);
    if idx_off == 0 {
        return Ok(empty());
    }

    f.seek(SeekFrom::Start(idx_off))?;
    let mut comp = Vec::new();
    f.read_to_end(&mut comp)?;
    let mut dec = Vec::new();
    ZlibDecoder::new(&comp[..]).read_to_end(&mut dec)?;

    let Some(PickleVal::Dict(pairs)) = decode_pickle(&dec) else {
        return Ok(empty());
    };

    let mut targets: Vec<(String, u64, u64)> = Vec::new();
    for (k_val, entries_val) in pairs {
        let Some(fname) = k_val.as_str() else { continue };
        let is_text_data = fname.ends_with(".rpyc")
            || fname.ends_with(".rpy")
            || fname.ends_with(".py")
            || fname.ends_with(".json");
        if !is_text_data || is_skipped_renpy_rel(fname) {
            continue;
        }
        let PickleVal::List(segs) = entries_val else { continue };
        let Some(PickleVal::List(seg0)) = segs.first() else { continue };
        let off = seg0.first().and_then(|v| v.as_i64()).unwrap_or(0) as u64 ^ key;
        let len = seg0.get(1).and_then(|v| v.as_i64()).unwrap_or(0) as u64 ^ key;
        let max_len = if fname.ends_with(".json") { 2 * 1024 * 1024 } else { 32 * 1024 * 1024 };
        if len == 0 || len > max_len {
            continue;
        }
        targets.push((fname.to_string(), off, len));
    }
    targets.sort_by(|a, b| a.0.cmp(&b.0));

    let mut pack = empty();
    for (fname, off, len) in targets {
        if f.seek(SeekFrom::Start(off)).is_err() {
            continue;
        }
        let mut buf = vec![0u8; len as usize];
        if f.read_exact(&mut buf).is_err() {
            continue;
        }
        if fname.ends_with(".rpyc") {
            pack.rpcs.push((fname, buf));
        } else if let Ok(txt) = String::from_utf8(buf) {
            if fname.ends_with(".rpy") {
                pack.rpys.push((fname, txt));
            } else if fname.ends_with(".py") {
                pack.pys.push((fname, txt));
            } else if fname.ends_with(".json") {
                pack.jsons.push((fname, txt));
            }
        }
    }
    Ok(pack)
}

fn decode_rpyc_slots(raw: &[u8]) -> Vec<PickleVal> {
    let mut slots: Vec<Vec<u8>> = Vec::new();
    if raw.len() >= 22 && &raw[..10] == b"RENPY RPC2" {
        let mut pos = 10usize;
        while pos + 12 <= raw.len() {
            let slot_id = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap());
            let start = u32::from_le_bytes(raw[pos + 4..pos + 8].try_into().unwrap()) as usize;
            let len = u32::from_le_bytes(raw[pos + 8..pos + 12].try_into().unwrap()) as usize;
            pos += 12;
            if slot_id == 0 {
                break;
            }
            if start + len <= raw.len() {
                let mut dec = Vec::new();
                if ZlibDecoder::new(&raw[start..start + len]).read_to_end(&mut dec).is_ok() {
                    slots.push(dec);
                }
            }
        }
    } else {
        let mut dec = Vec::new();
        if ZlibDecoder::new(raw).read_to_end(&mut dec).is_ok() {
            slots.push(dec);
        }
    }

    slots.into_iter().filter_map(|slot| decode_pickle(&slot)).collect()
}

fn parse_rpyc_characters(raw: &[u8], char_names: &mut HashMap<String, String>) {
    for root in decode_rpyc_slots(raw) {
        collect_rpyc_char_defs(&root, char_names);
    }
}

fn find_first_char_expr(val: &PickleVal, char_re: &Regex, depth: usize) -> Option<String> {
    if depth > 24 {
        return None;
    }
    match val {
        PickleVal::Str(s) => char_re
            .captures(s)
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .map(|m| m.as_str().to_string()),
        PickleVal::List(items) => items
            .iter()
            .find_map(|it| find_first_char_expr(it, char_re, depth + 1)),
        PickleVal::Dict(pairs) => pairs
            .iter()
            .find_map(|(_, v)| find_first_char_expr(v, char_re, depth + 1)),
        PickleVal::Object { args, state, .. } => args
            .iter()
            .find_map(|a| find_first_char_expr(a, char_re, depth + 1))
            .or_else(|| state.as_deref().and_then(|st| find_first_char_expr(st, char_re, depth + 1))),
        _ => None,
    }
}

fn collect_rpyc_char_defs(val: &PickleVal, char_names: &mut HashMap<String, String>) {
    static CHAR_CALL_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let char_call_re = CHAR_CALL_RE.get_or_init(|| {
        Regex::new(r#"Character\s*\(\s*(?:"([^"\\]*(?:\\.[^"\\]*)*)"|'([^'\\]*(?:\\.[^'\\]*)*)')"#)
            .expect("rpyc Character regex")
    });

    match val {
        PickleVal::List(items) => {
            for item in items {
                collect_rpyc_char_defs(item, char_names);
            }
        }
        PickleVal::Dict(pairs) => {
            for (_, v) in pairs {
                collect_rpyc_char_defs(v, char_names);
            }
        }
        PickleVal::Object { cls, args, state } => {
            let cls_name = match cls.as_ref() {
                PickleVal::Global(_, name) => name.as_str(),
                _ => "",
            };
            if cls_name == "Define"
                && let Some(varname) = state
                    .as_ref()
                    .and_then(|st| st.dict_get("varname"))
                    .and_then(|v| v.as_str())
                && let Some(code) = state.as_ref().and_then(|st| st.dict_get("code"))
                && let Some(raw_name) = find_first_char_expr(code, char_call_re, 0)
            {
                let unescaped = raw_name.replace("\\\"", "\"").replace("\\'", "'");
                char_names
                    .entry(varname.to_string())
                    .or_insert_with(|| normalize_renpy_speaker(&unescaped));
            }
            for a in args {
                collect_rpyc_char_defs(a, char_names);
            }
            if let Some(st) = state {
                collect_rpyc_char_defs(st, char_names);
            }
        }
        _ => {}
    }
}

fn extract_rpyc_bytes(
    raw: &[u8],
    scene: &str,
    char_names: &HashMap<String, String>,
    seen: &mut HashSet<String>,
    out: &mut Vec<ExtractedEntry>,
) {
    for root in decode_rpyc_slots(raw) {
        walk_rpyc_ast(&root, scene, char_names, seen, out);
    }
}

fn walk_rpyc_ast(
    val: &PickleVal,
    scene: &str,
    char_names: &HashMap<String, String>,
    seen: &mut HashSet<String>,
    out: &mut Vec<ExtractedEntry>,
) {
    match val {
        PickleVal::List(items) => {
            for item in items {
                walk_rpyc_ast(item, scene, char_names, seen, out);
            }
        }
        PickleVal::Dict(pairs) => {
            for (_, v) in pairs {
                walk_rpyc_ast(v, scene, char_names, seen, out);
            }
        }
        PickleVal::Object { cls, args, state } => {
            let cls_name = match cls.as_ref() {
                PickleVal::Global(_, name) => name.as_str(),
                _ => "",
            };
            match cls_name {
                "Say" => {
                    if let Some(what) = state
                        .as_ref()
                        .and_then(|st| st.dict_get("what"))
                        .and_then(|v| v.as_str())
                    {
                        let who_var = state
                            .as_ref()
                            .and_then(|st| st.dict_get("who"))
                            .and_then(|v| v.as_str());
                        let speaker = who_var.map(|w| {
                            char_names
                                .get(w)
                                .cloned()
                                .unwrap_or_else(|| normalize_renpy_speaker(w.trim_matches('"')))
                        });
                        push_renpy_entry(what, speaker, "dialogue", scene, seen, out);
                    }
                }
                "Menu" => {
                    if let Some(PickleVal::List(items)) =
                        state.as_ref().and_then(|st| st.dict_get("items"))
                    {
                        for item in items {
                            if let PickleVal::List(tuple) = item
                                && let Some(caption) = tuple.first().and_then(|v| v.as_str())
                            {
                                push_renpy_entry(
                                    caption,
                                    Some("Выбор".into()),
                                    "choice",
                                    scene,
                                    seen,
                                    out,
                                );
                            }
                            walk_rpyc_ast(item, scene, char_names, seen, out);
                        }
                    }
                }
                "Define" | "Default" => {
                    if let Some(varname) = state
                        .as_ref()
                        .and_then(|st| st.dict_get("varname"))
                        .and_then(|v| v.as_str())
                        && is_calendar_list_var(varname)
                        && let Some(code) = state.as_ref().and_then(|st| st.dict_get("code"))
                        && let Some(src) = py_str_from_pickle(code)
                            .or_else(|| {
                                if let PickleVal::Object { state: cst, .. } = code {
                                    pycode_source(cst.as_deref())
                                } else {
                                    None
                                }
                            })
                    {
                        extract_quoted_list_items(src, scene, seen, out);
                    }
                }
                "TranslateString" => {
                    if let Some(old_s) = state
                        .as_ref()
                        .and_then(|st| st.dict_get("old"))
                        .and_then(|v| v.as_str())
                    {
                        push_renpy_entry(old_s, None, "ui", scene, seen, out);
                    }
                }
                "PyExpr" => {
                    if let Some(PickleVal::Str(expr)) = args.first() {
                        extract_python_code_texts(expr, scene, char_names, seen, out);
                    }
                }
                "PyCode" => {
                    if let Some(src) = pycode_source(state.as_deref()) {
                        extract_python_code_texts(src, scene, char_names, seen, out);
                    }
                }
                "SLDisplayable" => {
                    if let Some(PickleVal::List(pos_args)) =
                        state.as_ref().and_then(|st| st.dict_get("positional"))
                    {
                        for pa in pos_args {
                            extract_sl_expr_value(pa, scene, seen, out);
                        }
                    }
                    if let Some(PickleVal::List(kw_args)) =
                        state.as_ref().and_then(|st| st.dict_get("keyword"))
                    {
                        for kv in kw_args {
                            if let PickleVal::List(pair) = kv
                                && pair.len() >= 2
                                && let Some(key) = pair[0].as_str()
                                && is_sl_display_kw(key)
                            {
                                extract_sl_expr_value(&pair[1], scene, seen, out);
                            }
                        }
                    }
                }
                _ => {}
            }
            for a in args {
                walk_rpyc_ast(a, scene, char_names, seen, out);
            }
            if let Some(st) = state {
                walk_rpyc_ast(st, scene, char_names, seen, out);
            }
        }
        _ => {}
    }
}

fn push_renpy_entry(
    text: &str,
    speaker: Option<String>,
    kind: &str,
    scene: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<ExtractedEntry>,
) {
    if !is_meaningful_text(text) {
        return;
    }
    if seen.insert(text.to_string()) {
        let idx = out.len();
        out.push(ExtractedEntry {
            id: format!("renpy:{idx}"),
            source: text.to_string(),
            speaker,
            kind: kind.into(),
            scene: scene.into(),
        });
    }
}

fn unescape_rpy_literal(raw: &str) -> String {
    raw.replace("\\\"", "\"")
        .replace("\\'", "'")
        .replace("\\n", "\n")
}

fn is_sl_display_kw(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "tooltip" | "title" | "caption" | "text" | "label" | "prompt" | "message" | "description" | "alt" | "hint"
    )
}

fn extract_sl_expr_value(
    val: &PickleVal,
    scene: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<ExtractedEntry>,
) {
    if let Some(s) = val.as_str() {
        push_renpy_entry(s, Some("Интерфейс".into()), "ui", scene, seen, out);
    } else if let PickleVal::Object { args, .. } = val
        && let Some(PickleVal::Str(expr)) = args.first()
    {
        let before = out.len();
        extract_gettext_calls(expr, scene, seen, out);
        if out.len() == before {
            let t = expr.trim();
            if ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
                && t.len() >= 2
            {
                let inner = unescape_rpy_literal(&t[1..t.len() - 1]);
                push_renpy_entry(&inner, Some("Интерфейс".into()), "ui", scene, seen, out);
            }
        }
    }
}

fn is_calendar_list_var(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "weekdays"
            | "weekdays_full"
            | "day_names"
            | "days_of_week"
            | "days"
            | "months"
            | "month_names"
            | "months_short"
            | "month_short"
            | "moment_of_day"
            | "times_of_day"
            | "time_names"
            | "time_periods"
            | "periods_of_day"
            | "seasons"
    )
}

fn py_str_from_pickle(val: &PickleVal) -> Option<&str> {
    match val {
        PickleVal::Str(s) => Some(s.as_str()),
        PickleVal::Object { cls, args, .. }
            if matches!(cls.as_ref(), PickleVal::Global(_, n) if n == "PyExpr") =>
        {
            args.first().and_then(|v| v.as_str())
        }
        _ => None,
    }
}

fn pycode_source(state: Option<&PickleVal>) -> Option<&str> {
    let st = state?;
    if let Some(src) = st.dict_get("source").and_then(py_str_from_pickle) {
        return Some(src);
    }
    if let PickleVal::List(items) = st
        && items.len() >= 3
        && let Some(src) = items.get(1).and_then(py_str_from_pickle)
    {
        return Some(src);
    }
    None
}

fn extract_quoted_list_items(
    src: &str,
    scene: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<ExtractedEntry>,
) {
    static LIST_STR_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = LIST_STR_RE.get_or_init(|| {
        Regex::new(r#"(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')"#).expect("list str regex")
    });
    for cap in re.captures_iter(src) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
            let text = unescape_rpy_literal(m.as_str());
            push_renpy_entry(&text, Some("Интерфейс".into()), "ui", scene, seen, out);
        }
    }
}

fn extract_gettext_calls(
    src: &str,
    scene: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<ExtractedEntry>,
) {
    static GETTEXT_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = GETTEXT_RE.get_or_init(|| {
        Regex::new(r#"(?:^|[^A-Za-z0-9_])__?\(\s*(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')\s*[,\)]"#)
            .expect("renpy gettext regex")
    });
    for cap in re.captures_iter(src) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
            let text = unescape_rpy_literal(m.as_str());
            push_renpy_entry(&text, Some("Интерфейс".into()), "ui", scene, seen, out);
        }
    }
}

fn extract_renpy_json_texts(
    src: &str,
    scene: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<ExtractedEntry>,
) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(src) else {
        return;
    };
    fn walk_json(
        v: &serde_json::Value,
        in_text_key: bool,
        scene: &str,
        seen: &mut HashSet<String>,
        out: &mut Vec<ExtractedEntry>,
        depth: usize,
    ) {
        if depth > 24 {
            return;
        }
        match v {
            serde_json::Value::String(s) if in_text_key => {
                push_renpy_entry(s, Some("Интерфейс".into()), "ui", scene, seen, out);
            }
            serde_json::Value::Array(arr) => {
                for item in arr {
                    walk_json(item, in_text_key, scene, seen, out, depth + 1);
                }
            }
            serde_json::Value::Object(map) => {
                for (k, child) in map {
                    let kl = k.to_ascii_lowercase();
                    let is_txt_k = matches!(
                        kl.as_str(),
                        "text"
                            | "dialogue"
                            | "dialog"
                            | "caption"
                            | "title"
                            | "name"
                            | "display_name"
                            | "fancy_name"
                            | "description"
                            | "desc"
                            | "quest_description"
                            | "hint"
                            | "tooltip"
                            | "prompt"
                            | "message"
                            | "label"
                            | "choice"
                            | "choices"
                            | "options"
                            | "lines"
                            | "strings"
                    );
                    walk_json(child, is_txt_k, scene, seen, out, depth + 1);
                }
            }
            _ => {}
        }
    }
    walk_json(&val, false, scene, seen, out, 0);
}

fn py_top_level_arg(args: &str, target_idx: usize) -> Option<&str> {
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut quote: Option<u8> = None;
    let mut escape = false;
    let mut start = 0usize;
    let mut cur_idx = 0usize;
    for (i, &b) in args.as_bytes().iter().enumerate() {
        if let Some(q) = quote {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => paren += 1,
            b')' => paren -= 1,
            b'[' => bracket += 1,
            b']' => bracket -= 1,
            b'{' => brace += 1,
            b'}' => brace -= 1,
            b',' if paren == 0 && bracket == 0 && brace == 0 => {
                if cur_idx == target_idx {
                    return Some(args[start..i].trim());
                }
                cur_idx += 1;
                start = i + 1;
            }
            _ => {}
        }
    }
    if cur_idx == target_idx {
        Some(args[start..].trim())
    } else {
        None
    }
}

fn split_py_top_level_plus(expr: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut quote: Option<u8> = None;
    let mut escape = false;
    let mut start = 0usize;
    let bytes = expr.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => paren += 1,
            b')' => paren -= 1,
            b'[' => bracket += 1,
            b']' => bracket -= 1,
            b'{' => brace += 1,
            b'}' => brace -= 1,
            b'+' if paren == 0 && bracket == 0 && brace == 0 => {
                parts.push(expr[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(expr[start..].trim());
    parts
}

fn unquote_py_str_operand(op: &str) -> Option<String> {
    let mut s = op.trim();
    if let Some(rest) = s.strip_prefix("_(").or_else(|| s.strip_prefix("__("))
        && let Some(inner) = rest.strip_suffix(')')
    {
        s = inner.trim();
    }
    if ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
        && s.len() >= 2
    {
        return Some(unescape_rpy_literal(&s[1..s.len() - 1]));
    }
    None
}

fn build_concat_template(expr: &str) -> Option<String> {
    let parts = split_py_top_level_plus(expr);
    if parts.len() < 2 {
        return None;
    }
    let mut out = String::new();
    let mut next_idx = 0usize;
    let mut last_was_ph = false;
    let mut in_open_tag = false;
    let mut has_expr = false;

    for p in parts {
        if p.is_empty() {
            continue;
        }
        if let Some(mut lit) = unquote_py_str_operand(p) {
            if in_open_tag && let Some(close_pos) = lit.find('}') {
                lit = lit[close_pos + 1..].to_string();
                in_open_tag = false;
            }
            if last_was_ph && lit.starts_with("{/") && let Some(end_tag) = lit.find('}') {
                lit = lit[end_tag + 1..].to_string();
            }
            // Strip partial trailing `{tag=` before dynamic color/tag expression
            let open_cnt = lit.matches('{').count();
            let close_cnt = lit.matches('}').count();
            if open_cnt > close_cnt
                && let Some(last_open) = lit.rfind('{')
            {
                lit.truncate(last_open);
                in_open_tag = true;
            }
            if !lit.is_empty() {
                out.push_str(&lit);
                last_was_ph = false;
            }
            if in_open_tag && !last_was_ph {
                out.push_str(&format!("{{{next_idx}}}"));
                next_idx += 1;
                last_was_ph = true;
                has_expr = true;
            }
        } else {
            has_expr = true;
            if !last_was_ph {
                out.push_str(&format!("{{{next_idx}}}"));
                next_idx += 1;
                last_was_ph = true;
            }
        }
    }
    if !has_expr || next_idx == 0 {
        return None;
    }
    static PH_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let ph_re = PH_RE.get_or_init(|| Regex::new(r"\{[0-9]+\}").unwrap());
    let static_only = ph_re.replace_all(&out, "");
    let alpha_cnt = static_only.chars().filter(|c| c.is_ascii_alphabetic()).count();
    if alpha_cnt < 4 || !is_meaningful_text(&static_only) {
        return None;
    }
    Some(out)
}

fn convert_fstring_to_template(raw_inner: &str) -> Option<String> {
    let text = unescape_rpy_literal(raw_inner);
    static FEXPR_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let fexpr_re = FEXPR_RE.get_or_init(|| Regex::new(r"\{([^{}\r\n]+)\}").unwrap());
    let mut idx = 0usize;
    let converted = fexpr_re
        .replace_all(&text, |caps: &regex::Captures<'_>| {
            let inner = caps[1].trim();
            // Keep Ren'Py style tags (`{b}`, `{color=#fff}`, `{/color}`) intact
            if inner.starts_with('/')
                || inner.contains('=')
                || matches!(inner, "b" | "i" | "u" | "s" | "plain" | "w" | "p" | "nw" | "fast")
            {
                caps[0].to_string()
            } else {
                let ph = format!("{{{idx}}}");
                idx += 1;
                ph
            }
        })
        .into_owned();
    if idx == 0 {
        return None;
    }
    let static_only = fexpr_re.replace_all(&converted, "");
    if static_only.chars().filter(|c| c.is_ascii_alphabetic()).count() < 4 || !is_meaningful_text(&static_only) {
        return None;
    }
    Some(converted)
}

fn extract_python_code_texts(
    src: &str,
    scene: &str,
    char_names: &HashMap<String, String>,
    seen: &mut HashSet<String>,
    out: &mut Vec<ExtractedEntry>,
) {
    static APPEND_CHOICE_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static APPEND_PREFIX_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static INLINE_MENU_LIST_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static MENU_TUPLE_ITEM_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static NARRATOR_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static RENPY_SAY_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static RENPY_NOTIFY_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static FANCY_NAME_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static ROOMS_REG_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static DISPLAY_META_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static JOB_NAME_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static ITEM_CTOR_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static CALL_EXPR_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static FSTRING_SITE_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    static PY_CAL_LIST_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();

    let append_choice_re = APPEND_CHOICE_RE.get_or_init(|| {
        Regex::new(
            r#"\b[A-Za-z_][A-Za-z0-9_]*\.append\(\s*\(\s*(?:__?\(\s*)?(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')\s*(?:\)\s*)?,"#,
        )
        .expect("append choice regex")
    });
    let append_prefix_re = APPEND_PREFIX_RE.get_or_init(|| {
        Regex::new(
            r#"\b[A-Za-z_][A-Za-z0-9_]*\.append\(\s*\(\s*(?:__?\(\s*)?(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')\s*\+\s*[^,\r\n]+,"#,
        )
        .expect("append prefix regex")
    });
    let inline_menu_list_re = INLINE_MENU_LIST_RE.get_or_init(|| {
        Regex::new(
            r#"(?s)(?:\b(?:choices|options|menu_options|menu_items|actions|buttons)\s*(?:\+=|=)\s*|\brenpy\.display_menu\(\s*)\[((?:[^\[\]]|\[[^\]]*\])+)\]"#,
        )
        .expect("inline menu list regex")
    });
    let menu_tuple_item_re = MENU_TUPLE_ITEM_RE.get_or_init(|| {
        Regex::new(r#"\(\s*(?:__?\(\s*)?(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')\s*(?:\)\s*)?,"#)
            .expect("menu tuple item regex")
    });
    let narrator_re = NARRATOR_RE.get_or_init(|| {
        Regex::new(
            r#"\bnarrator\(\s*(?:__?\(\s*)?(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')\s*(?:\)\s*)?[,\)]"#,
        )
        .expect("narrator regex")
    });
    let renpy_say_re = RENPY_SAY_RE.get_or_init(|| {
        Regex::new(
            r#"\brenpy\.say\(\s*([A-Za-z_][A-Za-z0-9_]*)\s*,\s*(?:__?\(\s*)?(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')\s*(?:\)\s*)?[,\)]"#,
        )
        .expect("renpy say regex")
    });
    let renpy_notify_re = RENPY_NOTIFY_RE.get_or_init(|| {
        Regex::new(
            r#"\brenpy\.notify\(\s*(?:__?\(\s*)?(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')\s*(?:\)\s*)?[,\)]"#,
        )
        .expect("renpy notify regex")
    });
    let fancy_name_re = FANCY_NAME_RE.get_or_init(|| {
        Regex::new(r#"(?m)\bfancy_name\s*=\s*(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')\s*(?:#|\r?\n|$|,|\))"#)
            .expect("fancy_name regex")
    });
    let rooms_reg_re = ROOMS_REG_RE.get_or_init(|| {
        Regex::new(
            r#"\._register\(\s*(?:"(?:[^"\\]|\\.)+"|'(?:[^'\\]|\\.)+')\s*,\s*(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')\s*[,\)]"#,
        )
        .expect("rooms register regex")
    });
    let display_meta_re = DISPLAY_META_RE.get_or_init(|| {
        Regex::new(
            r#"(?m)\b(?:(?:self\.)?(?:display_name|description|quest_description)|hint|tooltip|caption|prompt|message|confirm_text)\s*=\s*(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')\s*(?:#|\r?\n|$|,|\))"#,
        )
        .expect("display meta regex")
    });
    let job_name_re = JOB_NAME_RE.get_or_init(|| {
        Regex::new(r#"(?m)\bself\.name\s*=\s*(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')\s*(?:#|\r?\n|$)"#)
            .expect("job name regex")
    });
    let item_ctor_re = ITEM_CTOR_RE.get_or_init(|| {
        Regex::new(r#"\b[A-Za-z_][A-Za-z0-9_]*Item\(\s*(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')\s*[,\)]"#)
            .expect("item ctor regex")
    });
    let call_expr_re = CALL_EXPR_RE.get_or_init(|| {
        Regex::new(
            r#"(?m)\b(renpy\.notify|renpy\.say|narrator|[A-Za-z_][A-Za-z0-9_]*\.append)\(([^\r\n]+)\)"#,
        )
        .expect("concat call regex")
    });
    let fstring_site_re = FSTRING_SITE_RE.get_or_init(|| {
        Regex::new(
            r#"(?:\b(?:renpy\.notify|narrator|[A-Za-z_][A-Za-z0-9_]*\.append)\(\s*\(?|\brenpy\.say\(\s*[^,\r\n]+,\s*|\b(?:tooltip|caption|title|message|prompt|description|quest_description|hint)\s*=\s*)f(?:"((?:[^"\\]|\\.)+)"|'((?:[^'\\]|\\.)+)')"#,
        )
        .expect("fstring regex")
    });
    let py_cal_list_re = PY_CAL_LIST_RE.get_or_init(|| {
        Regex::new(
            r#"(?m)^\s*(?:define\s+|default\s+|store\.)?(weekdays|weekdays_full|day_names|days_of_week|days|months|month_names|months_short|month_short|moment_of_day|times_of_day|time_names|time_periods|periods_of_day|seasons)\s*=\s*\[([^\]\r\n]+)\]"#,
        )
        .expect("py cal list regex")
    });

    extract_gettext_calls(src, scene, seen, out);

    for cap in py_cal_list_re.captures_iter(src) {
        if let Some(body) = cap.get(2) {
            extract_quoted_list_items(body.as_str(), scene, seen, out);
        }
    }
    for cap in append_choice_re.captures_iter(src) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
            let text = unescape_rpy_literal(m.as_str());
            push_renpy_entry(&text, Some("Выбор".into()), "choice", scene, seen, out);
        }
    }
    for cap in append_prefix_re.captures_iter(src) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
            let raw = unescape_rpy_literal(m.as_str());
            let clean = raw.split('{').next().unwrap_or(&raw).trim();
            if clean.chars().filter(|c| c.is_alphabetic()).count() >= 3 {
                push_renpy_entry(clean, Some("Выбор".into()), "choice", scene, seen, out);
            }
        }
    }
    for cap in inline_menu_list_re.captures_iter(src) {
        if let Some(list_body) = cap.get(1) {
            for icap in menu_tuple_item_re.captures_iter(list_body.as_str()) {
                if let Some(m) = icap.get(1).or_else(|| icap.get(2)) {
                    let text = unescape_rpy_literal(m.as_str());
                    push_renpy_entry(&text, Some("Выбор".into()), "choice", scene, seen, out);
                }
            }
        }
    }
    for cap in narrator_re.captures_iter(src) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
            let text = unescape_rpy_literal(m.as_str());
            push_renpy_entry(&text, None, "dialogue", scene, seen, out);
        }
    }
    for cap in renpy_say_re.captures_iter(src) {
        let who = &cap[1];
        let speaker = if who == "None" || who == "narrator" {
            None
        } else {
            Some(
                char_names
                    .get(who)
                    .cloned()
                    .unwrap_or_else(|| normalize_renpy_speaker(who)),
            )
        };
        if let Some(m) = cap.get(2).or_else(|| cap.get(3)) {
            let text = unescape_rpy_literal(m.as_str());
            push_renpy_entry(&text, speaker, "dialogue", scene, seen, out);
        }
    }
    for cap in renpy_notify_re.captures_iter(src) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
            let text = unescape_rpy_literal(m.as_str());
            push_renpy_entry(&text, Some("Интерфейс".into()), "ui", scene, seen, out);
        }
    }
    for cap in call_expr_re.captures_iter(src) {
        let callee = &cap[1];
        let args = &cap[2];
        if !args.contains('+') {
            continue;
        }
        let target_expr = if callee == "renpy.say" {
            py_top_level_arg(args, 1).unwrap_or("")
        } else if callee.ends_with(".append") {
            let trimmed = args.trim();
            if let Some(inner) = trimmed.strip_prefix('(') {
                let inner_no_close = inner.strip_suffix(')').unwrap_or(inner);
                py_top_level_arg(inner_no_close, 0).unwrap_or("")
            } else {
                ""
            }
        } else {
            py_top_level_arg(args, 0).unwrap_or("")
        };
        if let Some(tpl) = build_concat_template(target_expr) {
            let (spk, kind) = if callee.ends_with(".append") {
                (Some("Выбор".into()), "choice")
            } else if callee == "renpy.notify" {
                (Some("Интерфейс".into()), "ui")
            } else {
                (None, "dialogue")
            };
            push_renpy_entry(&tpl, spk, kind, scene, seen, out);
        }
    }
    for cap in fstring_site_re.captures_iter(src) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2))
            && let Some(tpl) = convert_fstring_to_template(m.as_str())
        {
            push_renpy_entry(&tpl, Some("Интерфейс".into()), "ui", scene, seen, out);
        }
    }
    for cap in fancy_name_re.captures_iter(src) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
            let text = unescape_rpy_literal(m.as_str());
            push_renpy_entry(&text, Some("Интерфейс".into()), "ui", scene, seen, out);
        }
    }
    for cap in rooms_reg_re.captures_iter(src) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
            let text = unescape_rpy_literal(m.as_str());
            push_renpy_entry(&text, Some("Интерфейс".into()), "ui", scene, seen, out);
        }
    }
    for cap in display_meta_re.captures_iter(src) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
            let text = unescape_rpy_literal(m.as_str());
            push_renpy_entry(&text, Some("Интерфейс".into()), "ui", scene, seen, out);
        }
    }
    if src.contains("(Job)") {
        for cap in job_name_re.captures_iter(src) {
            if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
                let text = unescape_rpy_literal(m.as_str());
                push_renpy_entry(&text, Some("Интерфейс".into()), "ui", scene, seen, out);
            }
        }
    }
    for cap in item_ctor_re.captures_iter(src) {
        if let Some(m) = cap.get(1).or_else(|| cap.get(2)) {
            let text = unescape_rpy_literal(m.as_str());
            push_renpy_entry(&text, Some("Интерфейс".into()), "ui", scene, seen, out);
        }
    }
}

fn parse_rpy_characters(src: &str, char_names: &mut HashMap<String, String>) {
    static CHAR_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = CHAR_RE.get_or_init(|| {
        Regex::new(
            r#"(?m)^\s*(?:define\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*Character\s*\(\s*(?:"([^"\\]*(?:\\.[^"\\]*)*)"|'([^'\\]*(?:\\.[^'\\]*)*)')"#,
        )
        .expect("rpy Character regex")
    });
    for cap in re.captures_iter(src) {
        let Some(raw) = cap.get(2).or_else(|| cap.get(3)).map(|m| m.as_str()) else {
            continue;
        };
        let unescaped = raw.replace("\\\"", "\"").replace("\\'", "'");
        char_names.insert(cap[1].to_string(), normalize_renpy_speaker(&unescaped));
    }
}

fn extract_rpy_source(
    src: &str,
    scene: &str,
    char_names: &HashMap<String, String>,
    seen: &mut HashSet<String>,
    out: &mut Vec<ExtractedEntry>,
) {
    const NON_DIALOGUE_KEYWORDS: &[&str] = &[
        "voice", "play", "queue", "stop", "scene", "show", "hide", "image", "define", "default",
        "style", "style_prefix", "style_group", "size_group", "focus", "group", "id", "variant",
        "layout", "scrollbars", "font", "background", "foreground", "idle", "hover", "insensitive",
        "selected_idle", "selected_hover", "idle_background", "hover_background",
        "insensitive_background", "selected_background", "action", "hovered", "unhovered",
        "clicked", "activate_sound", "hover_sound", "sound", "music", "audio", "add", "tag", "use",
        "at", "key", "keysym", "cursor", "icon", "mouse", "child", "mask", "thumb", "base_bar",
        "left_bar", "right_bar", "top_bar", "bottom_bar", "pass", "return", "call", "jump",
        "pause", "with", "from", "import", "as", "if", "elif", "else", "while", "for", "python",
        "init", "screen", "transform", "translate", "renpy", "focus_mask", "area", "pos", "align",
        "anchor",
    ];
    let dlg_re = Regex::new(
        r#"(?m)^[ \t]+(?:([A-Za-z_][A-Za-z0-9_]*)[ \t]+)?\"((?:[^\"\\]|\\.)+)\"[ \t]*(?:#[^\r\n]*)?$"#,
    )
    .unwrap();
    for cap in dlg_re.captures_iter(src) {
        let kw = cap.get(1).map(|m| m.as_str());
        if let Some(w) = kw
            && NON_DIALOGUE_KEYWORDS.contains(&w.to_ascii_lowercase().as_str())
        {
            continue;
        }
        let is_ui_kw = kw.is_some_and(|w| matches!(w.to_ascii_lowercase().as_str(), "text" | "label" | "textbutton" | "tooltip"));
        let (who, kind) = if is_ui_kw {
            (Some("Интерфейс".to_string()), "ui")
        } else {
            let spk = kw.map(|w| {
                char_names
                    .get(w)
                    .cloned()
                    .unwrap_or_else(|| normalize_renpy_speaker(w))
            });
            (spk, "dialogue")
        };
        let text = unescape_rpy_literal(&cap[2]);
        push_renpy_entry(&text, who, kind, scene, seen, out);
    }

    let menu_re = Regex::new(
        r#"(?m)^[ \t]+\"((?:[^\"\\]|\\.)+)\"(?:[ \t]+if[ \t]+[^:\r\n]+)?\s*:[ \t]*(?:#[^\r\n]*)?$"#,
    )
    .unwrap();
    for cap in menu_re.captures_iter(src) {
        let text = unescape_rpy_literal(&cap[1]);
        push_renpy_entry(&text, Some("Выбор".into()), "choice", scene, seen, out);
    }

    let ui_stmt_re = Regex::new(
        r#"(?m)^[ \t]*(?:text|textbutton|label|tooltip)[ \t]+\"((?:[^\"\\]|\\.)+)\""#,
    )
    .unwrap();
    for cap in ui_stmt_re.captures_iter(src) {
        let text = unescape_rpy_literal(&cap[1]);
        push_renpy_entry(&text, Some("Интерфейс".into()), "ui", scene, seen, out);
    }

    extract_python_code_texts(src, scene, char_names, seen, out);

    let cal_list_re = Regex::new(
        r#"(?m)^\s*(?:define\s+|default\s+)?(weekdays|day_names|months|month_names|moment_of_day|times_of_day|time_names|seasons)\s*=\s*\[([^\]\r\n]+)\]"#,
    )
    .unwrap();
    for cap in cal_list_re.captures_iter(src) {
        if let Some(body) = cap.get(2) {
            extract_quoted_list_items(body.as_str(), scene, seen, out);
        }
    }
}

/// Ren'Py `Preference(name, value)` keys and other engine identifiers are not displayable
/// text. Translating them breaks the engine (e.g. `Preference("font transform", ...)`).
/// This returns true for strings that must never be sent to the translation table.
pub fn is_renpy_internal_key(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    // Keys are pure ASCII lowercase words (possibly space separated), never with Cyrillic or punctuation.
    if !t.chars().all(|c| c.is_ascii_lowercase() || c == ' ') {
        return false;
    }
    const KEYS: &[&str] = &[
        "font transform", "font size", "font line spacing", "text size", "text speed",
        "text width", "text height", "auto-forward time", "auto-forward after click",
        "auto-forward", "begin skipping", "skip unseen text", "skip after choices",
        "skip transitions", "rollback side", "gl powersave", "gl framerate", "gl tearing",
        "renderer menu", "accessibility menu", "high contrast text", "system cursor",
        "self voicing", "self voicing volume drop", "clipboard voicing", "debug voicing",
        "emphasize audio", "video sprites", "show empty window", "automatic move",
        "wait for voice", "voice sustain", "voice volume", "music volume", "sound volume",
        "mute all", "audio when minimized", "after choices", "empty slot",
        "vertical scroll", "horizontal scroll", "joystick", "joystick...",
        "transition", "transitions", "display", "viewport", "skip", "mute", "menu",
        "default", "opendyslexic", "dejavu sans", "language",
    ];
    KEYS.iter().any(|k| *k == t)
}

/// Sanitize translated Ren'Py line against broken `[а]` gender markers and `[имя]` artifacts.
fn clean_renpy_string(src: &str, dst: &str) -> String {
    let mut res = dst.to_string();
    if res.contains("[имя]") || res.contains("[Имя]") {
        let rep = if src.contains("[name]") { "[name]" } else { "" };
        res = res.replace("[имя]", rep).replace("[Имя]", rep);
    }
    let bracket_cyr = Regex::new(r"\[([\u{0400}-\u{04ff}]{1,4})\]").unwrap();
    bracket_cyr.replace_all(&res, "($1)").into_owned()
}

pub fn inject_renpy(
    game_dir: &Path,
    pairs: &[(String, String)],
    backup_root: Option<&Path>,
) -> Result<InjectionOutcome> {
    let game_sub = game_dir.join("game");
    if !game_sub.is_dir() {
        bail!("Папка game/ не найдена в {}", game_dir.display());
    }

    let mut table: HashMap<String, String> = HashMap::new();
    let tag_re = Regex::new(r"\{[^}]*\}").unwrap();
    for (src, dst) in pairs {
        if dst.trim().is_empty() {
            continue;
        }
        // Never translate engine-internal keys (Preference(...) etc.): Ren'Py matches them
        // by exact string, so a translated key breaks the engine at startup.
        if is_renpy_internal_key(src) {
            continue;
        }
        let cleaned = clean_renpy_string(src, dst);
        table.insert(src.clone(), cleaned.clone());
        let src_trim = src.trim().to_string();
        if !is_renpy_internal_key(&src_trim) {
            table.entry(src_trim).or_insert_with(|| cleaned.clone());
        }
        let src_notag = tag_re.replace_all(src, "").trim().to_string();
        let dst_notag = tag_re.replace_all(&cleaned, "").trim().to_string();
        if !src_notag.is_empty() && !dst_notag.is_empty() && !is_renpy_internal_key(&src_notag) {
            table.entry(src_notag).or_insert(dst_notag);
        }
    }

    let tl_json_path = game_sub.join("kotodama_tl.json");
    let hook_path = game_sub.join("zz_kotodama.rpy");
    let missed_path = game_sub.join("kotodama_missed.json");
    let mut files_added = Vec::new();
    let mut files_modified = Vec::new();
    let tl_existed = tl_json_path.is_file();
    if tl_existed {
        crate::unity::journal_modified_file(backup_root, game_dir, &tl_json_path)?;
        files_modified.push(tl_json_path.display().to_string());
    } else {
        crate::unity::journal_added_file(backup_root, game_dir, &tl_json_path)?;
        files_added.push("game/kotodama_tl.json".into());
    }
    let hook_existed = hook_path.is_file();
    if hook_existed {
        crate::unity::journal_modified_file(backup_root, game_dir, &hook_path)?;
        files_modified.push(hook_path.display().to_string());
    } else {
        crate::unity::journal_added_file(backup_root, game_dir, &hook_path)?;
        files_added.push("game/zz_kotodama.rpy".into());
    }
    let missed_existed = missed_path.is_file();
    if missed_existed {
        // The hook's runtime data is modified or removed below; keep it recoverable.
        crate::unity::journal_modified_file(backup_root, game_dir, &missed_path)?;
        files_modified.push(missed_path.display().to_string());
    }

    fs::write(&tl_json_path, serde_json::to_string_pretty(&table)?)?;
    if missed_path.is_file()
        && let Ok(raw_m) = fs::read_to_string(&missed_path)
        && let Ok(list) = serde_json::from_str::<Vec<String>>(&raw_m)
    {
        let remaining: Vec<String> = list
            .into_iter()
            .filter(|s| !table.contains_key(s) && !table.contains_key(s.trim()))
            .collect();
        if remaining.is_empty() {
            let _ = fs::remove_file(&missed_path);
        } else if let Ok(json_rem) = serde_json::to_string_pretty(&remaining) {
            let _ = fs::write(&missed_path, json_rem);
        }
    }

    let hook_script = r##"# Локализация Kotodama (言霊) by First_Unknown
init -999 python:
    import json, re as _ru_re, os, io, time as _ru_time, atexit as _ru_atexit
    try:
        _ru_str_types = (str, unicode)
    except NameError:
        _ru_str_types = (str,)

    def _ru_is_text(s):
        return isinstance(s, _ru_str_types) and bool(s)

    _ru_tl = {}
    _ru_on = [True]
    _ru_tl_file = os.path.join(config.gamedir, "kotodama_tl.json")
    if os.path.isfile(_ru_tl_file):
        try:
            with io.open(_ru_tl_file, "r", encoding="utf-8") as _f:
                _ru_tl = json.load(_f)
        except Exception:
            _ru_tl = {}

    _ru_skip_pref = set(["the", "not", "yes", "and", "but", "for", "you", "one", "two", "all", "are", "was", "has", "can", "now"])
    _ru_skip_exts = (".png", ".jpg", ".jpeg", ".webp", ".gif", ".ogg", ".mp3", ".wav", ".opus", ".webm", ".mp4", ".rpyc", ".rpy", ".rpa", ".ttf", ".otf", ".json", ".py", ".js", ".css")
    _ru_skip_upper = set(["HP", "MP", "TP", "SP", "XP", "EXP", "LV", "LVL", "ID", "UI", "AP", "DP", "FPS", "URL", "RGB", "RGBA", "WIP", "TBD", "AM", "PM"])

    # Ren'Py Preference(...) keys and other engine identifiers: never translate.
    _ru_internal_keys = set([
        "font transform", "font size", "font line spacing", "text size", "text speed",
        "text width", "text height", "auto-forward time", "auto-forward after click",
        "auto-forward", "begin skipping", "skip unseen text", "skip after choices",
        "skip transitions", "rollback side", "gl powersave", "gl framerate", "gl tearing",
        "renderer menu", "accessibility menu", "high contrast text", "system cursor",
        "self voicing", "self voicing volume drop", "clipboard voicing", "debug voicing",
        "emphasize audio", "video sprites", "show empty window", "automatic move",
        "wait for voice", "voice sustain", "voice volume", "music volume", "sound volume",
        "mute all", "audio when minimized", "after choices", "empty slot",
        "vertical scroll", "horizontal scroll", "joystick", "joystick...",
        "transition", "transitions", "display", "viewport", "skip", "mute", "menu",
        "default", "opendyslexic", "dejavu sans", "language",
    ])

    def _ru_internal_key(s):
        if not s or s != s.lower():
            return False
        for ch in s:
            if (ch < 'a' or ch > 'z') and ch != ' ':
                return False
        return s in _ru_internal_keys

    _ru_missed_file = os.path.join(config.gamedir, "kotodama_missed.json")
    _ru_missed_list = []
    _ru_missed_set = set()
    _ru_missed_checked = set()
    _ru_missed_dirty = [0]
    _ru_missed_last_flush = [_ru_time.time()]
    if os.path.isfile(_ru_missed_file):
        try:
            if os.path.getsize(_ru_missed_file) <= 512 * 1024:
                with io.open(_ru_missed_file, "r", encoding="utf-8") as _mf:
                    _loaded = json.load(_mf)
                    if isinstance(_loaded, list):
                        for _ms in _loaded[:2000]:
                            if _ru_is_text(_ms) and _ms not in _ru_missed_set:
                                _ru_missed_set.add(_ms)
                                _ru_missed_list.append(_ms)
        except Exception:
            pass

    def _ru_flush_missed():
        if _ru_missed_dirty[0] <= 0:
            return
        try:
            tmp = _ru_missed_file + ".tmp"
            with io.open(tmp, "w", encoding="utf-8") as _wf:
                data = json.dumps(_ru_missed_list, ensure_ascii=False, indent=2)
                try:
                    _wf.write(unicode(data))
                except NameError:
                    _wf.write(data)
            try:
                os.replace(tmp, _ru_missed_file)
            except Exception:
                if os.path.isfile(_ru_missed_file):
                    os.remove(_ru_missed_file)
                os.rename(tmp, _ru_missed_file)
            _ru_missed_dirty[0] = 0
            _ru_missed_last_flush[0] = _ru_time.time()
        except Exception:
            pass

    try:
        _ru_atexit.register(_ru_flush_missed)
    except Exception:
        pass

    def _ru_record_missed(s):
        if len(_ru_missed_list) >= 2000 or not _ru_on[0]:
            return
        if s in _ru_missed_set or s in _ru_missed_checked:
            return
        if len(_ru_missed_checked) > 6000:
            _ru_missed_checked.clear()
        _ru_missed_checked.add(s)
        st = s.strip()
        if len(st) < 2 or len(st) > 400 or st.count("\n") > 3:
            return
        low = st.lower()
        if low.startswith(("http://", "https://", "audio/", "images/", "gui/", "fonts/", "movies/")):
            return
        if low.startswith("#") and len(low) <= 9:
            return
        for ext in _ru_skip_exts:
            if low.endswith(ext):
                return
        plain = _ru_re.sub(r'\{[^}]*\}', '', st)
        plain = _ru_re.sub(r'\[[^\]\n]+\]', '', plain).strip()
        if len(plain) < 2 or not _ru_re.search(r'[A-Za-z]{2,}', plain):
            return
        if not (" " in plain) and ("_" in plain or _ru_re.search(r'[a-z][A-Z]', plain)):
            return
        if plain.upper() in _ru_skip_upper:
            return
        cyr_cnt = len(_ru_re.findall(u'[\u0400-\u04ff]', plain))
        lat_cnt = len(_ru_re.findall(r'[A-Za-z]', plain))
        if cyr_cnt > lat_cnt * 2 and lat_cnt < 4:
            return
        _ru_missed_set.add(s)
        _ru_missed_list.append(s)
        _ru_missed_dirty[0] += 1
        now = _ru_time.time()
        if _ru_missed_dirty[0] >= 10 or (now - _ru_missed_last_flush[0]) >= 5.0:
            _ru_flush_missed()

    _ru_tpl_tok_re = _ru_re.compile(r'(\{[0-3]\}|%[sd]|%\.\d+f)')
    _ru_tpls = []

    def _ru_compile_templates():
        raw_list = []
        for _k, _v in _ru_tl.items():
            if not _ru_is_text(_k) or not _ru_is_text(_v) or len(_k) < 5 or len(_k) > 160:
                continue
            if not _ru_tpl_tok_re.search(_k):
                continue
            parts = _ru_tpl_tok_re.split(_k)
            static_text = "".join(parts[i] for i in range(0, len(parts), 2))
            if len(_ru_re.findall(r'[A-Za-z]', static_text)) < 4:
                continue
            rx_parts = ["^"]
            ph_specs = []
            for idx_p, part in enumerate(parts):
                if idx_p % 2 == 0:
                    rx_parts.append(_ru_re.escape(part))
                else:
                    is_last = (idx_p == len(parts) - 1) or (idx_p == len(parts) - 2 and parts[-1] == "")
                    if part == "%d":
                        rx_parts.append(r"(-?\d+)")
                        ph_specs.append(("num", part))
                    elif part.startswith("%."):
                        rx_parts.append(r"(-?\d+(?:\.\d+)?)")
                        ph_specs.append(("num", part))
                    elif is_last:
                        rx_parts.append(r"(.+)")
                        ph_specs.append(("str", part))
                    else:
                        rx_parts.append(r"(.+?)")
                        ph_specs.append(("str", part))
            rx_parts.append("$")
            ends_punct = _k.rstrip().endswith((".", "!", "?"))
            try:
                cre = _ru_re.compile("".join(rx_parts))
                raw_list.append((len(static_text.strip()), cre, ph_specs, _v, ends_punct))
            except Exception:
                pass
        raw_list.sort(key=lambda x: -x[0])
        _ru_tpls.extend((x[1], x[2], x[3], x[4]) for x in raw_list)

    _ru_compile_templates()

    def _ru_lookup_simple(s):
        t = _ru_tl.get(s)
        if t is not None:
            return t
        st = s.strip()
        if st:
            t = _ru_tl.get(st)
            if t is not None:
                lead = s[:len(s) - len(s.lstrip())]
                trail = s[len(s.rstrip()):]
                if lead and not t.startswith(lead):
                    t = lead + t
                if trail and not t.endswith(trail):
                    t = t + trail
                return t
        return None

    def _ru_lookup_template(s, depth=0):
        if depth > 3 or not _ru_tpls or not _ru_is_text(s) or len(s) > 220 or "\n" in s:
            return None
        s_ends_punct = s.rstrip().endswith((".", "!", "?"))
        for cre, ph_specs, dst_tpl, tpl_ends_punct in _ru_tpls:
            if s_ends_punct and not tpl_ends_punct:
                continue
            m = cre.match(s)
            if not m:
                continue
            groups = m.groups()
            if len(groups) != len(ph_specs):
                continue
            resolved = []
            for idx_g, (kind_p, tok_p) in enumerate(ph_specs):
                val = groups[idx_g]
                if kind_p == "str":
                    tr_val = _ru_lookup_inner(val, depth + 1)
                    resolved.append((tok_p, tr_val if tr_val is not None else val))
                else:
                    resolved.append((tok_p, val))
            out = dst_tpl
            seq_idx = 0
            for idx_g, (tok_p, rep_val) in enumerate(resolved):
                if tok_p.startswith("{") and tok_p in out:
                    out = out.replace(tok_p, rep_val)
                elif tok_p in out:
                    out = out.replace(tok_p, rep_val, 1)
                elif ("{" + str(idx_g) + "}") in out:
                    out = out.replace("{" + str(idx_g) + "}", rep_val)
                seq_idx += 1
            return out
        return None

    def _ru_lookup_dynamic(s, depth=0):
        if depth > 4 or not s or len(s) > 180:
            return None
        wm = _ru_re.match(r'^(\{([A-Za-z_]+)(?:=[^}]*)?\})(.*)(\{/[A-Za-z_]+\})$', s, _ru_re.S)
        if wm and wm.group(4) == "{/" + wm.group(2) + "}":
            tname = wm.group(2)
            close_pat = "{/" + tname + "}"
            depth_bal = 1
            for tok in _ru_re.findall(r'\{/?' + tname + r'(?:=[^}]*)?\}', wm.group(3)):
                depth_bal += -1 if tok == close_pat else 1
                if depth_bal <= 0:
                    depth_bal = -1
                    break
            if depth_bal == 1:
                inner_tr = _ru_lookup_inner(wm.group(3), depth + 1)
                if inner_tr is not None:
                    return wm.group(1) + inner_tr + wm.group(4)
        plain_check = _ru_re.sub(r'\{[^}]*\}', '', s).strip()
        if not _ru_re.search(r'[A-Za-z]', plain_check):
            return None
        if plain_check.endswith((".", "!", "?")):
            return None
        if " - " in s:
            parts = s.split(" - ")
            new_parts = []
            changed = False
            for p in parts:
                pt = _ru_lookup_inner(p, depth + 1)
                if pt is not None:
                    new_parts.append(pt)
                    changed = True
                else:
                    new_parts.append(p)
            if changed:
                return " - ".join(new_parts)
        pm = _ru_re.match(r'^(.+?)\s*\(([^()]+)\)$', s)
        if pm:
            h_orig, n_orig = pm.group(1), pm.group(2)
            h_tr = _ru_lookup_inner(h_orig, depth + 1)
            n_tr = _ru_lookup_inner(n_orig, depth + 1)
            if h_tr is not None and (n_tr is not None or not _ru_re.search(r'[A-Za-z]{2,}', n_orig)):
                return h_tr + " (" + (n_tr if n_tr is not None else n_orig) + ")"
            if h_tr is not None and len(n_orig.strip().split(" ")) == 1:
                return h_tr + " (" + n_orig + ")"
        if "{" in s:
            tokens = _ru_re.split(r'(\{[^}]+\})', s)
            out = []
            changed = False
            for tok in tokens:
                if not tok or (tok.startswith("{") and tok.endswith("}")):
                    out.append(tok)
                    continue
                lead = tok[:len(tok) - len(tok.lstrip())]
                trail = tok[len(tok.rstrip()):]
                core = tok.strip()
                tr = _ru_lookup_inner(core, depth + 1) if (len(core) >= 2 and core.lower() not in _ru_skip_pref) else None
                if tr is not None:
                    out.append(lead + tr + trail)
                    changed = True
                else:
                    out.append(tok)
            if changed:
                return "".join(out)
        if ", " in s:
            parts = s.split(", ")
            new_parts = []
            hits = 0
            digits_or_hits = 0
            for p in parts:
                ps = p.strip()
                pt = _ru_lookup_simple(ps)
                if pt is not None:
                    new_parts.append(pt)
                    hits += 1
                    digits_or_hits += 1
                    continue
                dm = _ru_re.match(r'^([A-Za-z]+)\s+(\d+.*)$', ps)
                if dm:
                    wt = _ru_lookup_simple(dm.group(1))
                    if wt is not None:
                        new_parts.append(wt + " " + dm.group(2))
                        hits += 1
                        digits_or_hits += 1
                        continue
                if ps.isdigit():
                    digits_or_hits += 1
                new_parts.append(p)
            if hits >= 2 or (hits >= 1 and digits_or_hits == len(parts)):
                return ", ".join(new_parts)
        dm_single = _ru_re.match(r'^([A-Za-z]{3,})\s+(\d+.*)$', s.strip())
        if dm_single:
            wt = _ru_lookup_simple(dm_single.group(1))
            if wt is not None:
                return wt + " " + dm_single.group(2)
        words = s.strip().split(" ")
        if 2 <= len(words) <= 6:
            for k in (2, 1):
                if len(words) > k:
                    pref = " ".join(words[:k])
                    rest = " ".join(words[k:])
                    pt_space = _ru_tl.get(pref + " ")
                    pt = pt_space if pt_space is not None else _ru_tl.get(pref)
                    if pt is not None and (k >= 2 or (len(pref) >= 3 and pref.lower() not in _ru_skip_pref)):
                        rt = _ru_lookup_inner(rest, depth + 1)
                        is_single_name = len(words) - k == 1 and rest[:1].isupper()
                        if rt is not None or pt_space is not None or is_single_name:
                            return pt.rstrip() + " " + (rt if rt is not None else rest)
            for k in range(len(words) - 1, 0, -1):
                suf = " ".join(words[-k:])
                pref = " ".join(words[:-k])
                if len(suf) >= 4 and not _ru_re.search(r'[A-Za-z]', pref):
                    st = _ru_lookup_inner(suf, depth + 1)
                    if st is not None:
                        return pref + " " + st
        return None

    def _ru_lookup_inner(s, depth=0):
        t = _ru_lookup_simple(s)
        if t is not None:
            return t
        tt = _ru_lookup_template(s, depth)
        if tt is not None:
            return tt
        return _ru_lookup_dynamic(s, depth)

    def _ru_lookup(s):
        if not s or not hasattr(s, "strip"):
            return s
        st = s.strip()
        if _ru_internal_key(st):
            return s
        t = _ru_lookup_simple(s)
        if t is not None:
            return t
        tt = _ru_lookup_template(s, 0)
        if tt is not None:
            return tt
        dyn = _ru_lookup_dynamic(s, 0)
        if dyn is not None:
            return dyn
        clean = _ru_re.sub(r"\{[^}]*\}", "", s).strip()
        t = _ru_tl.get(clean)
        if t is not None:
            return t
        _ru_record_missed(s)
        return s

    def _ru_say(s):
        if not _ru_on[0] or not s:
            return s
        return _ru_lookup(s)

    config.say_menu_text_filter = _ru_say

    _ru_orig_translate_string = None
    if hasattr(renpy, "translation") and hasattr(renpy.translation, "translate_string"):
        _ru_orig_translate_string = renpy.translation.translate_string

    def _ru_translate_string(s, *args, **kwargs):
        base = _ru_orig_translate_string(s, *args, **kwargs) if _ru_orig_translate_string else s
        if not _ru_on[0] or not base:
            return base
        return _ru_lookup(base)

    try:
        if hasattr(renpy, "translation"):
            renpy.translation.translate_string = _ru_translate_string
        if hasattr(renpy, "exports") and hasattr(renpy.exports, "translate_string"):
            renpy.exports.translate_string = _ru_translate_string
        renpy.store.__ = _ru_translate_string
        renpy.store._ = lambda s: _ru_lookup(s) if (_ru_on[0] and s) else s
        if hasattr(renpy, "minstore"):
            renpy.minstore.__ = _ru_translate_string
    except Exception:
        pass

    try:
        if hasattr(renpy, "notify"):
            _ru_orig_notify = renpy.notify
            def _ru_notify(msg, *args, **kwargs):
                if _ru_on[0] and _ru_is_text(msg):
                    msg = _ru_lookup(msg)
                return _ru_orig_notify(msg, *args, **kwargs)
            renpy.notify = _ru_notify
            if hasattr(renpy, "exports") and hasattr(renpy.exports, "notify"):
                renpy.exports.notify = _ru_notify
    except Exception:
        pass

    _ru_replace_text = None
    if hasattr(config, "replace_text"):
        _ru_orig_replace = config.replace_text
        def _ru_replace_text(s):
            base = _ru_orig_replace(s) if _ru_orig_replace else s
            return _ru_lookup(base) if _ru_on[0] else base
        config.replace_text = _ru_replace_text

    def _ru_toggle_lang():
        _ru_on[0] = not _ru_on[0]
        renpy.restart_interaction()

    config.underlay.append(renpy.Keymap(alt_K_t=_ru_toggle_lang))

init 999 python:
    if hasattr(config, "replace_text") and config.replace_text is not _ru_replace_text:
        _ru_late_orig_replace = config.replace_text
        def _ru_late_replace_text(s):
            base = _ru_late_orig_replace(s) if _ru_late_orig_replace else s
            return _ru_lookup(base) if _ru_on[0] else base
        config.replace_text = _ru_late_replace_text
"##;
    fs::write(&hook_path, hook_script)?;

    Ok(InjectionOutcome {
        files_modified,
        files_added,
        warnings: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pickle_vm_decodes_basic_dict_and_strings() {
        // Protocol 2: } (empty dict) ( U 'a' U 'b' u .
        let pkl = [0x80, 0x02, b'}', b'(', b'U', 1, b'a', b'U', 1, b'b', b'u', b'.'];
        let val = decode_pickle(&pkl).expect("decode pickle");
        assert_eq!(val.dict_get("a").and_then(|v| v.as_str()), Some("b"));
    }

    #[test]
    fn pickle_vm_memo_preserves_populated_containers() {
        // Protocol 2: empty list memoized BEFORE APPENDS (`e`), then retrieved via `h`!
        // ] q 0 ( K 7 K 9 e h 0 a . -> [[7, 9]]? Let's put ] q 0 inside outer list:
        // [empty list memo 0 populated later]: ( ] q 0 ( K 1 K 2 e 0 h 0 t .
        let pkl = [
            0x80, 0x02,
            b'}', b'q', 0,          // empty dict memo[0]
            b'(', b'U', 1, b'k', b'K', 42, b'u', // populate memo[0] after memoizing
            b'0',                   // pop
            b'h', 0,                // recall memo[0]
            b'.',
        ];
        let val = decode_pickle(&pkl).expect("memo dict");
        assert_eq!(val.dict_get("k").and_then(|v| v.as_i64()), Some(42));
    }

    #[test]
    fn clean_renpy_string_restores_name_before_cyrillic_parens() {
        let out = clean_renpy_string("Hello, [name]!", "Привет, [имя]!");
        assert_eq!(out, "Привет, [name]!");
        let marker = clean_renpy_string("She looked at him.", "Она посмотрела [а] на него.");
        assert_eq!(marker, "Она посмотрела (а) на него.");
    }

    #[test]
    fn extract_rpy_skips_voice_and_screen_keywords() {
        let script = r#"
label start:
    style_prefix "say"
    size_group "navigation"
    focus "tooltip"
    id "window"
    variant "touch"
    voice "audio/voice/gasp 4 female light.ogg"
    play "sfx/hit 1.ogg"
    e "Hello, adventurer!"
    text "[ccpoints]"
    label "Money Transfer"
"#;
        let mut chars = HashMap::new();
        chars.insert("e".into(), "Elena".into());
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        extract_rpy_source(script, "test.rpy", &chars, &mut seen, &mut out);
        let texts: Vec<&str> = out.iter().map(|e| e.source.as_str()).collect();
        assert_eq!(texts, vec!["Hello, adventurer!", "Money Transfer"]);
        assert_eq!(out[0].speaker.as_deref(), Some("Elena"));
        assert_eq!(out[1].speaker.as_deref(), Some("Интерфейс"));
    }

    #[test]
    fn normalize_renpy_speaker_cleans_dynamic_names() {
        assert_eq!(normalize_renpy_speaker("[beatrice.display_name]"), "Beatrice");
        assert_eq!(normalize_renpy_speaker("[npcIdentity.display_name]"), "NpcIdentity");
        assert_eq!(normalize_renpy_speaker("[doris_name]"), "Doris");
        assert_eq!(normalize_renpy_speaker("[name]"), "Игрок");
        assert_eq!(normalize_renpy_speaker("{color=#fff}Boss{/color}"), "Boss");
        assert_eq!(normalize_renpy_speaker("Doctor Grossman"), "Doctor Grossman");
    }

    #[test]
    fn pickle_dict_get_handles_slotstate_tuple_and_rpyc_define() {
        let ast = PickleVal::List(vec![
            PickleVal::Object {
                cls: Box::new(PickleVal::Global("renpy.ast".into(), "Define".into())),
                args: Vec::new(),
                state: Some(Box::new(PickleVal::List(vec![
                    PickleVal::None,
                    PickleVal::Dict(vec![
                        (PickleVal::Str("varname".into()), PickleVal::Str("b".into())),
                        (
                            PickleVal::Str("code".into()),
                            PickleVal::Object {
                                cls: Box::new(PickleVal::Global("renpy.ast".into(), "PyExpr".into())),
                                args: vec![PickleVal::Str(
                                    r##"Character("[beatrice.display_name]", who_color="#fff")"##.into(),
                                )],
                                state: None,
                            },
                        ),
                    ]),
                ]))),
            },
            PickleVal::Object {
                cls: Box::new(PickleVal::Global("renpy.ast".into(), "Say".into())),
                args: Vec::new(),
                state: Some(Box::new(PickleVal::List(vec![
                    PickleVal::None,
                    PickleVal::Dict(vec![
                        (PickleVal::Str("who".into()), PickleVal::Str("b".into())),
                        (PickleVal::Str("what".into()), PickleVal::Str("Croak! Welcome back!".into())),
                    ]),
                ]))),
            },
        ]);

        let mut chars = HashMap::new();
        collect_rpyc_char_defs(&ast, &mut chars);
        assert_eq!(chars.get("b").map(String::as_str), Some("Beatrice"));

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        walk_rpyc_ast(&ast, "scene.rpyc", &chars, &mut seen, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].source, "Croak! Welcome back!");
        assert_eq!(out[0].speaker.as_deref(), Some("Beatrice"));
    }

    #[test]
    fn extract_renpy_resolves_characters_across_rpa_order_and_skips_mod_template() {
        use flate2::{Compression, write::ZlibEncoder};
        use std::io::Write;

        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("kotodama_renpy_test_{uniq}"));
        let game = root.join("game");
        let tpl = game.join("mod scripts").join("Mod_Template");
        let real_mod = game.join("mod scripts").join("MyMod");
        fs::create_dir_all(&tpl).unwrap();
        fs::create_dir_all(&real_mod).unwrap();

        fs::write(
            tpl.join("Character_template.rpy"),
            "define rpl = Character(\"[replacename.display_name]\")\nlabel t:\n    rpl \"Template line!\"\n",
        )
        .unwrap();
        fs::write(
            real_mod.join("mod.rpy"),
            "label mymod:\n    b \"Hello from active mod!\"\n",
        )
        .unwrap();

        // Build RPA-3.0 where dialogue script is indexed before character definitions script.
        let dlg_bytes = b"label s:\n    b \"Before def!\"\n    pc \"Who am I?\"\n";
        let chars_bytes = b"define b = Character(\"[beatrice.display_name]\")\ndefine pc = Character(\"[name]\")\n";

        let header = "RPA-3.0 0000000000000000 00000000\n";
        let mut rpa_buf = vec![0u8; header.len()];
        let off1 = rpa_buf.len() as u64;
        rpa_buf.extend_from_slice(dlg_bytes);
        let off2 = rpa_buf.len() as u64;
        rpa_buf.extend_from_slice(chars_bytes);
        let idx_off = rpa_buf.len() as u64;

        let push_s = |p: &mut Vec<u8>, s: &str| {
            p.push(b'X');
            p.extend_from_slice(&(s.len() as u32).to_le_bytes());
            p.extend_from_slice(s.as_bytes());
        };
        let push_int = |p: &mut Vec<u8>, v: u64| {
            p.push(b'M');
            p.extend_from_slice(&(v as u16).to_le_bytes());
        };
        let mut pkl = vec![0x80, 0x02, b'}', b'('];
        push_s(&mut pkl, "00_dlg.rpy");
        pkl.extend_from_slice(b"](");
        pkl.extend_from_slice(b"](");
        push_int(&mut pkl, off1);
        push_int(&mut pkl, dlg_bytes.len() as u64);
        pkl.extend_from_slice(b"ee");
        push_s(&mut pkl, "zz_chars.rpy");
        pkl.extend_from_slice(b"](");
        pkl.extend_from_slice(b"](");
        push_int(&mut pkl, off2);
        push_int(&mut pkl, chars_bytes.len() as u64);
        pkl.extend_from_slice(b"ee");
        pkl.extend_from_slice(b"u.");

        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&pkl).unwrap();
        let comp = enc.finish().unwrap();
        rpa_buf.extend_from_slice(&comp);

        let real_header = format!("RPA-3.0 {:016x} 00000000\n", idx_off);
        rpa_buf[..real_header.len()].copy_from_slice(real_header.as_bytes());
        fs::write(game.join("scripts.rpa"), &rpa_buf).unwrap();

        let entries = extract_renpy(&root).unwrap();
        let _ = fs::remove_dir_all(&root);

        assert!(
            entries.iter().all(|e| !e.scene.contains("Mod_Template")),
            "Mod_Template must be excluded: {entries:?}"
        );
        let mod_line = entries.iter().find(|e| e.source == "Hello from active mod!").unwrap();
        assert_eq!(mod_line.speaker.as_deref(), Some("Beatrice"));
        let rpa_b = entries.iter().find(|e| e.source == "Before def!").unwrap();
        assert_eq!(rpa_b.speaker.as_deref(), Some("Beatrice"));
        let rpa_pc = entries.iter().find(|e| e.source == "Who am I?").unwrap();
        assert_eq!(rpa_pc.speaker.as_deref(), Some("Игрок"));
    }

    #[test]
    fn extract_rpy_and_inject_handle_gettext_screens_and_conditional_menus() {
        let script = r#"
screen hud():
    text _("Hunger") xalign 0.1 yalign 0.02 size 15
    text _("Money: $['{0:,.2f}'.format(player_inv.money)]") xalign 0.1 size 20
    textbutton _("Relationships"):
        action Show("rel")
    text "Money: [inventory.money]" xalign 0.1 size 20
init python:
    store.stringweekday = _("Thursday")
    inv_button_name = _("  On body  ")
    menu_options.append(("Eat bread", "small"))
label room:
    if current_room == "Elaine's Bedroom":
        pass
    menu:
        "(Talk About Vore)" if not player_swallowed:
            pass
"#;
        let chars = HashMap::new();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        extract_rpy_source(script, "hud.rpy", &chars, &mut seen, &mut out);
        let texts: Vec<&str> = out.iter().map(|e| e.source.as_str()).collect();
        for expected in [
            "Hunger",
            "Money: $['{0:,.2f}'.format(player_inv.money)]",
            "Relationships",
            "Money: [inventory.money]",
            "Thursday",
            "  On body  ",
            "Eat bread",
            "(Talk About Vore)",
        ] {
            assert!(texts.contains(&expected), "Missing {expected:?} in {texts:?}");
        }
        // Internal state comparisons must not be extracted
        assert!(!texts.contains(&"Elaine's Bedroom"));
        assert!(!texts.contains(&"small"));

        // Verify PyExpr inside SLDisplayable also extracts _(...) in .rpyc-only games
        let rpyc_ast = PickleVal::Object {
            cls: Box::new(PickleVal::Global("renpy.sl2.slast".into(), "SLDisplayable".into())),
            args: Vec::new(),
            state: Some(Box::new(PickleVal::List(vec![
                PickleVal::None,
                PickleVal::Dict(vec![(
                    PickleVal::Str("positional".into()),
                    PickleVal::List(vec![PickleVal::Object {
                        cls: Box::new(PickleVal::Global("renpy.ast".into(), "PyExpr".into())),
                        args: vec![PickleVal::Str("_(\"Energy\")".into())],
                        state: None,
                    }]),
                )]),
            ]))),
        };
        let mut rpyc_seen = HashSet::new();
        let mut rpyc_out = Vec::new();
        walk_rpyc_ast(&rpyc_ast, "screens.rpyc", &chars, &mut rpyc_seen, &mut rpyc_out);
        assert_eq!(
            rpyc_out.iter().map(|e| e.source.as_str()).collect::<Vec<_>>(),
            vec!["Energy"]
        );

        // Verify generated zz_kotodama.rpy hooks translate_string, store._, and init 999 replace_text
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("kotodama_inject_test_{uniq}"));
        fs::create_dir_all(root.join("game")).unwrap();
        inject_renpy(
            &root,
            &[("  On body  ".into(), "  На теле  ".into())],
            None,
        )
        .unwrap();
        let hook = fs::read_to_string(root.join("game").join("zz_kotodama.rpy")).unwrap();
        let _ = fs::remove_dir_all(&root);
        assert!(hook.contains("renpy.translation.translate_string = _ru_translate_string"));
        assert!(hook.contains("renpy.store._ ="));
        assert!(hook.contains("init 999 python:"));
        assert!(hook.contains("_ru_lookup_dynamic"));
    }

    #[test]
    fn extract_rpyc_pycode_and_define_calendars_cover_dynamic_ui_and_choices() {
        let ast = PickleVal::List(vec![
            // Ren'Py Define with PyCode child for calendar list
            PickleVal::Object {
                cls: Box::new(PickleVal::Global("renpy.ast".into(), "Define".into())),
                args: Vec::new(),
                state: Some(Box::new(PickleVal::List(vec![
                    PickleVal::None,
                    PickleVal::Dict(vec![
                        (PickleVal::Str("varname".into()), PickleVal::Str("weekdays".into())),
                        (
                            PickleVal::Str("code".into()),
                            PickleVal::Object {
                                cls: Box::new(PickleVal::Global("renpy.ast".into(), "PyCode".into())),
                                args: Vec::new(),
                                state: Some(Box::new(PickleVal::List(vec![
                                    PickleVal::Int(1),
                                    PickleVal::Str(r#"["Mo","Tu","Fr"]"#.into()),
                                    PickleVal::List(vec![PickleVal::Str("cal.rpy".into()), PickleVal::Int(7)]),
                                ]))),
                            },
                        ),
                    ]),
                ]))),
            },
            PickleVal::Object {
                cls: Box::new(PickleVal::Global("renpy.ast".into(), "Define".into())),
                args: Vec::new(),
                state: Some(Box::new(PickleVal::List(vec![
                    PickleVal::None,
                    PickleVal::Dict(vec![
                        (PickleVal::Str("varname".into()), PickleVal::Str("moment_of_day".into())),
                        (
                            PickleVal::Str("code".into()),
                            PickleVal::Object {
                                cls: Box::new(PickleVal::Global("renpy.ast".into(), "PyCode".into())),
                                args: Vec::new(),
                                state: Some(Box::new(PickleVal::List(vec![
                                    PickleVal::Int(1),
                                    PickleVal::Str(r#"["Midnight", "Noon (12 PM)"]"#.into()),
                                    PickleVal::List(vec![PickleVal::Str("cal.rpy".into()), PickleVal::Int(12)]),
                                ]))),
                            },
                        ),
                    ]),
                ]))),
            },
            // Ren'Py PyCode 7-tuple (simulated here via 4-element List `[1, source, loc, mode]`)
            PickleVal::Object {
                cls: Box::new(PickleVal::Global("renpy.ast".into(), "PyCode".into())),
                args: Vec::new(),
                state: Some(Box::new(PickleVal::List(vec![
                    PickleVal::Int(1),
                    PickleVal::Str(
                        r#"
class UniversityPlace(Place):
    def _custom_attributes(self):
        self.fancy_name = "University"
        self.rooms._register("inside_main", "Main Campus")

menu_options.append(("The principal office", "office"))
menu_items.append(("Search for goodies", "search"))
menu_options.append((_("Go into the bathrooms"), "bath"))
menu_options.append(("Greet {color=#ff00ff}" + npc.name + "{/color}", "greet"))
narrator("Where should I go now?", interact=False)
renpy.say(None, "You arrive at the quad.")
renpy.notify("Backpack is full!")
menu_options.append((_("Travel to ") + area, area))

class CleaningJob(Job):
    def set_base_info(self):
        self.name = "Clean Shelves"
        self.description = "Organize potions on shelves."

item = BandageItem("Bandages")
"#.into(),
                    ),
                    PickleVal::List(vec![PickleVal::Str("univ.rpy".into()), PickleVal::Int(10)]),
                    PickleVal::Str("exec".into()),
                ]))),
            },
        ]);

        let chars = HashMap::new();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        walk_rpyc_ast(&ast, "univ.rpyc", &chars, &mut seen, &mut out);

        let texts: Vec<&str> = out.iter().map(|e| e.source.as_str()).collect();
        for expected in [
            "Fr",
            "Noon (12 PM)",
            "University",
            "Main Campus",
            "The principal office",
            "Search for goodies",
            "Go into the bathrooms",
            "Greet",
            "Where should I go now?",
            "You arrive at the quad.",
            "Backpack is full!",
            "Travel to ",
            "Clean Shelves",
            "Organize potions on shelves.",
            "Bandages",
        ] {
            assert!(texts.contains(&expected), "Missing {expected:?} in {texts:?}");
        }
        // Internal state/code identifiers must NOT leak into extracted entries
        for unwanted in ["office", "search", "inside_main", "bath", "greet", "area", "university"] {
            assert!(!texts.contains(&unwanted), "Unexpected {unwanted:?} in {texts:?}");
        }
    }

    #[test]
    fn extract_universal_py_json_sl_keyword_templates_and_missed_roundtrip() {
        // 1. SLDisplayable keyword attributes (tooltip, caption, title)
        let sl_ast = PickleVal::Object {
            cls: Box::new(PickleVal::Global("renpy.sl2.slast".into(), "SLDisplayable".into())),
            args: Vec::new(),
            state: Some(Box::new(PickleVal::List(vec![
                PickleVal::None,
                PickleVal::Dict(vec![(
                    PickleVal::Str("keyword".into()),
                    PickleVal::List(vec![
                        PickleVal::List(vec![
                            PickleVal::Str("tooltip".into()),
                            PickleVal::Object {
                                cls: Box::new(PickleVal::Global("renpy.ast".into(), "PyExpr".into())),
                                args: vec![PickleVal::Str(r#""Open Quest Journal""#.into())],
                                state: None,
                            },
                        ]),
                        PickleVal::List(vec![
                            PickleVal::Str("action".into()),
                            PickleVal::Object {
                                cls: Box::new(PickleVal::Global("renpy.ast".into(), "PyExpr".into())),
                                args: vec![PickleVal::Str(r#"Show("journal_screen")"#.into())],
                                state: None,
                            },
                        ]),
                    ]),
                )]),
            ]))),
        };
        let mut sl_seen = HashSet::new();
        let mut sl_out = Vec::new();
        walk_rpyc_ast(&sl_ast, "hud.rpyc", &HashMap::new(), &mut sl_seen, &mut sl_out);
        assert_eq!(
            sl_out.iter().map(|e| e.source.as_str()).collect::<Vec<_>>(),
            vec!["Open Quest Journal"]
        );

        // 2. Concat templates, f-strings, inline menu lists, .py modules (with python-packages skipped), .json data, and missed collector
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("kotodama_univ_test_{uniq}"));
        let game = root.join("game");
        let pkg = game.join("python-packages").join("urllib3");
        let scripts = game.join("custom_mod");
        fs::create_dir_all(&pkg).unwrap();
        fs::create_dir_all(&scripts).unwrap();

        fs::write(
            pkg.join("client.py"),
            "renpy.notify(\"Third party package noise!\")\n",
        )
        .unwrap();
        fs::write(
            scripts.join("events.py"),
            r#"
choices = [
    ("Inspect altar", "altar"),
    ("Leave temple", "leave"),
]
renpy.notify("Achievement unlocked: " + str(ach_name))
renpy.say(None, "You've found a {color=" + item.color + "}" + item.name + "{/color}!")
caption = f"Floor {floor_num} Storage"
"#,
        )
        .unwrap();
        fs::write(
            scripts.join("quests.json"),
            r#"{"quest_id": "q_01", "title": "Lost Artifact", "description": "Find the orb in the ruins."}"#,
        )
        .unwrap();
        fs::write(
            game.join("kotodama_missed.json"),
            r#"["Dynamic Menu Header", "gameOverFlag"]"#,
        )
        .unwrap();

        let entries = extract_renpy(&root).unwrap();
        let texts: Vec<&str> = entries.iter().map(|e| e.source.as_str()).collect();
        for expected in [
            "Inspect altar",
            "Leave temple",
            "Achievement unlocked: {0}",
            "You've found a {0}!",
            "Floor {0} Storage",
            "Lost Artifact",
            "Find the orb in the ruins.",
            "Dynamic Menu Header",
        ] {
            assert!(texts.contains(&expected), "Missing {expected:?} in {texts:?}");
        }
        assert!(!texts.contains(&"Third party package noise!"));
        assert!(!texts.contains(&"gameOverFlag"));
        assert!(!texts.contains(&"q_01"));

        // Verify read_missed_strings + inject_renpy pruning of translated missed strings
        assert_eq!(read_missed_strings(&root), vec!["Dynamic Menu Header"]);
        inject_renpy(
            &root,
            &[("Dynamic Menu Header".into(), "Заголовок меню".into())],
            None,
        )
        .unwrap();
        assert!(read_missed_strings(&root).is_empty(), "Translated missed string should be pruned");
        let hook = fs::read_to_string(game.join("zz_kotodama.rpy")).unwrap();
        assert!(hook.contains("_ru_lookup_template"));
        assert!(hook.contains("_ru_record_missed"));
        assert!(hook.contains("_ru_internal_key"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn renpy_internal_keys_are_never_translated() {
        assert!(is_renpy_internal_key("font transform"));
        assert!(is_renpy_internal_key("text speed"));
        assert!(is_renpy_internal_key("skip"));
        assert!(!is_renpy_internal_key("Начать игру"));
        assert!(!is_renpy_internal_key("Start Game"));
        assert!(!is_renpy_internal_key("Good morning"));
    }

    #[test]
    fn inject_renpy_only_marks_new_hooks_as_added() {
        let root = std::env::temp_dir().join(format!(
            "kotodama_renpy_journal_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        let game = root.join("game");
        fs::create_dir_all(&game).unwrap();
        let hook = game.join("zz_kotodama.rpy");
        fs::write(&hook, "# user-authored hook").unwrap();
        fs::write(game.join("kotodama_missed.json"), "[\"Dynamic Menu Header\"]").unwrap();
        let backup_root = root.join("project").join("backup");

        let outcome = inject_renpy(
            &root,
            &[("Hello".into(), "Privet".into())],
            Some(&backup_root),
        )
        .unwrap();
        assert!(
            outcome.files_added.iter().any(|p| p == "game/kotodama_tl.json"),
            "new translation table must be added: {:?}",
            outcome.files_added
        );
        assert!(
            !outcome.files_added.iter().any(|p| p == "game/zz_kotodama.rpy"),
            "pre-existing hook must not be classified added: {:?}",
            outcome.files_added
        );
        assert!(
            outcome
                .files_modified
                .iter()
                .any(|p| Path::new(p) == hook),
            "pre-existing hook must be reported modified: {:?}",
            outcome.files_modified
        );
        let manifest: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(backup_root.join("manifest.json")).unwrap(),
        )
        .unwrap();
        let has = |key: &str, rel: &str| {
            manifest[key]
                .as_array()
                .map(|a| a.iter().any(|v| v.as_str() == Some(rel)))
                .unwrap_or(false)
        };
        assert!(has("modified_files", "game/zz_kotodama.rpy"));
        assert!(!has("added_files", "game/zz_kotodama.rpy"));
        assert!(has("added_files", "game/kotodama_tl.json"));
        assert_eq!(
            fs::read_to_string(backup_root.join("files").join("game").join("zz_kotodama.rpy")).unwrap(),
            "# user-authored hook"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inject_renpy_journals_hook_even_when_a_write_fails() {
        let root = std::env::temp_dir().join(format!(
            "kotodama_renpy_journal_fail_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        let game = root.join("game");
        fs::create_dir_all(game.join("kotodama_tl.json")).unwrap();
        let backup_root = root.join("project").join("backup");

        let res = inject_renpy(
            &root,
            &[("Hello".into(), "Privet".into())],
            Some(&backup_root),
        );
        assert!(res.is_err(), "writing the table over a directory must fail");
        let manifest: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(backup_root.join("manifest.json")).unwrap(),
        )
        .unwrap();
        assert!(
            manifest["added_files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str() == Some("game/zz_kotodama.rpy")),
            "the pending hook must already be journaled before the failing write"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
