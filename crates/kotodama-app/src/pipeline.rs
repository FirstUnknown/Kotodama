use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use anyhow::{bail, Result};
use kotodama_core::{
    built_in_presets, detect_hardware, BackupManager, FontFixer, GlossaryManager, KotodamaPaths,
    LoreScanner, ProjectEntry, SaveSentinel, Settings, TranslationProject,
};
use kotodama_engines::{
    detect_game, extract_entries, inject_entries, types::is_meaningful_text, DetectResult,
    EngineKind, InjectionOutcome,
};
use kotodama_llm::{
    append_glossary_with_characters, build_translation_system_prompt, check_entry_qa,
    filter_relevant_glossary, has_unrestored_marker, is_untranslated_copy, normalize_gender_tag,
    peel_outer_tags, protect_tags, restore_tags, split_rpg_speaker_header, LlmEndpoint,
    GlossaryMatcher, LlamaLaunchConfig, LlamaServerProcess, TranslationInputItem,
};
use kotodama_mt::OpusMtTranslator;
use kotodama_tm::TranslationMemory;
use regex::Regex;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};
use tokio::sync::Semaphore;

use crate::AppState;

/// Apply glossary rules only to natural text outside protected game tags/variables (`[name]`, `{color}`, etc.).
pub fn apply_glossary_preserving_tags(text: &str, rules: &[(Regex, String)]) -> String {
    if rules.is_empty() || text.trim().is_empty() {
        return text.to_string();
    }
    let prot = protect_tags(text);
    let masked = GlossaryManager::apply_rules(&prot.masked, rules);
    restore_tags(&masked, &prot)
}

fn emit(app: &AppHandle, payload: Value) {
    let _ = app.emit("backend-event", payload);
}

/// Run a synchronous, potentially slow filesystem/engine operation without
/// occupying one of Tokio's async worker threads.
///
/// Tauri uses Tokio's multi-threaded scheduler, where `block_in_place` hands
/// this worker's remaining tasks to another worker while the closure runs.
/// Single-threaded runtimes (used by some tests) do not support that, so they
/// keep the old inline behaviour.
fn run_blocking_io<T>(f: impl FnOnce() -> T) -> T {
    let on_async_worker = tokio::runtime::Handle::try_current()
        .map(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
        .unwrap_or(false)
        && tokio::task::try_id().is_some();
    if on_async_worker {
        tokio::task::block_in_place(f)
    } else {
        f()
    }
}

pub enum TranslationBackend {
    Llm {
        ep: LlmEndpoint,
        sys_prompt: String,
        glossary: Arc<Vec<(String, String)>>,
    },
    Machine(OpusMtTranslator),
}

fn sys_for_batch(base: &str, glossary: &[(String, String)], sources: &[String]) -> String {
    sys_for_batch_ctx(base, glossary, sources, &[])
}

fn sys_for_batch_ctx(
    base: &str,
    glossary: &[(String, String)],
    sources: &[String],
    char_genders: &[(String, String)],
) -> String {
    if (glossary.is_empty() && char_genders.is_empty()) || sources.is_empty() {
        return base.to_string();
    }
    let refs: Vec<&str> = sources.iter().map(String::as_str).collect();
    let rel = filter_relevant_glossary(glossary, &refs);
    append_glossary_with_characters(base, &rel, char_genders)
}

fn sys_for_batch_prepared(
    base: &str,
    matcher: &GlossaryMatcher,
    sources: &[String],
    char_genders: &[(String, String)],
) -> String {
    if (matcher.is_empty() && char_genders.is_empty()) || sources.is_empty() {
        return base.to_string();
    }
    let refs: Vec<&str> = sources.iter().map(String::as_str).collect();
    let rel = matcher.filter_relevant(&refs);
    append_glossary_with_characters(base, &rel, char_genders)
}

fn norm_proj_gender(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "m" | "male" => "m".into(),
        "f" | "female" => "f".into(),
        _ => "neutral".into(),
    }
}

fn lookup_char_gender<'a>(map: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    let clean = name.trim();
    if clean.is_empty() {
        return None;
    }
    if let Some(v) = map.get(clean) {
        return Some(v.as_str());
    }
    let low = clean.to_lowercase();
    map.iter()
        .find(|(k, _)| k.trim().to_lowercase() == low)
        .map(|(_, v)| v.as_str())
}

fn has_first_person_en(s: &str) -> bool {
    s.split(|c: char| !c.is_ascii_alphabetic()).any(|w| {
        matches!(
            w.to_ascii_lowercase().as_str(),
            "i" | "me" | "my" | "mine" | "myself"
        )
    })
}

fn tm_cache_key_raw(source: &str, kind: &str, gender: &str) -> String {
    let norm_g = norm_proj_gender(gender);
    if kind == "dialogue" && (norm_g == "m" || norm_g == "f") && has_first_person_en(source) {
        format!("{norm_g}::{source}")
    } else {
        source.to_string()
    }
}

fn clean_context_snippet(raw: &str) -> String {
    let body = split_rpg_speaker_header(raw).map(|h| h.body).unwrap_or(raw);
    let compact: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let clipped: String = compact.chars().take(160).collect();
    clipped.trim().to_string()
}

fn resolve_entry_speaker_and_gender(
    source: &str,
    speaker: Option<&str>,
    kind: &str,
    char_genders: &HashMap<String, String>,
    rpg_speaker_map: &HashMap<String, String>,
) -> (Option<String>, String) {
    let raw_spk = if let Some(hdr) = split_rpg_speaker_header(source) {
        Some(hdr.speaker.trim().to_string())
    } else {
        speaker.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    };
    let display_spk = raw_spk.as_ref().map(|s| {
        rpg_speaker_map
            .get(s)
            .cloned()
            .unwrap_or_else(|| s.clone())
    });

    let mut gender = raw_spk
        .as_deref()
        .and_then(|s| lookup_char_gender(char_genders, s))
        .or_else(|| {
            display_spk
                .as_deref()
                .and_then(|s| lookup_char_gender(char_genders, s))
        })
        .map(norm_proj_gender)
        .unwrap_or_else(|| "neutral".into());

    if gender == "neutral" && kind == "choice"
        && let Some(mc_g) = lookup_char_gender(char_genders, "Игрок")
    {
        gender = norm_proj_gender(mc_g);
    }
    (display_spk, gender)
}

const PIPELINE_CTX_VERSION: &str = "ctx2";

fn normalized_style_key(styles: &[String]) -> String {
    let mut active: Vec<&str> = styles
        .iter()
        .map(|s| s.trim())
        .filter(|s| {
            !s.is_empty() && !s.eq_ignore_ascii_case("font") && !s.eq_ignore_ascii_case("none")
        })
        .collect();
    active.sort_unstable();
    active.dedup();
    active.join(",")
}

fn fnv1a64_hex(parts: &[&str]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for part in parts {
        for &b in part.as_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn compute_entry_params_sig(
    source: &str,
    speaker: Option<&str>,
    kind: &str,
    model_tag: &str,
    style_key: &str,
    age_rating: &str,
    char_genders: &HashMap<String, String>,
    glossary_pairs: &[(String, String)],
) -> String {
    compute_entry_params_sig_with_glossary(
        source,
        speaker,
        kind,
        model_tag,
        style_key,
        age_rating,
        char_genders,
        &GlossaryMatcher::new(glossary_pairs),
    )
}

fn compute_entry_params_sig_with_glossary(
    source: &str,
    speaker: Option<&str>,
    kind: &str,
    model_tag: &str,
    style_key: &str,
    age_rating: &str,
    char_genders: &HashMap<String, String>,
    glossary: &GlossaryMatcher,
) -> String {
    let empty_rpg = HashMap::new();
    let (resolved_spk, gender) =
        resolve_entry_speaker_and_gender(source, speaker, kind, char_genders, &empty_rpg);
    let spk_name = resolved_spk.as_deref().unwrap_or("");
    let src_slice = [source.to_string()];
    let src_refs: Vec<&str> = src_slice.iter().map(String::as_str).collect();
    let rel_glossary = glossary.filter_relevant(&src_refs);
    let mut gloss_joined = String::new();
    for (k, v) in rel_glossary {
        gloss_joined.push_str(&k);
        gloss_joined.push('=');
        gloss_joined.push_str(&v);
        gloss_joined.push(';');
    }
    fnv1a64_hex(&[
        PIPELINE_CTX_VERSION,
        model_tag,
        style_key,
        age_rating,
        kind,
        spk_name,
        &gender,
        &gloss_joined,
    ])
}

fn entry_needs_refresh(entry: &ProjectEntry, refresh_mode: &str, current_sig: &str) -> bool {
    if entry.status == "manual" {
        return false;
    }
    if entry.translation.trim().is_empty() || entry.status == "pending" || entry.status == "failed" {
        return false;
    }
    match refresh_mode {
        "changed" => entry.params_sig != current_sig,
        "dialogue_choice" => entry.kind != "ui" && entry.params_sig != current_sig,
        _ => false,
    }
}

fn resolve_model_tag(state: &AppState, opts: &Value) -> String {
    let settings = crate::lock_unpoisoned(&state.settings).clone();
    let mode = opts
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or(&settings.mode);
    if mode == "machine" {
        return "machine".into();
    }
    if mode == "cloud" {
        let prov = opts
            .get("cloud_provider")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&settings.cloud_provider);
        let model = opts
            .get("cloud_model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&settings.cloud_model);
        return format!("cloud:{}:{}", prov.trim(), model.trim());
    }
    if !settings.local_custom_model.trim().is_empty()
        && Path::new(settings.local_custom_model.trim()).is_file()
    {
        return format!("local:custom:{}", settings.local_custom_model.trim());
    }
    let preset_id = opts
        .get("local_model")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&settings.local_model);
    let presets = built_in_presets(&state.paths.models_dir);
    let chosen = presets
        .iter()
        .find(|p| p.id == preset_id && p.installed)
        .or_else(|| presets.iter().find(|p| p.installed));
    if let Some(p) = chosen {
        format!("local:{}", p.id)
    } else {
        format!("local:{}", preset_id.trim())
    }
}

fn compute_project_target_sigs(
    entries: &[ProjectEntry],
    state: &AppState,
    opts: &Value,
    styles: &[String],
    char_genders: &HashMap<String, String>,
    glossary_pairs: &[(String, String)],
) -> Vec<String> {
    let model_tag = resolve_model_tag(state, opts);
    let style_key = normalized_style_key(styles);
    let age_rating = state.age_rating().as_str();
    let glossary = GlossaryMatcher::new(glossary_pairs);
    entries
        .iter()
        .map(|e| {
            compute_entry_params_sig_with_glossary(
                &e.source,
                e.speaker.as_deref(),
                &e.kind,
                &model_tag,
                &style_key,
                age_rating,
                char_genders,
                &glossary,
            )
        })
        .collect()
}

fn collect_prev_context_slice<'a>(
    entries: &[(&'a str, Option<&'a str>, &'a str, &'a str)],
    idx: usize,
    char_genders: &HashMap<String, String>,
    rpg_speaker_map: &HashMap<String, String>,
) -> Vec<String> {
    let Some((_, _, _, cur_scene)) = entries.get(idx) else {
        return Vec::new();
    };
    let mut prevs = Vec::new();
    let start = idx.saturating_sub(6);
    for prev_i in (start..idx).rev() {
        let (p_src, p_spk, p_kind, p_scene) = entries[prev_i];
        if p_scene != *cur_scene || p_kind == "ui" {
            continue;
        }
        let snippet = clean_context_snippet(p_src);
        if snippet.is_empty() {
            continue;
        }
        let (spk_opt, g_code) = resolve_entry_speaker_and_gender(
            p_src,
            p_spk,
            p_kind,
            char_genders,
            rpg_speaker_map,
        );
        let spk_lbl = spk_opt.unwrap_or_else(|| "Диалог".into());
        let g_hint = match normalize_gender_tag(&g_code) {
            "female" => " (female)",
            "male" => " (male)",
            _ => "",
        };
        prevs.push(format!("{spk_lbl}{g_hint}: {snippet}"));
        if prevs.len() >= 2 {
            break;
        }
    }
    prevs.reverse();
    prevs
}

/// Same context as `collect_prev_context_slice`, but reads only the current
/// entry and its at-most-six predecessors. Chunk scheduling calls this for
/// every batch; building the full `ctx_tuples` vector each time was O(N) per
/// chunk, while this is O(1) regardless of project size.
fn collect_prev_context_entries(
    entries: &[ProjectEntry],
    idx: usize,
    char_genders: &HashMap<String, String>,
    rpg_speaker_map: &HashMap<String, String>,
) -> Vec<String> {
    if entries.get(idx).is_none() {
        return Vec::new();
    }
    let start = idx.saturating_sub(6);
    let window: Vec<(&str, Option<&str>, &str, &str)> = entries[start..=idx]
        .iter()
        .map(|e| {
            (
                e.source.as_str(),
                e.speaker.as_deref(),
                e.kind.as_str(),
                e.scene.as_str(),
            )
        })
        .collect();
    collect_prev_context_slice(&window, idx - start, char_genders, rpg_speaker_map)
}

fn collect_batch_char_genders(
    items: &[TranslationInputItem],
    char_genders: &HashMap<String, String>,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut need_mc = false;
    for it in items {
        if let Some(ref spk) = it.speaker {
            let clean = spk.trim();
            if clean == "Игрок" {
                need_mc = true;
            }
            if let Some(g) = it.gender.as_deref() {
                let norm = normalize_gender_tag(g);
                if norm != "neutral" && seen.insert(clean.to_lowercase()) {
                    out.push((clean.to_string(), norm.to_string()));
                }
            }
        }
        if it.kind.as_deref() == Some("choice") {
            need_mc = true;
        }
    }
    if need_mc
        && let Some(mc_g) = lookup_char_gender(char_genders, "Игрок")
    {
        let norm = normalize_gender_tag(mc_g);
        if norm != "neutral" && seen.insert("игрок".to_string()) {
            out.push(("Игрок".to_string(), norm.to_string()));
        }
    }
    // Include named characters explicitly mentioned in batch texts
    let combined_lower: String = items
        .iter()
        .map(|it| it.text.to_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    for (name, g_raw) in char_genders {
        let norm = normalize_gender_tag(g_raw);
        let clean = name.trim();
        let low = clean.to_lowercase();
        if norm != "neutral"
            && clean.len() >= 3
            && !seen.contains(&low)
            && combined_lower.contains(&low)
        {
            seen.insert(low);
            out.push((clean.to_string(), norm.to_string()));
        }
    }
    out
}

fn infer_and_seed_genders(
    entries: &[(&str, &str)],
    saved_genders: &mut HashMap<String, String>,
) {
    let inferred = LoreScanner::infer_character_genders(entries);
    for (name, g) in inferred {
        let low = name.trim().to_lowercase();
        let already_set = saved_genders.keys().any(|k| k.trim().to_lowercase() == low);
        if !already_set {
            saved_genders.insert(name, g);
        }
    }
}

pub fn find_gguf_model(paths: &KotodamaPaths, settings: &Settings, preset_id: &str) -> Result<(PathBuf, f64)> {
    if !settings.local_custom_model.trim().is_empty() {
        let p = PathBuf::from(settings.local_custom_model.trim());
        if p.is_file() {
            let gb = fs::metadata(&p).map(|m| m.len() as f64 / 1e9).unwrap_or(5.0);
            return Ok((p, gb));
        }
    }
    let presets = built_in_presets(&paths.models_dir);
    let chosen = presets
        .iter()
        .find(|p| p.id == preset_id && p.installed)
        .or_else(|| presets.iter().find(|p| p.installed));

    if let Some(p) = chosen {
        return Ok((paths.models_dir.join("gguf").join(&p.filename), p.size_gb));
    }

    let gguf_dir = paths.models_dir.join("gguf");
    if let Ok(rd) = fs::read_dir(&gguf_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("gguf") {
                let gb = fs::metadata(&p).map(|m| m.len() as f64 / 1e9).unwrap_or(5.0);
                return Ok((p, gb));
            }
        }
    }
    bail!("Локальная GGUF-модель не найдена. Скачайте модель на вкладке «Модели» или укажите путь к .gguf в Настройках.")
}

pub async fn resolve_llm_endpoint(state: &AppState, opts: &Value) -> Result<LlmEndpoint> {
    let settings = crate::lock_unpoisoned(&state.settings).clone();
    let mode = opts
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or(&settings.mode);

    if mode == "cloud" {
        let prov = opts
            .get("cloud_provider")
            .and_then(|v| v.as_str())
            .unwrap_or(&settings.cloud_provider);
        let base_url = opts
            .get("cloud_base_url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&settings.cloud_base_url)
            .to_string();
        let model = opts
            .get("cloud_model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&settings.cloud_model)
            .to_string();
        let mut api_key = opts
            .get("api_key")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        crate::bridge::validate_cloud_endpoint_url(&base_url)
            .map_err(anyhow::Error::msg)?;
        crate::bridge::validate_saved_key_binding(&settings, prov, &base_url, &api_key)
            .map_err(anyhow::Error::msg)?;
        if api_key.is_empty() {
            api_key = settings.cloud_keys.get(prov).cloned().unwrap_or_default();
        }
        return Ok(LlmEndpoint {
            base_url,
            model,
            api_key,
        });
    }

    let preset_id = opts
        .get("local_model")
        .and_then(|v| v.as_str())
        .unwrap_or(&settings.local_model);
    let use_gpu = opts
        .get("local_gpu")
        .and_then(|v| v.as_bool())
        .unwrap_or(settings.local_gpu);
    let (model_path, model_gb) =
        run_blocking_io(|| find_gguf_model(&state.paths, &settings, preset_id))?;

    let hw = run_blocking_io(detect_hardware);
    let max_vram = hw.gpus.iter().map(|g| g.vram_gb).fold(0.0_f64, f64::max);
    let cfg = LlamaLaunchConfig::from_hardware(
        max_vram,
        model_gb,
        use_gpu,
        &settings.llm_profile,
        settings.threads,
    );

    let mut guard = state.llama_server.lock().await;
    if let Some(ref mut srv) = *guard {
        let alive = srv.child.try_wait().ok().flatten().is_none();
        let same_cfg = srv.model_path == model_path
            && srv.use_gpu == use_gpu
            && srv.threads == cfg.threads
            && srv.parallel == cfg.parallel
            && srv.ctx_size == cfg.ctx_size;
        if alive && same_cfg {
            return Ok(LlmEndpoint {
                base_url: srv.base_url.clone(),
                model: "local-gguf".into(),
                api_key: String::new(),
            });
        }
        if let Some(mut old_srv) = guard.take() {
            old_srv.stop().await;
        }
    }

    let srv = LlamaServerProcess::start_cancellable(
        &state.paths.tools_dir,
        &model_path,
        18421,
        cfg,
        Some(&state.cancel_flag),
    )
    .await?;
    let base_url = srv.base_url.clone();
    *guard = Some(srv);
    Ok(LlmEndpoint {
        base_url,
        model: "local-gguf".into(),
        api_key: String::new(),
    })
}

/// Stop llama-server and unload the GGUF model from VRAM unless Live Overlay is actively using it.
pub async fn unload_llama_if_unused(state: &AppState) {
    let overlay_using_local = {
        let live_running = state
            .live_overlay
            .snapshot
            .lock()
            .map(|s| s.running)
            .unwrap_or(false);
        let live_mode_local = state
            .settings
            .lock()
            .map(|s| {
                let eff = if s.live_mode == "auto" { s.mode.as_str() } else { s.live_mode.as_str() };
                eff == "local"
            })
            .unwrap_or(false);
        live_running && live_mode_local
    };
    if overlay_using_local {
        return;
    }
    let mut guard = state.llama_server.lock().await;
    if let Some(mut srv) = guard.take() {
        srv.stop().await;
    }
}

fn load_glossary_pairs(paths: &KotodamaPaths, proj: Option<&TranslationProject>) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = GlossaryManager::load(&paths.glossary_path())
        .into_iter()
        .map(|t| (t.source, t.target))
        .collect();
    if let Some(p) = proj {
        for (k, v) in &p.forced_glossary {
            pairs.push((k.clone(), v.clone()));
        }
    }
    pairs
}

async fn translate_lines_with_backend(
    state: &AppState,
    backend: &mut TranslationBackend,
    items: &[TranslationInputItem],
    char_genders: &HashMap<String, String>,
    glossary_matcher: Option<&GlossaryMatcher>,
) -> Result<Vec<Option<String>>> {
    match backend {
        TranslationBackend::Llm { ep, sys_prompt, glossary } => {
            let sources: Vec<String> = items.iter().map(|it| it.text.clone()).collect();
            let batch_chars = collect_batch_char_genders(items, char_genders);
            let sys = match glossary_matcher {
                Some(matcher) => sys_for_batch_prepared(sys_prompt, matcher, &sources, &batch_chars),
                None => sys_for_batch_ctx(sys_prompt, glossary, &sources, &batch_chars),
            };
            state
                .llm_client
                .translate_batch_with_context(ep, &sys, items, 2, Some(&state.cancel_flag), None)
                .await
        }
        TranslationBackend::Machine(mt) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let line = item.text.as_str();
                if state.cancel_flag.load(Ordering::SeqCst) {
                    bail!("Отменено пользователем");
                }
                let (prefix, core, suffix) = peel_outer_tags(line);
                if core.trim().is_empty() || !core.chars().any(|c| c.is_alphanumeric()) {
                    out.push(Some(line.to_string()));
                    continue;
                }
                let prot = protect_tags(core);
                match mt.translate_line(&prot.masked) {
                    Ok(tr) => out.push(Some(format!("{prefix}{}{suffix}", restore_tags(&tr, &prot)))),
                    Err(_) => out.push(None),
                }
            }
            Ok(out)
        }
    }
}

pub async fn run_preview(app: AppHandle, state: &AppState, opts: Value) -> Result<()> {
    let game_dir = opts.get("game_dir").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let round = opts.get("round").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let mode = opts.get("mode").and_then(|v| v.as_str()).unwrap_or("local");
    let styles: Vec<String> = opts
        .get("styles")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_else(|| crate::lock_unpoisoned(&state.active_styles).clone());

    let det = run_blocking_io(|| detect_game(Path::new(&game_dir)));
    if !det.ok {
        emit(&app, json!({ "type": "preview_done", "ok": false, "error": det.error }));
        return Ok(());
    }

    emit(&app, json!({ "type": "preview_status", "message": "Извлечение строк игры..." }));
    let extracted = run_blocking_io(|| extract_entries(Path::new(&det.path), det.engine_id))?;
    if extracted.is_empty() {
        emit(&app, json!({ "type": "preview_done", "ok": false, "error": "Подходящих строк для перевода не найдено." }));
        return Ok(());
    }

    let proj_dir = TranslationProject::project_dir(&state.paths.projects_dir, Path::new(&det.path));
    let mut char_genders = run_blocking_io(|| TranslationProject::load(&proj_dir))
        .map(|p| p.character_genders)
        .unwrap_or_default();
    let empty_rpg = HashMap::new();
    let all_pairs: Vec<(&str, &str)> = extracted
        .iter()
        .map(|e| (e.speaker.as_deref().unwrap_or(""), e.source.as_str()))
        .collect();
    infer_and_seed_genders(&all_pairs, &mut char_genders);
    let step = (extracted.len() / 20).max(1);
    let offset = (round * 7) % step;
    let sample_with_idx: Vec<(usize, _)> = extracted
        .iter()
        .cloned()
        .enumerate()
        .skip(offset)
        .step_by(step)
        .take(20)
        .collect();

    emit(&app, json!({ "type": "preview_status", "message": "Подготовка переводчика..." }));
    let mut preview_glossary_matcher = None;
    let mut backend = if mode == "machine" {
        TranslationBackend::Machine(run_blocking_io(|| {
            OpusMtTranslator::load(&state.paths.models_dir, &state.paths.resources_dir)
        })?)
    } else {
        let ep = resolve_llm_endpoint(state, &opts).await?;
        let glossary_pairs = Arc::new(run_blocking_io(|| load_glossary_pairs(&state.paths, None)));
        let sys_prompt = build_translation_system_prompt(&styles, state.age_rating(), &[]);
        preview_glossary_matcher = Some(GlossaryMatcher::new(&glossary_pairs));
        TranslationBackend::Llm {
            ep,
            sys_prompt,
            glossary: glossary_pairs,
        }
    };

    let compiled_glossary = run_blocking_io(|| {
        let glossary_terms = GlossaryManager::load(&state.paths.glossary_path());
        GlossaryManager::compile_replacements(&glossary_terms)
    });

    let sample_items: Vec<TranslationInputItem> = sample_with_idx
        .iter()
        .map(|(orig_i, e)| {
            let (spk_opt, g_code) = resolve_entry_speaker_and_gender(
                &e.source,
                e.speaker.as_deref(),
                &e.kind,
                &char_genders,
                &empty_rpg,
            );
            let window_start = (*orig_i).saturating_sub(6);
            let window: Vec<(&str, Option<&str>, &str, &str)> = extracted[window_start..=*orig_i]
                .iter()
                .map(|e| {
                    (e.source.as_str(), e.speaker.as_deref(), e.kind.as_str(), e.scene.as_str())
                })
                .collect();
            let prev_ctx = collect_prev_context_slice(
                &window,
                *orig_i - window_start,
                &char_genders,
                &empty_rpg,
            );
            TranslationInputItem {
                text: e.source.clone(),
                speaker: spk_opt,
                gender: Some(normalize_gender_tag(&g_code).to_string()),
                kind: Some(e.kind.clone()),
                prev_context: prev_ctx,
            }
        })
        .collect();

    let mut pairs_out = Vec::new();
    for chunk_idx in (0..sample_items.len()).step_by(10) {
        if state.cancel_flag.load(Ordering::SeqCst) {
            unload_llama_if_unused(state).await;
            emit(&app, json!({ "type": "preview_done", "ok": false, "error": "Пробный перевод отменён" }));
            return Ok(());
        }
        let end = (chunk_idx + 10).min(sample_items.len());
        emit(
            &app,
            json!({
                "type": "preview_status",
                "message": format!("Перевод пробных строк ({}/{})...", chunk_idx, sample_items.len())
            }),
        );
        let mut translated = translate_lines_with_backend(
            state,
            &mut backend,
            &sample_items[chunk_idx..end],
            &char_genders,
            preview_glossary_matcher.as_ref(),
        )
        .await?;
        for (i, tr_opt) in translated.iter_mut().enumerate() {
            let entry = &sample_with_idx[chunk_idx + i].1;
            let item = &sample_items[chunk_idx + i];
            let needs_single = match tr_opt.as_deref() {
                None => true,
                Some(raw) => {
                    is_untranslated_copy(&entry.source, raw)
                        || !check_entry_qa(&entry.source, raw).is_empty()
                }
            };
            if needs_single
                && let TranslationBackend::Llm {
                    ref ep,
                    ref sys_prompt,
                    ref glossary,
                } = backend
            {
                let item_chars = collect_batch_char_genders(std::slice::from_ref(item), &char_genders);
                let single_sources = std::slice::from_ref(&entry.source);
                let single_sys = match preview_glossary_matcher.as_ref() {
                    Some(matcher) => {
                        sys_for_batch_prepared(sys_prompt, matcher, single_sources, &item_chars)
                    }
                    None => sys_for_batch_ctx(sys_prompt, glossary, single_sources, &item_chars),
                };
                if let Ok(single) = state
                    .llm_client
                    .translate_single_with_context(
                        ep,
                        &single_sys,
                        item,
                        1,
                        Some(&state.cancel_flag),
                        None,
                    )
                    .await
                {
                    *tr_opt = Some(single);
                }
            }
        }
        for (i, tr_opt) in translated.into_iter().enumerate() {
            let entry = &sample_with_idx[chunk_idx + i].1;
            let tr = tr_opt
                .map(|raw| apply_glossary_preserving_tags(&raw, &compiled_glossary))
                .unwrap_or_default();
            let untrans = tr.trim().is_empty() || is_untranslated_copy(&entry.source, &tr);
            pairs_out.push(json!({
                "id": entry.id,
                "speaker": entry.speaker,
                "source": entry.source,
                "translation": if untrans { "" } else { tr.as_str() },
                "problem": if untrans { Value::String("Модель вернула оригинал без перевода".into()) } else { Value::Null },
            }));
        }
    }

    unload_llama_if_unused(state).await;
    emit(&app, json!({ "type": "preview_done", "ok": true, "pairs": pairs_out }));
    Ok(())
}

/// Returns `Ok(true)` when the translation completed, `Ok(false)` when it was
/// cancelled by the user, and `Err` when the run failed. The corresponding
/// `run_finished` event is emitted in every case.
pub async fn run_translation_pipeline(
    app: AppHandle,
    state: &AppState,
    opts: Value,
) -> Result<bool> {
    let res = run_translation_inner(app.clone(), state, opts).await;
    unload_llama_if_unused(state).await;
    match res {
        Ok(()) => Ok(!state.cancel_flag.load(Ordering::SeqCst)),
        Err(e) => {
            emit(
                &app,
                json!({
                    "type": "run_finished",
                    "success": false,
                    "cancelled": false,
                    "injected": false,
                    "errors": [e.to_string()],
                }),
            );
            Err(e)
        }
    }
}

fn merge_extracted_entries(
    mut existing: TranslationProject,
    fresh: Vec<kotodama_engines::types::ExtractedEntry>,
) -> TranslationProject {
    // Merge saved translations by (source, speaker, kind, scene) so identical lines
    // spoken by different characters / in different scenes do not overwrite each other.
    type MergeKey = (String, String, String, String);
    fn merge_key(source: &str, speaker: Option<&str>, kind: &str, scene: &str) -> MergeKey {
        (
            source.to_string(),
            speaker.unwrap_or("").trim().to_string(),
            kind.to_string(),
            scene.to_string(),
        )
    }
    let mut saved_by_key: HashMap<MergeKey, (String, String, String)> = HashMap::new();
    let mut manual_extras: Vec<ProjectEntry> = Vec::new();
    let fresh_sources: std::collections::HashSet<&str> =
        fresh.iter().map(|e| e.source.as_str()).collect();
    // Kept for backward compatibility: index the same data by source too, as a fallback
    // when speaker/kind/scene differ between old and newly extracted entries.
    let mut saved_by_source: HashMap<String, (String, String, String)> = HashMap::new();
    for e in existing.entries {
        if e.status == "manual" && !fresh_sources.contains(e.source.as_str()) && is_meaningful_text(&e.source) {
            manual_extras.push(e);
            continue;
        }
        if e.translation.trim().is_empty() {
            continue;
        }
        let key = merge_key(&e.source, e.speaker.as_deref(), &e.kind, &e.scene);
        let replace = match saved_by_key.get(&key) {
            None => true,
            Some((_, prev_status, _)) => e.status == "manual" && prev_status != "manual",
        };
        if replace {
            saved_by_key.insert(key, (e.translation.clone(), e.status.clone(), e.params_sig.clone()));
        }
        let src_replace = match saved_by_source.get(&e.source) {
            None => true,
            Some((_, prev_status, _)) => e.status == "manual" && prev_status != "manual",
        };
        if src_replace {
            saved_by_source.insert(e.source.clone(), (e.translation, e.status, e.params_sig));
        }
    }
    let mut merged: Vec<ProjectEntry> = fresh
        .into_iter()
        .map(|e| {
            let key = merge_key(&e.source, e.speaker.as_deref(), &e.kind, &e.scene);
            let (tr, st, sig) = saved_by_key
                .get(&key)
                .cloned()
                .or_else(|| saved_by_source.get(&e.source).cloned())
                .unwrap_or_else(|| (String::new(), "pending".into(), String::new()));
            ProjectEntry {
                id: e.id,
                source: e.source,
                translation: tr,
                speaker: e.speaker,
                kind: e.kind,
                scene: e.scene,
                status: st,
                params_sig: sig,
            }
        })
        .collect();
    merged.extend(manual_extras);
    existing.entries = merged;
    existing
}

/// Load `project.json` for a code path that is allowed to create/update a project.
/// A missing file is the only case treated as "no project yet". If a file exists
/// but cannot be read or parsed we copy it aside for recovery and return an error,
/// so the caller never replaces lost translations with an empty project.
fn load_project_for_update(proj_dir: &Path) -> Result<Option<TranslationProject>> {
    let path = proj_dir.join("project.json");
    match fs::metadata(&path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => bail!(
            "Не удалось проверить project.json ({}): {e}. Проект не изменён.",
            path.display()
        ),
    }
    match TranslationProject::load(proj_dir) {
        Ok(project) => Ok(Some(project)),
        Err(e) => {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let backup = proj_dir.join(format!("project.json.corrupt-{stamp}.bak"));
            match fs::copy(&path, &backup) {
                Ok(_) => bail!(
                    "Файл project.json повреждён или не читается ({e}). Перезапись остановлена. \
                     Исходный файл не изменён; его копия сохранена: {}",
                    backup.display()
                ),
                Err(copy_err) => bail!(
                    "Файл project.json повреждён или не читается ({e}). Перезапись остановлена, \
                     исходный файл не изменён. Не удалось сохранить копию ({}): {copy_err}",
                    backup.display()
                ),
            }
        }
    }
}

/// Load or create the working project for a translation run. A previous project
/// is always used as the working base, including for `force_fresh`: force-fresh
/// only changes which entries are queued for a fresh attempt, never discards the
/// existing translations/status/glossary/genders before a replacement is accepted.
fn prepare_project_for_run(
    proj_dir: &Path,
    game_path: &Path,
    det: &DetectResult,
    target_ids: Option<&std::collections::HashSet<String>>,
    mode: &str,
    force_fresh: bool,
) -> Result<TranslationProject> {
    let existing_project = load_project_for_update(proj_dir)?;
    let mut project = if let Some(mut existing) = existing_project {
        if force_fresh && !existing.entries.is_empty() {
            // Keep the previous project exactly as the working base. Extracting
            // or cleaning up here could drop entries before a replacement exists;
            // force-fresh only means the selection step queues fresh attempts.
        } else if target_ids.is_none()
            && let Ok(fresh) = extract_entries(game_path, det.engine_id)
            && !fresh.is_empty()
        {
            existing = merge_extracted_entries(existing, fresh);
        } else {
            // Fallback cleanup when re-extraction is unavailable.
            existing.entries.retain(|e| {
                is_meaningful_text(&e.source)
                    && !matches!(
                        e.speaker.as_deref(),
                        Some(
                            "voice"
                                | "style_prefix"
                                | "style_group"
                                | "size_group"
                                | "focus"
                                | "group"
                                | "id"
                                | "variant"
                                | "layout"
                                | "scrollbars"
                                | "play"
                                | "queue"
                                | "scene"
                                | "show"
                                | "sound"
                                | "music"
                                | "font"
                        )
                    )
            });
        }
        existing
    } else {
        let extracted = extract_entries(game_path, det.engine_id)?;
        TranslationProject {
            game_dir: det.path.clone(),
            game_name: det.name.clone(),
            engine: det.engine.clone(),
            mode: mode.to_string(),
            entries: extracted
                .into_iter()
                .map(|e| ProjectEntry {
                    id: e.id,
                    source: e.source,
                    translation: String::new(),
                    speaker: e.speaker,
                    kind: e.kind,
                    scene: e.scene,
                    status: "pending".into(),
                    params_sig: String::new(),
                })
                .collect(),
            forced_glossary: HashMap::new(),
            character_genders: HashMap::new(),
        }
    };
    project.mode = mode.to_string();
    {
        let mut all_pairs: Vec<(&str, &str)> = Vec::with_capacity(project.entries.len());
        for e in &project.entries {
            let spk = split_rpg_speaker_header(&e.source)
                .map(|h| h.speaker.trim())
                .or(e.speaker.as_deref())
                .unwrap_or("");
            all_pairs.push((spk, e.source.as_str()));
        }
        infer_and_seed_genders(&all_pairs, &mut project.character_genders);
    }
    project.save(proj_dir)?;
    Ok(project)
}

/// Reconcile snapshots and fold an injection outcome into the backup manifest.
/// Engines snapshot/journal before writing; this also recovers snapshots that an
/// engine wrote but did not get to register, and refuses to register modified
/// paths that have no snapshot (which would make the manifest un-restorable).
fn absorb_injection_outcome(
    proj_dir: &Path,
    game_path: &Path,
    outcome: &InjectionOutcome,
) -> Result<()> {
    BackupManager::reconcile_snapshots(proj_dir, game_path)?;
    for rel in &outcome.files_added {
        BackupManager::record_added_file(proj_dir, game_path, rel)?;
    }
    for abs_mod in &outcome.files_modified {
        let rel = Path::new(abs_mod)
            .strip_prefix(game_path)
            .map_err(|_| anyhow::anyhow!("Изменённый файл вне папки игры: {abs_mod}"))?
            .to_string_lossy()
            .replace('\\', "/");
        BackupManager::record_modified_file(proj_dir, game_path, &rel)?;
    }
    Ok(())
}

fn reconstruct_with_speaker(
    src: &str,
    body_tr: &str,
    speaker_map: &HashMap<String, String>,
) -> String {
    if let Some(hdr) = split_rpg_speaker_header(src)
        && let Some(tr_spk) = speaker_map.get(hdr.speaker.trim())
    {
        return format!("{}{tr_spk}{}{body_tr}", hdr.open_tags, hdr.close_tags);
    }
    body_tr.to_string()
}

/// Apply only checked results. A missing, untranslated or QA-rejected result
/// leaves the previous translation/status/signature untouched (and reports the
/// entry as missed), so force_fresh never persists an empty translation on
/// cancel/error. `allow_retry=false` accepts QA-flagged output for non-LLM paths.
fn apply_checked_results(
    project: &mut TranslationProject,
    chunk: &[usize],
    results: Vec<Option<String>>,
    apply_glossary: &dyn Fn(&str) -> String,
    speaker_map: &HashMap<String, String>,
    target_sigs: &[String],
    allow_retry: bool,
    status_tag: &str,
    tm_pending: &mut Vec<(String, String, String)>,
    done_count: &mut usize,
) -> (Vec<Value>, Vec<usize>) {
    let mut stream_rows = Vec::new();
    let mut missed = Vec::new();
    for (local_i, &entry_idx) in chunk.iter().enumerate() {
        let Some(raw_tr) = results.get(local_i).and_then(|o| o.as_deref()) else {
            missed.push(entry_idx);
            continue;
        };
        let full_raw = reconstruct_with_speaker(
            &project.entries[entry_idx].source,
            raw_tr,
            speaker_map,
        );
        let tr = apply_glossary(&full_raw);
        if is_untranslated_copy(&project.entries[entry_idx].source, &tr) {
            missed.push(entry_idx);
            continue;
        }
        let qa_ok = check_entry_qa(&project.entries[entry_idx].source, &tr).is_empty();
        if allow_retry && !qa_ok {
            missed.push(entry_idx);
            continue;
        }
        project.entries[entry_idx].translation = tr.clone();
        project.entries[entry_idx].status = status_tag.into();
        if qa_ok {
            project.entries[entry_idx].params_sig = target_sigs
                .get(entry_idx)
                .cloned()
                .unwrap_or_default();
            let entry_ref = &project.entries[entry_idx];
            let (_, g_code) = resolve_entry_speaker_and_gender(
                &entry_ref.source,
                entry_ref.speaker.as_deref(),
                &entry_ref.kind,
                &project.character_genders,
                speaker_map,
            );
            let tm_k = tm_cache_key_raw(&entry_ref.source, &entry_ref.kind, &g_code);
            tm_pending.push((tm_k, entry_ref.source.clone(), tr.clone()));
        } else {
            // The old signature described the previous text; a newly accepted
            // (even if QA-flagged) translation must not keep claiming it is current.
            project.entries[entry_idx].params_sig.clear();
        }
        *done_count += 1;
        stream_rows.push(json!({
            "id": format!("#{}", entry_idx + 1),
            "speaker": project.entries[entry_idx].speaker.clone().unwrap_or_else(|| "Диалог".into()),
            "source": project.entries[entry_idx].source,
            "translation": tr,
            "status": if qa_ok { "Одобрено" } else { "Ошибка" }
        }));
    }
    (stream_rows, missed)
}

#[derive(Default)]
struct SelectionOutcome {
    pending_indices: Vec<usize>,
    done_count: usize,
    memory_count: usize,
    refresh_planned: usize,
    cache_stream: Vec<Value>,
}

/// Decide which entries need a fresh attempt for this run. This is the real
/// selection path used by `run_translation_inner` (factored out so tests can
/// drive it without a Tauri AppHandle). It only reads/tags counters and TM cache
/// hits; it never clears an entry's previous translation or params signature.
fn select_entries_for_translation(
    project: &mut TranslationProject,
    force_fresh: bool,
    refresh_mode: &str,
    target_ids: Option<&std::collections::HashSet<String>>,
    target_sigs: &[String],
    tm_hits: &HashMap<String, String>,
    apply_glossary: &dyn Fn(&str) -> String,
) -> SelectionOutcome {
    let mut out = SelectionOutcome::default();
    let empty_rpg_for_tm = HashMap::new();
    for (idx, entry) in project.entries.iter_mut().enumerate() {
        if let Some(ids) = target_ids {
            if !ids.contains(&entry.id) {
                if !entry.translation.trim().is_empty() && entry.status != "pending" && entry.status != "failed" {
                    out.done_count += 1;
                }
                continue;
            }
            // Targeted re-translation: queue a fresh attempt but leave the entry
            // untouched until a checked replacement is accepted. A cancel/error
            // therefore preserves its translation, manual status and signature.
            out.pending_indices.push(idx);
            continue;
        }
        if entry.status != "manual" && !entry.translation.trim().is_empty() && has_unrestored_marker(&entry.translation) {
            let repaired = restore_tags(&entry.translation, &protect_tags(&entry.source));
            if !has_unrestored_marker(&repaired) && check_entry_qa(&entry.source, &repaired).is_empty() {
                entry.translation = apply_glossary(&repaired);
            }
        }
        let poisoned = entry.status != "manual"
            && !entry.translation.trim().is_empty()
            && (is_untranslated_copy(&entry.source, &entry.translation)
                || !check_entry_qa(&entry.source, &entry.translation).is_empty());
        let needs_refresh = entry_needs_refresh(entry, refresh_mode, &target_sigs[idx]);
        if !force_fresh
            && !needs_refresh
            && !poisoned
            && !entry.translation.trim().is_empty()
            && entry.status != "pending"
            && entry.status != "failed"
        {
            out.done_count += 1;
            continue;
        }
        let entry_tm_key = {
            let (_, g) = resolve_entry_speaker_and_gender(
                &entry.source,
                entry.speaker.as_deref(),
                &entry.kind,
                &project.character_genders,
                &empty_rpg_for_tm,
            );
            tm_cache_key_raw(&entry.source, &entry.kind, &g)
        };
        if !force_fresh
            && !needs_refresh
            && let Some(cached) = tm_hits.get(&entry_tm_key)
        {
            let repaired_cache = if has_unrestored_marker(cached) {
                restore_tags(cached, &protect_tags(&entry.source))
            } else {
                cached.clone()
            };
            if !is_untranslated_copy(&entry.source, &repaired_cache)
                && check_entry_qa(&entry.source, &repaired_cache).is_empty()
            {
                entry.translation = apply_glossary(&repaired_cache);
                entry.status = "memory".into();
                entry.params_sig = target_sigs[idx].clone();
                out.done_count += 1;
                out.memory_count += 1;
                if out.cache_stream.len() < 40 {
                    out.cache_stream.push(json!({
                        "id": format!("#{}", idx + 1),
                        "speaker": entry.speaker.clone().unwrap_or_else(|| "Диалог".into()),
                        "source": entry.source,
                        "translation": entry.translation,
                        "status": "Кэш"
                    }));
                }
                continue;
            }
        }
        if !(force_fresh || poisoned) && needs_refresh {
            out.refresh_planned += 1;
        }
        // Staged replacement: keep the previous translation, status and params
        // signature until a checked new result is accepted. A cancel/failure
        // below saves this old state, never an empty entry.
        out.pending_indices.push(idx);
    }
    out
}

/// Extract text into project.json only: no translator, no game files are touched.
pub fn extract_project_only(state: &AppState, game_dir_str: &str) -> Result<Value> {
    if state.cancel_flag.load(Ordering::SeqCst) {
        bail!("Извлечение отменено");
    }
    let det = detect_game(Path::new(game_dir_str));
    if !det.ok {
        bail!("{}", det.error.unwrap_or_else(|| "Игра не распознана".into()));
    }
    let game_path = PathBuf::from(&det.path);
    let proj_dir = TranslationProject::project_dir(&state.paths.projects_dir, &game_path);
    let existing = load_project_for_update(&proj_dir)?;
    let fresh = extract_entries(&game_path, det.engine_id)?;
    if state.cancel_flag.load(Ordering::SeqCst) {
        bail!("Извлечение отменено");
    }
    if fresh.is_empty() {
        bail!("В игре не найдено переводимых строк.");
    }
    let mut project = match existing {
        Some(existing) => merge_extracted_entries(existing, fresh),
        None => {
            let mode = state
                .settings
                .lock()
                .map(|s| s.mode.clone())
                .unwrap_or_else(|_| "local".into());
            TranslationProject {
                game_dir: det.path.clone(),
                game_name: det.name.clone(),
                engine: det.engine.clone(),
                mode,
                entries: fresh
                    .into_iter()
                    .map(|e| ProjectEntry {
                        id: e.id,
                        source: e.source,
                        translation: String::new(),
                        speaker: e.speaker,
                        kind: e.kind,
                        scene: e.scene,
                        status: "pending".into(),
                        params_sig: String::new(),
                    })
                    .collect(),
                forced_glossary: HashMap::new(),
                character_genders: HashMap::new(),
            }
        }
    };
    {
        let mut all_pairs: Vec<(&str, &str)> = Vec::with_capacity(project.entries.len());
        for e in &project.entries {
            let spk = split_rpg_speaker_header(&e.source)
                .map(|h| h.speaker.trim())
                .or(e.speaker.as_deref())
                .unwrap_or("");
            all_pairs.push((spk, e.source.as_str()));
        }
        infer_and_seed_genders(&all_pairs, &mut project.character_genders);
    }
    if state.cancel_flag.load(Ordering::SeqCst) {
        bail!("Извлечение отменено");
    }
    project.save(&proj_dir)?;
    let total = project.entries.len();
    let translated = project.entries.iter().filter(|e| !e.translation.trim().is_empty()).count();
    let pending = total.saturating_sub(translated);
    Ok(json!({
        "ok": true,
        "total": total,
        "translated": translated,
        "pending": pending,
        "message": format!("Текст извлечён: {total} строк, {pending} ждут перевода."),
    }))
}

async fn run_translation_inner(app: AppHandle, state: &AppState, opts: Value) -> Result<()> {
    let game_dir_str = opts.get("game_dir").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let force_fresh = opts.get("force_fresh").and_then(|v| v.as_bool()).unwrap_or(false);
    let refresh_mode = opts
        .get("refresh_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mode = opts.get("mode").and_then(|v| v.as_str()).unwrap_or("local").to_string();
    let auto_font = opts.get("auto_font").and_then(|v| v.as_bool()).unwrap_or(true);
    let backup_saves = opts.get("backup_saves").and_then(|v| v.as_bool()).unwrap_or(true);
    let install_urm = opts.get("install_urm").and_then(|v| v.as_bool()).unwrap_or(true);
    let styles: Vec<String> = opts
        .get("styles")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_else(|| crate::lock_unpoisoned(&state.active_styles).clone());

    emit(&app, json!({ "type": "stage", "id": "detect", "title": "Определение движка" }));
    let det = run_blocking_io(|| detect_game(Path::new(&game_dir_str)));
    if !det.ok {
        bail!("{}", det.error.unwrap_or_else(|| "Игра не распознана".into()));
    }
    let game_path = PathBuf::from(&det.path);
    let proj_dir = TranslationProject::project_dir(&state.paths.projects_dir, &game_path);

    // Recover snapshots/legacy added entries left by a previous interrupted run
    // before this run modifies more files.
    run_blocking_io(|| BackupManager::reconcile_snapshots(&proj_dir, &game_path))?;

    emit(&app, json!({ "type": "stage", "id": "prepare", "title": "Резервная копия сохранений" }));
    if backup_saves {
        match run_blocking_io(|| SaveSentinel::backup_saves(&game_path)) {
            Ok((cnt, _)) if cnt > 0 => {
                emit(&app, json!({ "type": "log", "message": format!("SaveSentinel: сохранено файлов: {cnt}") }));
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!("SaveSentinel backup failed: {e}");
                emit(
                    &app,
                    json!({
                        "type": "log",
                        "level": "warning",
                        "message": format!("Не удалось создать резервную копию сохранений игры: {e}")
                    }),
                );
            }
        }
    }

    let target_ids: Option<std::collections::HashSet<String>> = opts
        .get("target_ids")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .filter(|s: &std::collections::HashSet<String>| !s.is_empty());

    emit(&app, json!({ "type": "stage", "id": "extract", "title": "Извлечение текста игры" }));
    let mut project = run_blocking_io(|| {
        prepare_project_for_run(
            &proj_dir,
            &game_path,
            &det,
            target_ids.as_ref(),
            &mode,
            force_fresh,
        )
    })?;

    let total = project.entries.len();
    if total == 0 {
        bail!("В игре не найдено переводимых строк.");
    }

    emit(&app, json!({ "type": "stage", "id": "translator", "title": "Запуск переводчика" }));
    let glossary_pairs = run_blocking_io(|| load_glossary_pairs(&state.paths, Some(&project)));
    let target_sigs = run_blocking_io(|| {
        compute_project_target_sigs(
            &project.entries,
            state,
            &opts,
            &styles,
            &project.character_genders,
            &glossary_pairs,
        )
    });
    let backend = if mode == "machine" {
        TranslationBackend::Machine(run_blocking_io(|| {
            OpusMtTranslator::load(&state.paths.models_dir, &state.paths.resources_dir)
        })?)
    } else {
        let ep = resolve_llm_endpoint(state, &opts).await?;
        let sys_prompt = build_translation_system_prompt(&styles, state.age_rating(), &[]);
        TranslationBackend::Llm {
            ep,
            sys_prompt,
            glossary: Arc::new(glossary_pairs),
        }
    };

    emit(&app, json!({ "type": "stage", "id": "translate", "title": "Перевод строк" }));
    let compiled_glossary = run_blocking_io(|| {
        let glossary_terms = GlossaryManager::load(&state.paths.glossary_path());
        GlossaryManager::compile_replacements(&glossary_terms)
    });

    let ns = det.engine_short.clone();
    let tm = run_blocking_io(|| TranslationMemory::open(&state.paths.tm_db_path()))?;
    let empty_rpg_for_tm = HashMap::new();
    let all_keys: Vec<String> = project
        .entries
        .iter()
        .map(|e| {
            let (_, g) = resolve_entry_speaker_and_gender(
                &e.source,
                e.speaker.as_deref(),
                &e.kind,
                &project.character_genders,
                &empty_rpg_for_tm,
            );
            tm_cache_key_raw(&e.source, &e.kind, &g)
        })
        .collect();
    let tm_hits_vec = run_blocking_io(|| tm.get_many(&ns, &all_keys, force_fresh))?;
    let tm_hits: HashMap<String, String> = tm_hits_vec.into_iter().collect();
    drop(tm);

    let apply_glossary = |raw: &str| -> String {
        apply_glossary_preserving_tags(raw, &compiled_glossary)
    };
    let selection = select_entries_for_translation(
        &mut project,
        force_fresh,
        &refresh_mode,
        target_ids.as_ref(),
        &target_sigs,
        &tm_hits,
        &apply_glossary,
    );
    let SelectionOutcome {
        pending_indices,
        done_count,
        memory_count,
        refresh_planned,
        cache_stream,
    } = selection;
    let mut done_count = done_count;
    let mut failed_count = 0usize;
    // `select_entries_for_translation` may already have changed statuses from
    // TM hits, so the project starts dirty until the first successful save.
    let mut project_dirty = true;

    if refresh_planned > 0 {
        emit(
            &app,
            json!({
                "type": "log",
                "message": format!("Умное обновление перевода ({refresh_mode}): отобрано строк к обновлению — {refresh_planned}; ручные правки и уже актуальные строки сохранены.")
            }),
        );
    }

    if !cache_stream.is_empty() {
        emit(&app, json!({ "type": "stream_batch", "entries": cache_stream }));
    }
    emit(&app, json!({ "type": "progress", "done": done_count, "total": total, "memory": memory_count, "failed": failed_count, "message": "Подготовка батчей..." }));

    let mut backend = backend;
    let mut rpg_speaker_map: HashMap<String, String> = HashMap::new();
    if !pending_indices.is_empty() {
        let mut unique_speakers: Vec<String> = Vec::new();
        let mut seen_spk = std::collections::HashSet::new();
        for &idx in &pending_indices {
            if let Some(hdr) = split_rpg_speaker_header(&project.entries[idx].source) {
                let spk = hdr.speaker.trim();
                if !spk.is_empty() && seen_spk.insert(spk.to_string()) {
                    let gloss = apply_glossary(spk);
                    if !is_untranslated_copy(spk, &gloss) {
                        rpg_speaker_map.insert(spk.to_string(), gloss);
                    } else {
                        unique_speakers.push(spk.to_string());
                    }
                }
            }
        }
        for e in &project.entries {
            if unique_speakers.is_empty() {
                break;
            }
            if !e.translation.trim().is_empty()
                && check_entry_qa(&e.source, &e.translation).is_empty()
                && let Some(src_hdr) = split_rpg_speaker_header(&e.source)
                && let Some(tr_hdr) = split_rpg_speaker_header(&e.translation)
                && !is_untranslated_copy(src_hdr.speaker, tr_hdr.speaker)
                && seen_spk.contains(src_hdr.speaker.trim())
            {
                rpg_speaker_map
                    .entry(src_hdr.speaker.trim().to_string())
                    .or_insert_with(|| tr_hdr.speaker.trim().to_string());
            }
        }
        unique_speakers.retain(|s| !rpg_speaker_map.contains_key(s));
        if !unique_speakers.is_empty() {
            match backend {
                TranslationBackend::Llm {
                    ref ep,
                    ref sys_prompt,
                    ref glossary,
                } => {
                    for ch in unique_speakers.chunks(20) {
                        if state.cancel_flag.load(Ordering::SeqCst) {
                            break;
                        }
                        let ch_sys = sys_for_batch(sys_prompt, glossary, ch);
                        if let Ok(res) = state
                            .llm_client
                            .translate_batch_cancellable(
                                ep,
                                &ch_sys,
                                ch,
                                2,
                                Some(&state.cancel_flag),
                                None,
                            )
                            .await
                        {
                            for (s, tr_opt) in ch.iter().zip(res) {
                                if let Some(tr) = tr_opt {
                                    let g = apply_glossary(tr.trim());
                                    if !g.is_empty() && !is_untranslated_copy(s, &g) {
                                        rpg_speaker_map.insert(s.clone(), g);
                                    }
                                }
                            }
                        }
                        for s in ch {
                            if state.cancel_flag.load(Ordering::SeqCst) {
                                break;
                            }
                            if !rpg_speaker_map.contains_key(s) {
                                let single_sys = sys_for_batch(sys_prompt, glossary, std::slice::from_ref(s));
                                if let Ok(tr) = state
                                    .llm_client
                                    .translate_single_cancellable(
                                        ep,
                                        &single_sys,
                                        s,
                                        1,
                                        Some(&state.cancel_flag),
                                        None,
                                    )
                                    .await
                                {
                                    let g = apply_glossary(tr.trim());
                                    if !g.is_empty() && !is_untranslated_copy(s, &g) {
                                        rpg_speaker_map.insert(s.clone(), g);
                                    }
                                }
                            }
                        }
                    }
                }
                TranslationBackend::Machine(ref mut mt) => {
                    for s in &unique_speakers {
                        if let Ok(tr) = mt.translate_line(s) {
                            let g = apply_glossary(tr.trim());
                            if !g.is_empty() {
                                rpg_speaker_map.insert(s.clone(), g);
                            }
                        }
                    }
                }
            }
        }
    }

    fn prepare_payload(src: &str, speaker_map: &HashMap<String, String>) -> String {
        if let Some(hdr) = split_rpg_speaker_header(src)
            && speaker_map.contains_key(hdr.speaker.trim())
        {
            return hdr.body.to_string();
        }
        src.to_string()
    }

    let mut tm_write = run_blocking_io(|| TranslationMemory::open(&state.paths.tm_db_path()))?;
    let mut tm_pending: Vec<(String, String, String)> = Vec::new();
    let mut batches_since_save = 0usize;

    match backend {
        TranslationBackend::Llm {
            ep,
            sys_prompt,
            glossary,
        } => {
            let glossary_matcher = GlossaryMatcher::new(&glossary);
            let settings_parallel = state
                .settings
                .lock()
                .map(|s| s.cloud_parallel.clamp(1, 16) as usize)
                .unwrap_or(4);
            let is_local_srv = ep.base_url.contains("127.0.0.1") || ep.base_url.contains("localhost");
            let is_gemini = ep.base_url.contains("generativelanguage.googleapis.com");
            let batch_size = if is_local_srv {
                6
            } else if is_gemini {
                40
            } else {
                18
            };
            let concurrency = if is_local_srv {
                state
                    .llama_server
                    .lock()
                    .await
                    .as_ref()
                    .map(|s| s.parallel.clamp(1, 4) as usize)
                    .unwrap_or(2)
            } else if is_gemini {
                settings_parallel.min(2)
            } else {
                settings_parallel
            };
            let max_retries = if is_local_srv { 2 } else { 4 };
            let shared_cooldown = Arc::new(tokio::sync::Mutex::new(std::time::Instant::now()));
            let sem = Arc::new(Semaphore::new(concurrency.max(1)));
            let speaker_map_arc = Arc::new(rpg_speaker_map);
            let char_genders_arc = Arc::new(project.character_genders.clone());

            let chunks: Vec<Vec<usize>> = pending_indices
                .chunks(batch_size)
                .map(|c| c.to_vec())
                .collect();
            let mut next_chunk = 0usize;
            let mut join_set: tokio::task::JoinSet<(Vec<usize>, u8, Result<Vec<Option<String>>>)> =
                tokio::task::JoinSet::new();

            let spawn_stage = |js: &mut tokio::task::JoinSet<(Vec<usize>, u8, Result<Vec<Option<String>>>)>,
                               entries: &[ProjectEntry],
                               sub_vec: Vec<usize>,
                               stage: u8| {
                let batch_items: Vec<TranslationInputItem> = sub_vec
                    .iter()
                    .enumerate()
                    .map(|(pos, &i)| {
                        let e = &entries[i];
                        let (spk_opt, g_code) = resolve_entry_speaker_and_gender(
                            &e.source,
                            e.speaker.as_deref(),
                            &e.kind,
                            &char_genders_arc,
                            &speaker_map_arc,
                        );
                        let prev_ctx = if pos == 0 {
                            collect_prev_context_entries(
                                entries,
                                i,
                                &char_genders_arc,
                                &speaker_map_arc,
                            )
                        } else {
                            Vec::new()
                        };
                        TranslationInputItem {
                            text: prepare_payload(&e.source, &speaker_map_arc),
                            speaker: spk_opt,
                            gender: Some(normalize_gender_tag(&g_code).to_string()),
                            kind: Some(e.kind.clone()),
                            prev_context: prev_ctx,
                        }
                    })
                    .collect();
                let batch_sources: Vec<String> =
                    batch_items.iter().map(|it| it.text.clone()).collect();
                let batch_chars = collect_batch_char_genders(&batch_items, &char_genders_arc);
                let sys_c = sys_for_batch_prepared(
                    &sys_prompt,
                    &glossary_matcher,
                    &batch_sources,
                    &batch_chars,
                );
                let client = state.llm_client.clone();
                let ep_c = ep.clone();
                let cancel_c = state.cancel_flag.clone();
                let cd_c = shared_cooldown.clone();
                let sem_c = sem.clone();
                js.spawn(async move {
                    let _permit = sem_c.acquire_owned().await.ok();
                    let res = if stage >= 2 {
                        client
                            .translate_single_with_context(
                                &ep_c,
                                &sys_c,
                                &batch_items[0],
                                max_retries,
                                Some(&cancel_c),
                                Some(&cd_c),
                            )
                            .await
                            .map(|s| vec![Some(s)])
                    } else {
                        client
                            .translate_batch_with_context(
                                &ep_c,
                                &sys_c,
                                &batch_items,
                                max_retries,
                                Some(&cancel_c),
                                Some(&cd_c),
                            )
                            .await
                    };
                    (sub_vec, stage, res)
                });
            };

            while next_chunk < chunks.len() || !join_set.is_empty() {
                if state.cancel_flag.load(Ordering::SeqCst) {
                    join_set.abort_all();
                    if !tm_pending.is_empty() {
                        if let Err(e) = run_blocking_io(|| tm_write.put_many(&ns, &tm_pending)) {
                            tracing::warn!("TM save failed: {e}");
                            emit(
                                &app,
                                json!({
                                    "type": "log",
                                    "level": "warning",
                                    "message": format!("Не удалось сохранить память переводов: {e}")
                                }),
                            );
                        }
                        tm_pending.clear();
                    }
                    run_blocking_io(|| project.save(&proj_dir))?;
                    emit(
                        &app,
                        json!({
                            "type": "run_finished",
                            "success": false,
                            "cancelled": true,
                            "injected": false,
                            "stats": { "total": total, "translated": done_count, "memory": memory_count, "failed": failed_count }
                        }),
                    );
                    return Ok(());
                }

                while join_set.len() < concurrency && next_chunk < chunks.len() {
                    let chunk = chunks[next_chunk].clone();
                    next_chunk += 1;
                    spawn_stage(&mut join_set, &project.entries, chunk, 0);
                }

                if let Some(joined) = join_set.join_next().await {
                    match joined {
                        Ok((chunk, stage, Ok(results))) => {
                            let (mut stream_rows, missed) = apply_checked_results(
                                &mut project,
                                &chunk,
                                results,
                                &apply_glossary,
                                &speaker_map_arc,
                                &target_sigs,
                                stage < 2,
                                "ai",
                                &mut tm_pending,
                                &mut done_count,
                            );
                            project_dirty = true;
                            if !missed.is_empty() {
                                project_dirty = true;
                                if stage == 0 {
                                    let sub_size = if is_gemini { 10 } else { 2 };
                                    for sub in missed.chunks(sub_size) {
                                        let sub_vec = sub.to_vec();
                                        let next_stage = if sub_vec.len() == 1 { 2u8 } else { 1u8 };
                                        spawn_stage(&mut join_set, &project.entries, sub_vec, next_stage);
                                    }
                                } else if stage == 1 {
                                    for &entry_idx in &missed {
                                        spawn_stage(&mut join_set, &project.entries, vec![entry_idx], 2);
                                    }
                                } else {
                                    for entry_idx in missed {
                                        if project.entries[entry_idx].translation.trim().is_empty() {
                                            project.entries[entry_idx].status = "failed".into();
                                        }
                                        failed_count += 1;
                                        stream_rows.push(json!({
                                            "id": format!("#{}", entry_idx + 1),
                                            "speaker": project.entries[entry_idx].speaker.clone().unwrap_or_else(|| "Диалог".into()),
                                            "source": project.entries[entry_idx].source,
                                            "translation": if project.entries[entry_idx].translation.trim().is_empty() {
                                                "Не переведено — требует ручной правки".to_string()
                                            } else {
                                                format!("[Оставлен старый] {}", project.entries[entry_idx].translation)
                                            },
                                            "status": "Ошибка"
                                        }));
                                    }
                                }
                            }
                            batches_since_save += 1;
                            if batches_since_save >= 10 || (next_chunk >= chunks.len() && join_set.is_empty()) {
                                if !tm_pending.is_empty() {
                                    if let Err(e) = run_blocking_io(|| tm_write.put_many(&ns, &tm_pending)) {
                                        tracing::warn!("TM save failed: {e}");
                                        emit(
                                            &app,
                                            json!({
                                                "type": "log",
                                                "level": "warning",
                                                "message": format!("Не удалось сохранить память переводов: {e}")
                                            }),
                                        );
                                    }
                                    tm_pending.clear();
                                }
                                if let Err(e) = run_blocking_io(|| project.save(&proj_dir)) {
                                    return Err(anyhow::anyhow!(
                                        "Не удалось сохранить перевод в проект ({e}). Внедрение отменено, чтобы не записать несохранённые данные."
                                    ));
                                }
                                project_dirty = false;
                                batches_since_save = 0;
                            }
                            if !stream_rows.is_empty() {
                                emit(&app, json!({ "type": "stream_batch", "entries": stream_rows }));
                            }
                            emit(&app, json!({ "type": "progress", "done": done_count, "total": total, "memory": memory_count, "failed": failed_count, "message": "Перевод..." }));
                        }
                        Ok((chunk, stage, Err(err))) => {
                            project_dirty = true;
                            let err_str = err.to_string();
                            if state.cancel_flag.load(Ordering::SeqCst) || err_str.contains("Отменено пользователем") {
                                continue;
                            }
                            let is_rate_limit = err_str.contains("RATE_LIMIT:") || err_str.contains("HTTP 429");
                            if stage == 0 && !is_rate_limit && chunk.len() >= 2 {
                                let mid = (chunk.len() / 2).max(1);
                                for sub in chunk.chunks(mid) {
                                    let sub_vec = sub.to_vec();
                                    let next_stage = if sub_vec.len() == 1 { 2u8 } else { 1u8 };
                                    spawn_stage(&mut join_set, &project.entries, sub_vec, next_stage);
                                }
                            } else if stage == 1 && !is_rate_limit {
                                // Fall back every failed small JSON sub-batch cleanly to 1-by-1 plain-text calls.
                                for &entry_idx in &chunk {
                                    spawn_stage(&mut join_set, &project.entries, vec![entry_idx], 2);
                                }
                            } else {
                                let mut stream_rows = Vec::new();
                                for &entry_idx in &chunk {
                                    if project.entries[entry_idx].translation.trim().is_empty() {
                                        project.entries[entry_idx].status = "failed".into();
                                    }
                                    stream_rows.push(json!({
                                        "id": format!("#{}", entry_idx + 1),
                                        "speaker": project.entries[entry_idx].speaker.clone().unwrap_or_else(|| "Диалог".into()),
                                        "source": project.entries[entry_idx].source,
                                        "translation": if project.entries[entry_idx].translation.trim().is_empty() {
                                            "Не переведено — требует ручной правки".to_string()
                                        } else {
                                            format!("[Оставлен старый] {}", project.entries[entry_idx].translation)
                                        },
                                        "status": "Ошибка"
                                    }));
                                }
                                failed_count += chunk.len();
                                tracing::warn!("Batch failed ({} lines): {err_str}", chunk.len());
                                emit(&app, json!({ "type": "log", "level": "warning", "message": format!("Ошибка батча ({} строк): {err_str}", chunk.len()) }));
                                if !stream_rows.is_empty() {
                                    emit(&app, json!({ "type": "stream_batch", "entries": stream_rows }));
                                }
                                emit(&app, json!({ "type": "progress", "done": done_count, "total": total, "memory": memory_count, "failed": failed_count, "message": if is_rate_limit { "Лимит запросов API — часть строк пропущена" } else { "Перевод (повтор/пропуск)..." } }));
                            }
                        }
                        Err(join_err) => {
                            tracing::warn!("Batch task join error: {join_err}");
                            emit(&app, json!({ "type": "log", "level": "warning", "message": format!("Задача батча прервана: {join_err}") }));
                        }
                    }
                }
            }
        }
        TranslationBackend::Machine(mt) => {
            let batch_size = 16usize;
            let mut mt_backend = TranslationBackend::Machine(mt);
            let chunks: Vec<&[usize]> = pending_indices.chunks(batch_size).collect();
            let total_chunks = chunks.len();
            for (c_idx, chunk) in chunks.into_iter().enumerate() {
                if state.cancel_flag.load(Ordering::SeqCst) {
                    if !tm_pending.is_empty() {
                        if let Err(e) = run_blocking_io(|| tm_write.put_many(&ns, &tm_pending)) {
                            tracing::warn!("TM save failed: {e}");
                            emit(
                                &app,
                                json!({
                                    "type": "log",
                                    "level": "warning",
                                    "message": format!("Не удалось сохранить память переводов: {e}")
                                }),
                            );
                        }
                        tm_pending.clear();
                    }
                    run_blocking_io(|| project.save(&proj_dir))?;
                    emit(
                        &app,
                        json!({
                            "type": "run_finished",
                            "success": false,
                            "cancelled": true,
                            "injected": false,
                            "stats": { "total": total, "translated": done_count, "memory": memory_count, "failed": failed_count }
                        }),
                    );
                    return Ok(());
                }

                let empty_rpg = HashMap::new();
                let batch_items: Vec<TranslationInputItem> = chunk
                    .iter()
                    .map(|&i| TranslationInputItem::plain(prepare_payload(&project.entries[i].source, &rpg_speaker_map)))
                    .collect();

                match translate_lines_with_backend(
                    state,
                    &mut mt_backend,
                    &batch_items,
                    &empty_rpg,
                    None,
                )
                .await
                {
                    Ok(results) => {
                        let (mut stream_rows, missed) = apply_checked_results(
                            &mut project,
                            chunk,
                            results,
                            &apply_glossary,
                            &rpg_speaker_map,
                            &target_sigs,
                            false,
                            "machine",
                            &mut tm_pending,
                            &mut done_count,
                        );
                        project_dirty = true;
                        for entry_idx in missed {
                            if project.entries[entry_idx].translation.trim().is_empty() {
                                project.entries[entry_idx].status = "failed".into();
                            }
                            failed_count += 1;
                            stream_rows.push(json!({
                                "id": format!("#{}", entry_idx + 1),
                                "speaker": project.entries[entry_idx].speaker.clone().unwrap_or_else(|| "Диалог".into()),
                                "source": project.entries[entry_idx].source,
                                "translation": if project.entries[entry_idx].translation.trim().is_empty() {
                                    "Не переведено — требует ручной правки".to_string()
                                } else {
                                    format!("[Оставлен старый] {}", project.entries[entry_idx].translation)
                                },
                                "status": "Ошибка"
                            }));
                        }
                        batches_since_save += 1;
                        if batches_since_save >= 10 || c_idx + 1 == total_chunks {
                            if !tm_pending.is_empty() {
                                if let Err(e) = run_blocking_io(|| tm_write.put_many(&ns, &tm_pending)) {
                                    tracing::warn!("TM save failed: {e}");
                                    emit(
                                        &app,
                                        json!({
                                            "type": "log",
                                            "level": "warning",
                                            "message": format!("Не удалось сохранить память переводов: {e}")
                                        }),
                                    );
                                }
                                tm_pending.clear();
                            }
                            if let Err(e) = run_blocking_io(|| project.save(&proj_dir)) {
                                return Err(anyhow::anyhow!(
                                    "Не удалось сохранить перевод в проект ({e}). Внедрение отменено, чтобы не записать несохранённые данные."
                                ));
                            }
                            project_dirty = false;
                            batches_since_save = 0;
                        }
                        if !stream_rows.is_empty() {
                            emit(&app, json!({ "type": "stream_batch", "entries": stream_rows }));
                        }
                        emit(&app, json!({ "type": "progress", "done": done_count, "total": total, "memory": memory_count, "failed": failed_count, "message": "Перевод..." }));
                    }
                    Err(err) => {
                        project_dirty = true;
                        for &entry_idx in chunk {
                            if project.entries[entry_idx].translation.trim().is_empty() {
                                project.entries[entry_idx].status = "failed".into();
                            }
                        }
                        failed_count += chunk.len();
                        emit(&app, json!({ "type": "log", "level": "warning", "message": format!("Ошибка батча: {err}") }));
                        emit(&app, json!({ "type": "progress", "done": done_count, "total": total, "memory": memory_count, "failed": failed_count, "message": "Ошибка батча" }));
                    }
                }
            }
        }
    }
    // Cancellation can arrive after the last batch/join but before injection.
    // Never start writing into the game in that window; keep the accepted progress.
    if state.cancel_flag.load(Ordering::SeqCst) {
        if !tm_pending.is_empty() {
            if let Err(e) = run_blocking_io(|| tm_write.put_many(&ns, &tm_pending)) {
                tracing::warn!("TM save failed: {e}");
                emit(
                    &app,
                    json!({
                        "type": "log",
                        "level": "warning",
                        "message": format!("Не удалось сохранить память переводов: {e}")
                    }),
                );
            }
            tm_pending.clear();
        }
        if let Err(e) = run_blocking_io(|| project.save(&proj_dir)) {
            return Err(anyhow::anyhow!(
                "Отмена получена, но не удалось сохранить уже полученный перевод ({e}). Внедрение отменено."
            ));
        }
        emit(
            &app,
            json!({
                "type": "run_finished",
                "success": false,
                "cancelled": true,
                "injected": false,
                "stats": { "total": total, "translated": done_count, "memory": memory_count, "failed": failed_count }
            }),
        );
        return Ok(());
    }
    if !tm_pending.is_empty() {
        if let Err(e) = run_blocking_io(|| tm_write.put_many(&ns, &tm_pending)) {
            tracing::warn!("TM save failed: {e}");
            emit(
                &app,
                json!({
                    "type": "log",
                    "level": "warning",
                    "message": format!("Не удалось сохранить память переводов: {e}")
                }),
            );
        }
    }
    if project_dirty {
        if let Err(e) = run_blocking_io(|| project.save(&proj_dir)) {
            return Err(anyhow::anyhow!(format!(
                "Не удалось сохранить перевод в проект ({e}). Внедрение отменено, чтобы не записать несохранённые данные."
            )));
        }
    }

    emit(&app, json!({ "type": "stage", "id": "inject", "title": "Внедрение перевода" }));
    let mut id_to_tr = HashMap::new();
    let mut pairs = Vec::new();
    for e in &project.entries {
        if !e.translation.trim().is_empty() {
            id_to_tr.insert(e.id.clone(), e.translation.clone());
            pairs.push((e.source.clone(), e.translation.clone()));
        }
    }
    let backup_root = BackupManager::backup_root(&proj_dir);
    let outcome = run_blocking_io(|| -> Result<InjectionOutcome> {
        match inject_entries(
            &game_path,
            det.engine_id,
            &id_to_tr,
            &pairs,
            Some(&backup_root),
            Some(&state.paths.resources_dir),
        ) {
            Ok(outcome) => Ok(outcome),
            Err(e) => {
                // Unity/Ren'Py journal each file before writing; other engines only
                // write snapshots. Fold any such snapshots into the manifest so a
                // partial run is still restorable.
                if let Err(re) = BackupManager::reconcile_snapshots(&proj_dir, &game_path) {
                    return Err(anyhow::anyhow!(
                        "Внедрение перевода не удалось: {e}. Дополнительно не удалось зафиксировать \
                         снимки в манифесте бэкапа ({re}); снимки сохранены в backup/files, но \
                         восстановление может быть неполным."
                    ));
                }
                Err(e)
            }
        }
    })?;
    let mut post_warnings: Vec<String> = outcome.warnings.clone();
    let mut manifest_ok = true;
    if let Err(e) = run_blocking_io(|| absorb_injection_outcome(&proj_dir, &game_path, &outcome)) {
        tracing::warn!("Backup manifest update failed: {e}");
        manifest_ok = false;
        post_warnings.push(format!("Манифест бэкапа может быть неполным: {e}"));
        emit(
            &app,
            json!({ "type": "log", "level": "warning", "message": format!("Не удалось обновить манифест бэкапа: {e}") }),
        );
    }
    if !manifest_ok {
        tracing::warn!("Backup manifest is incomplete; restore may not cover every file.");
    }

    // Injection itself is synchronous and cannot be safely interrupted. Check
    // cancellation again before the optional font/URM stages and report honestly
    // that the translation was already injected.
    if state.cancel_flag.load(Ordering::SeqCst) {
        emit(
            &app,
            json!({
                "type": "run_finished",
                "success": false,
                "cancelled": true,
                "injected": true,
                "warnings": post_warnings,
                "font_ok": false,
                "message": "Отменено после внедрения перевода: шрифты и URM не применялись.",
                "stats": { "total": total, "translated": done_count, "memory": memory_count, "failed": failed_count }
            }),
        );
        return Ok(());
    }

    emit(&app, json!({ "type": "stage", "id": "font", "title": "Шрифты" }));
    let mut font_ok = true;
    if auto_font {
        match run_blocking_io(|| {
            FontFixer::fix_with_project(&game_path, &state.paths.resources_dir, Some(&proj_dir))
        }) {
            Ok(outcome) => {
                let font_outcome = InjectionOutcome {
                    files_modified: outcome
                        .modified_files
                        .iter()
                        .map(|rel| game_path.join(rel).display().to_string())
                        .collect(),
                    files_added: outcome.added_files.clone(),
                    warnings: Vec::new(),
                };
                if let Err(e) =
                    run_blocking_io(|| absorb_injection_outcome(&proj_dir, &game_path, &font_outcome))
                {
                    font_ok = false;
                    post_warnings.push(format!("Манифест шрифтов неполный: {e}"));
                    emit(
                        &app,
                        json!({ "type": "log", "level": "warning", "message": format!("Не удалось зафиксировать шрифты в манифесте бэкапа: {e}") }),
                    );
                }
            }
            Err(e) => {
                font_ok = false;
                post_warnings.push(format!("Не удалось применить шрифт: {e}"));
                emit(&app, json!({ "type": "log", "level": "warning", "message": format!("Шрифт не применён: {e}") }));
            }
        }
    }
    if state.cancel_flag.load(Ordering::SeqCst) {
        emit(
            &app,
            json!({
                "type": "run_finished",
                "success": false,
                "cancelled": true,
                "injected": true,
                "warnings": post_warnings,
                "font_ok": font_ok,
                "message": "Отменено после внедрения перевода и шрифтов: URM не устанавливался.",
                "stats": { "total": total, "translated": done_count, "memory": memory_count, "failed": failed_count }
            }),
        );
        return Ok(());
    }
    if install_urm && det.engine_id == EngineKind::RenPy {
        let urm_src = state.paths.tools_dir.join("urm").join("0x52_URM.rpa");
        let urm_dst = game_path.join("game").join("0x52_URM.rpa");
        if urm_src.is_file() && !urm_dst.exists() {
            // Write-ahead: record the new path before copying the file.
            if let Err(e) = run_blocking_io(|| {
                BackupManager::record_added_file(&proj_dir, &game_path, "game/0x52_URM.rpa")
            }) {
                tracing::warn!("record_added_file(URM) failed: {e}");
                post_warnings.push(format!("Не удалось зафиксировать 0x52_URM.rpa в манифесте; установка отменена: {e}"));
            } else {
                match run_blocking_io(|| fs::copy(&urm_src, &urm_dst)) {
                    Ok(_) => {}
                    Err(e) => {
                        post_warnings.push(format!("Не удалось установить 0x52_URM.rpa: {e}"));
                        emit(&app, json!({ "type": "log", "level": "warning", "message": format!("URM не установлен: {e}") }));
                    }
                }
            }
        }
    }

    emit(
        &app,
        json!({
            "type": "run_finished",
            "success": true,
            "cancelled": false,
            "injected": true,
            "found": format!("{} строк ({})", total, det.engine),
            "warnings": post_warnings,
            "font_ok": font_ok,
            "stats": {
                "total": total,
                "translated": done_count,
                "memory": memory_count,
                "failed": failed_count
            }
        }),
    );
    Ok(())
}

/// Preview counts for the Start Action Menu without modifying `project.json` on disk.
pub fn build_refresh_preview(state: &AppState, opts: &Value) -> Value {
    let game_dir_str = opts
        .get("game_dir")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let det = detect_game(Path::new(game_dir_str));
    let lookup_path = if det.ok { det.path.as_str() } else { game_dir_str };
    let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, lookup_path)
    else {
        return json!({
            "ok": true,
            "has_project": false,
            "total": 0,
            "translated": 0,
            "pending_only": 0,
            "stale_changed": 0,
            "stale_dialogue_choice": 0,
            "manual_preserved": 0
        });
    };
    let Ok(proj) = TranslationProject::load(&proj_dir) else {
        return json!({
            "ok": true,
            "has_project": false,
            "total": 0,
            "translated": 0,
            "pending_only": 0,
            "stale_changed": 0,
            "stale_dialogue_choice": 0,
            "manual_preserved": 0
        });
    };

    let styles: Vec<String> = opts
        .get("styles")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_else(|| crate::lock_unpoisoned(&state.active_styles).clone());

    let mut effective_genders = proj.character_genders.clone();
    let mut all_pairs: Vec<(&str, &str)> = Vec::with_capacity(proj.entries.len());
    for e in &proj.entries {
        let spk = split_rpg_speaker_header(&e.source)
            .map(|h| h.speaker.trim())
            .or(e.speaker.as_deref())
            .unwrap_or("");
        all_pairs.push((spk, e.source.as_str()));
    }
    infer_and_seed_genders(&all_pairs, &mut effective_genders);

    let glossary_pairs = load_glossary_pairs(&state.paths, Some(&proj));
    let target_sigs = compute_project_target_sigs(
        &proj.entries,
        state,
        opts,
        &styles,
        &effective_genders,
        &glossary_pairs,
    );

    let mut translated = 0usize;
    let mut pending_only = 0usize;
    let mut stale_changed = 0usize;
    let mut stale_dialogue_choice = 0usize;
    let mut manual_preserved = 0usize;

    for (e, sig) in proj.entries.iter().zip(target_sigs.iter()) {
        let is_pending = e.translation.trim().is_empty() || e.status == "pending" || e.status == "failed";
        if is_pending {
            pending_only += 1;
            continue;
        }
        translated += 1;
        if e.status == "manual" {
            manual_preserved += 1;
            continue;
        }
        if entry_needs_refresh(e, "changed", sig) {
            stale_changed += 1;
        }
        if entry_needs_refresh(e, "dialogue_choice", sig) {
            stale_dialogue_choice += 1;
        }
    }

    json!({
        "ok": true,
        "has_project": true,
        "total": proj.entries.len(),
        "translated": translated,
        "pending_only": pending_only,
        "stale_changed": stale_changed,
        "stale_dialogue_choice": stale_dialogue_choice,
        "manual_preserved": manual_preserved
    })
}

pub fn restore_game_full(state: &AppState, game_path_str: &str) -> Result<Value> {
    let det = detect_game(Path::new(game_path_str));
    if !det.ok {
        bail!("{}", det.error.clone().unwrap_or_else(|| "Движок игры не распознан.".into()));
    }
    let root = PathBuf::from(det.path);
    let mut restored = 0usize;
    let mut removed = 0usize;

    if let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, &root.display().to_string()) {
        // Recover snapshots from a crashed run and migrate legacy added+snapshot
        // entries before validating or touching any game file.
        BackupManager::reconcile_snapshots(&proj_dir, &root)?;
        // Validate the manifest and all of its snapshots BEFORE any cleanup. Font
        // restore can delete files; a broken/unreadable manifest must not leave the
        // game half-restored.
        BackupManager::validate_for_restore(&proj_dir, &root)?;
        // Project-aware cleanup: modified files are restored from snapshots by
        // BackupManager below; only proven added files are removed here.
        let fr = FontFixer::restore_with_project(&root, &proj_dir)?;
        removed += fr.len();
        let (r, rem) = BackupManager::restore_game(&proj_dir, &root)?;
        restored += r;
        removed += rem;
    } else {
        bail!("Проект перевода для этой игры не найден.");
    }

    Ok(json!({
        "ok": true,
        "restored": restored,
        "removed": removed,
        "message": format!("Откат выполнен: восстановлено {restored}, удалено {removed} файлов.")
    }))
}

fn default_entry_speaker(e: &ProjectEntry) -> String {
    e.speaker.clone().unwrap_or_else(|| {
        if e.kind == "ui" {
            "Интерфейс".into()
        } else if e.kind == "choice" {
            "Выбор".into()
        } else {
            "Диалог".into()
        }
    })
}

fn csv_escape_field(raw: &str) -> String {
    let single_line: String = raw
        .chars()
        .map(|c| if matches!(c, '\r' | '\n' | '\t') { ' ' } else { c })
        .collect();
    if single_line.contains([',', '"']) {
        format!("\"{}\"", single_line.replace('"', "\"\""))
    } else {
        single_line
    }
}

fn format_project_csv(proj: &TranslationProject) -> String {
    let mut out = String::with_capacity(proj.entries.len() * 64 + 64);
    out.push('\u{FEFF}');
    out.push_str("ID,Speaker,Source,Translation,Status\r\n");
    for (idx, e) in proj.entries.iter().enumerate() {
        let spk = default_entry_speaker(e);
        let qa = check_entry_qa(&e.source, &e.translation);
        let st = if !qa.is_empty() && !e.translation.trim().is_empty() {
            "error"
        } else if e.translation.trim().is_empty() {
            "empty"
        } else if e.status == "manual" {
            "manual"
        } else {
            "ai"
        };
        out.push_str(&format!(
            "#{},{},{},{},{}\r\n",
            idx + 1,
            csv_escape_field(&spk),
            csv_escape_field(&e.source),
            csv_escape_field(&e.translation),
            st
        ));
    }
    out
}

pub fn studio_export_project_csv(state: &AppState, path: &str) -> Value {
    let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, path) else {
        return json!({ "ok": false, "error": "Проект перевода для этой игры ещё не создан." });
    };
    let Ok(proj) = TranslationProject::load(&proj_dir) else {
        return json!({ "ok": false, "error": "Не удалось загрузить project.json" });
    };
    let game_root = if !proj.game_dir.trim().is_empty() {
        PathBuf::from(&proj.game_dir)
    } else {
        PathBuf::from(path)
    };
    if !game_root.is_dir() {
        return json!({
            "ok": false,
            "error": format!("Папка игры не найдена: {}", game_root.display())
        });
    }
    let raw_name = if proj.game_name.trim().is_empty() {
        "game"
    } else {
        proj.game_name.trim()
    };
    let safe_name: String = raw_name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    // Keep user-facing exports out of the game directory: writing there pollutes
    // the game and can fail for games installed in Program Files.
    let _ = fs::create_dir_all(&state.paths.patches_dir);
    let out_path = state.paths.patches_dir.join(format!("kotodama_strings_{safe_name}.csv"));
    let csv_body = format_project_csv(&proj);
    if let Err(e) = fs::write(&out_path, csv_body.as_bytes()) {
        return json!({ "ok": false, "error": format!("Не удалось записать файл: {e}") });
    }
    json!({
        "ok": true,
        "path": out_path.display().to_string(),
        "count": proj.entries.len(),
        "message": format!("Экспортировано {} строк в {}", proj.entries.len(), out_path.display())
    })
}

/// The CSV exporter flattens `\r`, `\n` and `\t` to a space. Apply the same
/// normalization when comparing a CSV Source field with a project entry.
fn normalize_csv_source(raw: &str) -> String {
    raw.chars()
        .map(|c| if matches!(c, '\r' | '\n' | '\t') { ' ' } else { c })
        .collect()
}

/// Import a CSV file in the same format as `format_project_csv` produced by `studio_export_project_csv`.
/// Rows are matched by entry ID (`#1`, `#2`, ...) or by source text. A positional
/// ID is only trusted when the row's Source matches that entry's source; otherwise
/// the translation is applied to a source-matched entry when possible, or rejected.
pub fn studio_import_project_csv(state: &AppState, project_path: &str, csv_path: &str) -> Value {
    let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, project_path) else {
        return json!({ "ok": false, "error": "Проект перевода не найден. Сначала создайте или откройте проект." });
    };
    let Ok(mut proj) = TranslationProject::load(&proj_dir) else {
        return json!({ "ok": false, "error": "Не удалось загрузить project.json" });
    };
    if !Path::new(csv_path).is_file() {
        return json!({ "ok": false, "error": "CSV-файл не найден. Укажите путь к файлу экспорта (kotodama_strings_*.csv)." });
    }
    let raw = match fs::read_to_string(csv_path) {
        Ok(r) => r,
        Err(e) => return json!({ "ok": false, "error": format!("Не удалось прочитать CSV: {e}") }),
    };
    let clean = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    let mut rows_iter = clean.lines();
    let header = rows_iter.next().unwrap_or_default().trim();
    if header.split(',').map(|s| s.trim()).ne(["ID", "Speaker", "Source", "Translation", "Status"]) {
        return json!({ "ok": false, "error": "Неверный формат CSV: ожидался заголовок ID,Speaker,Source,Translation,Status." });
    }
    // Match by normalized Source plus the CSV Speaker column (compared with the
    // same default-speaker labels the exporter writes). Positional "#N" IDs are
    // not trusted: after a re-scan/reorder they can point at a different entry.
    // A source with multiple candidates is ambiguous and must never be overwritten.
    let mut by_source: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, e) in proj.entries.iter().enumerate() {
        by_source
            .entry(normalize_csv_source(&e.source))
            .or_default()
            .push(idx);
    }
    let mut updated = 0usize;
    let mut missing: Vec<String> = Vec::new();
    let mut mismatched: Vec<String> = Vec::new();
    let mut ambiguous: Vec<String> = Vec::new();
    for line in rows_iter {
        if line.trim().is_empty() {
            continue;
        }
        // Simple CSV split honoring double quotes (the export escapes quotes by doubling them).
        let cols = parse_csv_line(line);
        if cols.len() < 5 {
            return json!({ "ok": false, "error": format!("Некорректная строка CSV (ожидалось 5 полей): {line}") });
        }
        let id_raw = cols[0].trim().to_string();
        let speaker_raw = cols[1].trim().to_string();
        let source = cols[2].clone();
        let translation = cols[3].clone();
        let source_norm = normalize_csv_source(&source);
        let candidates = by_source.get(&source_norm).cloned().unwrap_or_default();
        let speaker_matches: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|&idx| {
                normalize_csv_source(&default_entry_speaker(&proj.entries[idx])).trim() == speaker_raw
            })
            .collect();
        let target = if speaker_matches.len() == 1 {
            Some(speaker_matches[0])
        } else {
            None
        };
        if let Some(idx) = target {
            let e = &mut proj.entries[idx];
            if !translation.trim().is_empty() {
                e.translation = translation.clone();
                e.status = "manual".into();
                updated += 1;
            } else if !e.translation.trim().is_empty() {
                // Allow clearing a translation with an exported empty cell.
                e.translation.clear();
                updated += 1;
            }
        } else if speaker_matches.len() > 1 {
            // Same Source and Speaker: the CSV has no kind/scene key to tell the
            // candidates apart. Reject instead of guessing (and never clear text).
            ambiguous.push(id_raw.clone());
        } else if !candidates.is_empty() {
            mismatched.push(id_raw.clone());
        } else {
            missing.push(id_raw.clone());
        }
    }
    if updated > 0
        && let Err(e) = proj.save(&proj_dir)
    {
        return json!({ "ok": false, "error": format!("Не удалось сохранить project.json: {e}") });
    }
    json!({
        "ok": true,
        "updated": updated,
        "total": missing.len() + mismatched.len() + ambiguous.len() + updated,
        "missing": missing,
        "mismatched": mismatched,
        "ambiguous": ambiguous,
        "message": if mismatched.is_empty() && ambiguous.is_empty() {
            format!("Импортировано строк: {updated}")
        } else {
            format!(
                "Импортировано строк: {updated}. Отклонено по несовпадению Source+Speaker: {}; неоднозначных (одинаковые Source+Speaker): {}. Неоднозначные строки не перезаписаны.",
                mismatched.len(),
                ambiguous.len()
            )
        }
    })
}

/// Minimal CSV line parser: splits on commas outside double-quoted fields.
/// Handles RFC4180-style doubled quotes inside quoted fields.
fn parse_csv_line(line: &str) -> Vec<String> {
    let mut cols = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                if in_quotes {
                    if chars.peek() == Some(&'"') {
                        cur.push('"');
                        chars.next();
                    } else {
                        in_quotes = false;
                    }
                } else {
                    in_quotes = true;
                }
            }
            ',' if !in_quotes => {
                cols.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    cols.push(cur);
    cols
}

pub fn studio_get_project_strings(state: &AppState, path: &str) -> Value {
    let projects = TranslationProject::list_projects(&state.paths.projects_dir);
    let available: Vec<Value> = projects
        .iter()
        .map(|(dir, gdir, gname, eng, cnt)| {
            json!({
                "folder": dir.file_name().unwrap_or_default().to_string_lossy(),
                "path": gdir,
                "game_dir": gdir,
                "name": gname,
                "engine": eng,
                "count": cnt,
            })
        })
        .collect();

    let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, path) else {
        return json!({
            "ok": false,
            "error": "Проект перевода для этой игры ещё не создан.",
            "available_projects": available,
        });
    };

    let Ok(proj) = TranslationProject::load(&proj_dir) else {
        return json!({ "ok": false, "error": "Не удалось загрузить project.json", "available_projects": available });
    };

    let mut counts = json!({ "all": proj.entries.len(), "empty": 0, "ai": 0, "manual": 0, "error": 0 });
    let mut speakers = BTreeSet::new();
    let mut out_entries = Vec::with_capacity(proj.entries.len());

    for (idx, e) in proj.entries.iter().enumerate() {
        let spk = default_entry_speaker(e);
        speakers.insert(spk.clone());
        let qa = check_entry_qa(&e.source, &e.translation);
        let (st_cat, st_lbl) = if !qa.is_empty() && !e.translation.trim().is_empty() {
            counts["error"] = json!(counts["error"].as_u64().unwrap_or(0) + 1);
            ("error", "Ошибка тега")
        } else if e.translation.trim().is_empty() {
            counts["empty"] = json!(counts["empty"].as_u64().unwrap_or(0) + 1);
            ("empty", "Не переведено")
        } else if e.status == "manual" {
            counts["manual"] = json!(counts["manual"].as_u64().unwrap_or(0) + 1);
            ("manual", "Ручной")
        } else {
            counts["ai"] = json!(counts["ai"].as_u64().unwrap_or(0) + 1);
            ("ai", "Нейросеть")
        };

        out_entries.push(json!({
            "idx": idx,
            "id": format!("#{}", idx + 1),
            "raw_id": e.id,
            "speaker": spk,
            "kind": e.kind,
            "source": e.source,
            "translation": e.translation,
            "status": st_cat,
            "status_label": st_lbl,
            "qa_issues": qa,
            "file": e.scene,
        }));
    }

    let missed_cnt = if det_is_renpy(&proj.game_dir) {
        let translated_sources: std::collections::HashSet<&str> = proj
            .entries
            .iter()
            .filter(|e| !e.translation.trim().is_empty())
            .map(|e| e.source.as_str())
            .collect();
        kotodama_engines::renpy::read_missed_strings(Path::new(&proj.game_dir))
            .into_iter()
            .filter(|s| !translated_sources.contains(s.as_str()))
            .count()
    } else {
        0
    };

    json!({
        "ok": true,
        "game_name": proj.game_name,
        "game_dir": proj.game_dir,
        "active_folder": proj_dir.file_name().unwrap_or_default().to_string_lossy(),
        "engine": proj.engine,
        "entries": out_entries,
        "counts": counts,
        "missed_count": missed_cnt,
        "speakers": speakers.into_iter().collect::<Vec<_>>(),
        "available_projects": available,
    })
}

fn det_is_renpy(game_dir: &str) -> bool {
    Path::new(game_dir).join("game").is_dir()
}

/// Import runtime-captured untranslated strings from `game/kotodama_missed.json` into project.json.
pub fn studio_import_missed_strings(state: &AppState, path: &str) -> Value {
    let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, path) else {
        return json!({ "ok": false, "error": "Проект перевода не найден. Сначала создайте или откройте проект." });
    };
    let Ok(mut proj) = TranslationProject::load(&proj_dir) else {
        return json!({ "ok": false, "error": "Не удалось загрузить project.json" });
    };
    // Drop engine-internal keys (Ren'Py Preference(...) identifiers) that must never be translated.
    let missed: Vec<String> = kotodama_engines::renpy::read_missed_strings(Path::new(&proj.game_dir))
        .into_iter()
        .filter(|s| !kotodama_engines::renpy::is_renpy_internal_key(s))
        .collect();
    if missed.is_empty() {
        return json!({
            "ok": true,
            "added": 0,
            "pending_ids": [],
            "total_missed": 0,
            "message": "Файл kotodama_missed.json пока пуст — поиграйте с включённым русификатором, и пропущенные экранные строки соберутся туда автоматически."
        });
    }

    let mut by_source: HashMap<String, usize> = HashMap::new();
    for (idx, e) in proj.entries.iter().enumerate() {
        by_source.entry(e.source.clone()).or_insert(idx);
    }

    let mut added = 0usize;
    let mut pending_ids: Vec<String> = Vec::new();
    let mut next_seq = proj.entries.len();
    for src in missed {
        if let Some(&idx) = by_source.get(&src) {
            let e = &proj.entries[idx];
            if e.translation.trim().is_empty() || e.status == "pending" || e.status == "failed" {
                pending_ids.push(e.id.clone());
            }
            continue;
        }
        let id = loop {
            let candidate = format!("missed:{next_seq}");
            next_seq += 1;
            if !proj.entries.iter().any(|e| e.id == candidate) {
                break candidate;
            }
        };
        pending_ids.push(id.clone());
        proj.entries.push(ProjectEntry {
            id,
            source: src,
            translation: String::new(),
            speaker: Some("Экран (live)".into()),
            kind: "ui".into(),
            scene: "runtime/kotodama_missed.json".into(),
            status: "pending".into(),
            params_sig: String::new(),
        });
        added += 1;
    }

    if added > 0
        && let Err(e) = proj.save(&proj_dir)
    {
        return json!({ "ok": false, "error": e.to_string() });
    }

    json!({
        "ok": true,
        "added": added,
        "total_missed": pending_ids.len(),
        "pending_ids": pending_ids,
        "message": if pending_ids.is_empty() {
            "Все строки из kotodama_missed.json уже переведены в проекте!".to_string()
        } else {
            format!("Импортировано новых строк: {added} (всего к допереводу: {}).", pending_ids.len())
        }
    })
}

/// Save updated project translations to disk and immediately re-inject them into the game.
pub fn reinject_project(state: &AppState, proj_dir: &Path, proj: &TranslationProject) -> Result<()> {
    let game_path = Path::new(&proj.game_dir);
    let det = detect_game(game_path);
    if !det.ok {
        bail!("{}", det.error.unwrap_or_else(|| "Папка игры не найдена или движок не распознан".into()));
    }
    let mut id_to_tr = HashMap::new();
    let mut pairs = Vec::new();
    for e in &proj.entries {
        if !e.translation.trim().is_empty() {
            id_to_tr.insert(e.id.clone(), e.translation.clone());
            pairs.push((e.source.clone(), e.translation.clone()));
        }
    }
    let backup_root = BackupManager::backup_root(proj_dir);
    BackupManager::reconcile_snapshots(proj_dir, game_path)?;
    let outcome = match inject_entries(
        game_path,
        det.engine_id,
        &id_to_tr,
        &pairs,
        Some(&backup_root),
        Some(&state.paths.resources_dir),
    ) {
        Ok(outcome) => outcome,
        Err(e) => {
            if let Err(re) = BackupManager::reconcile_snapshots(proj_dir, game_path) {
                bail!(
                    "Повторное внедрение перевода не удалось: {e}. Дополнительно не удалось \
                     зафиксировать снимки в манифесте бэкапа ({re}); снимки сохранены в backup/files."
                );
            }
            return Err(e);
        }
    };
    absorb_injection_outcome(proj_dir, game_path, &outcome)?;
    Ok(())
}

pub fn studio_save_string(state: &AppState, path: &str, raw_id: &str, translation: &str) -> Value {
    let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, path) else {
        return json!({ "ok": false, "error": "Проект не найден" });
    };
    let Ok(mut proj) = TranslationProject::load(&proj_dir) else {
        return json!({ "ok": false, "error": "Не удалось прочитать project.json" });
    };
    let mut updated_tm: Option<(String, String)> = None;
    let empty_rpg = HashMap::new();
    for e in &mut proj.entries {
        if e.id == raw_id || e.source == raw_id {
            e.translation = translation.to_string();
            e.status = if translation.trim().is_empty() {
                "empty".into()
            } else {
                "manual".into()
            };
            if translation.trim().is_empty() {
                e.params_sig.clear();
            }
            let (_, g_code) = resolve_entry_speaker_and_gender(
                &e.source,
                e.speaker.as_deref(),
                &e.kind,
                &proj.character_genders,
                &empty_rpg,
            );
            let tm_k = tm_cache_key_raw(&e.source, &e.kind, &g_code);
            updated_tm = Some((tm_k, e.source.clone()));
            break;
        }
    }
    let Some((tm_key, src_key)) = updated_tm else {
        return json!({ "ok": false, "error": "Строка не найдена" });
    };
    if let Err(e) = proj.save(&proj_dir) {
        return json!({ "ok": false, "error": e.to_string() });
    }
    if !translation.trim().is_empty() {
        let det = detect_game(Path::new(&proj.game_dir));
        if let Ok(mut tm) = TranslationMemory::open(&state.paths.tm_db_path()) {
            if let Err(e) = tm.put_many(&det.engine_short, &[(tm_key, src_key, translation.to_string())]) {
                tracing::warn!("TM save failed: {e}");
            }
        }
    }
    if let Err(e) = reinject_project(state, &proj_dir, &proj) {
        return json!({ "ok": false, "error": format!("Строка сохранена в проекте, но внедрение в игру не удалось: {e}") });
    }
    json!({ "ok": true })
}

pub fn studio_get_untranslated(state: &AppState, path: &str) -> Value {
    let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, path) else {
        return json!({ "ok": false, "error": "Проект перевода для этой игры не найден. Сначала запустите перевод или пробный перевод." });
    };
    let Ok(proj) = TranslationProject::load(&proj_dir) else {
        return json!({ "ok": false, "error": "Не удалось загрузить project.json" });
    };
    let mut entries = Vec::new();
    for e in &proj.entries {
        let tr_empty = e.translation.trim().is_empty();
        let st_low = e.status.to_ascii_lowercase();
        if tr_empty || st_low.contains("pending") || st_low.contains("failed") {
            entries.push(json!({
                "id": e.id,
                "source": e.source,
                "kind": e.kind,
                "translation": e.translation,
                "target_key": e.scene,
            }));
        }
    }
    json!({
        "ok": true,
        "game_name": proj.game_name,
        "total_failed": entries.len(),
        "entries": entries,
    })
}

pub fn studio_save_manual_translations(state: &AppState, path: &str, updates: &[Value]) -> Value {
    let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, path) else {
        return json!({ "ok": false, "error": "Проект перевода не найден." });
    };
    let Ok(mut proj) = TranslationProject::load(&proj_dir) else {
        return json!({ "ok": false, "error": "Не удалось загрузить project.json" });
    };

    let mut up_map: HashMap<String, String> = HashMap::new();
    for item in updates {
        if let (Some(id), Some(tr)) = (
            item.get("id").and_then(|v| v.as_str()),
            item.get("translation").and_then(|v| v.as_str()),
        ) {
            if !tr.trim().is_empty() {
                up_map.insert(id.to_string(), tr.trim().to_string());
            }
        }
    }

    let mut modified = 0usize;
    let mut tm_rows = Vec::new();
    let empty_rpg = HashMap::new();
    for e in &mut proj.entries {
        if let Some(new_tr) = up_map.get(&e.id) {
            e.translation = new_tr.clone();
            e.status = "manual".into();
            let (_, g_code) = resolve_entry_speaker_and_gender(
                &e.source,
                e.speaker.as_deref(),
                &e.kind,
                &proj.character_genders,
                &empty_rpg,
            );
            let tm_k = tm_cache_key_raw(&e.source, &e.kind, &g_code);
            tm_rows.push((tm_k, e.source.clone(), new_tr.clone()));
            modified += 1;
        }
    }
    if let Err(e) = proj.save(&proj_dir) {
        return json!({ "ok": false, "error": e.to_string() });
    }

    let det = detect_game(Path::new(&proj.game_dir));
    if let Ok(mut tm) = TranslationMemory::open(&state.paths.tm_db_path()) {
        if let Err(e) = tm.put_many(&det.engine_short, &tm_rows) {
            tracing::warn!("TM save failed: {e}");
        }
    }

    let mut id_to_tr = HashMap::new();
    let mut pairs = Vec::new();
    for e in &proj.entries {
        if !e.translation.trim().is_empty() {
            id_to_tr.insert(e.id.clone(), e.translation.clone());
            pairs.push((e.source.clone(), e.translation.clone()));
        }
    }
    if let Err(e) = reinject_project(state, &proj_dir, &proj) {
        return json!({ "ok": false, "error": format!("Сохранено в проект, но внедрение в игру не удалось: {e}") });
    }

    json!({
        "ok": true,
        "applied": modified,
        "entries_applied": modified,
        "message": format!("Сохранено и применено к игре строк: {modified}")
    })
}

pub fn studio_get_characters_and_glossary(state: &AppState, path: &str) -> Value {
    let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, path) else {
        return json!({ "ok": false, "error": "Проект перевода не найден." });
    };
    let Ok(proj) = TranslationProject::load(&proj_dir) else {
        return json!({ "ok": false, "error": "Не удалось прочитать project.json" });
    };

    let glossary_terms = GlossaryManager::load(&state.paths.glossary_path());
    let mut glossary_map = HashMap::new();
    let mut terms_out = Vec::new();
    for t in &glossary_terms {
        glossary_map.insert(t.source.to_lowercase(), t.target.clone());
        terms_out.push(json!({ "source": t.source, "translation": t.target }));
    }

    let mut eff_genders = proj.character_genders.clone();
    {
        let pairs: Vec<(&str, &str)> = proj
            .entries
            .iter()
            .map(|e| (e.speaker.as_deref().unwrap_or(""), e.source.as_str()))
            .collect();
        infer_and_seed_genders(&pairs, &mut eff_genders);
    }

    let mut chars: HashMap<String, Value> = HashMap::new();
    let mut dialogues = Vec::new();

    for e in &proj.entries {
        let raw_spk = split_rpg_speaker_header(&e.source)
            .map(|h| h.speaker.trim().to_string())
            .or_else(|| e.speaker.clone());
        if let Some(ref spk) = raw_spk {
            let clean = spk.trim();
            if !clean.is_empty()
                && clean.len() <= 30
                && !matches!(
                    clean,
                    "Интерфейс" | "Выбор" | "Диалог" | "Система" | "Экран (live)"
                )
            {
                chars.entry(clean.to_string()).or_insert_with(|| {
                    let tr_init = glossary_map.get(&clean.to_lowercase()).cloned().unwrap_or_default();
                    let g_val = lookup_char_gender(&eff_genders, clean)
                        .map(norm_proj_gender)
                        .unwrap_or_else(|| "neutral".into());
                    json!({
                        "source": clean,
                        "translation": tr_init,
                        "gender": g_val
                    })
                });
                if dialogues.len() < 300 {
                    dialogues.push(json!({
                        "id": e.id,
                        "character": clean,
                        "source": e.source,
                        "translation": e.translation,
                    }));
                }
            }
        }
    }

    if !chars.contains_key("Игрок") && !proj.entries.is_empty() {
        let g_mc = lookup_char_gender(&eff_genders, "Игрок")
            .map(norm_proj_gender)
            .unwrap_or_else(|| "neutral".into());
        chars.insert(
            "Игрок".into(),
            json!({
                "source": "Игрок",
                "translation": glossary_map.get("игрок").cloned().unwrap_or_default(),
                "gender": g_mc
            }),
        );
    }

    let mut char_list: Vec<Value> = chars.into_values().collect();
    char_list.sort_by(|a, b| {
        let sa = a.get("source").and_then(|v| v.as_str()).unwrap_or("");
        let sb = b.get("source").and_then(|v| v.as_str()).unwrap_or("");
        // Keep protagonist "Игрок" cleanly pinned at the top for fast setup
        match (sa == "Игрок", sb == "Игрок") {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => sa.to_lowercase().cmp(&sb.to_lowercase()),
        }
    });

    json!({
        "ok": true,
        "characters": char_list,
        "dialogues": dialogues,
        "terms": terms_out,
    })
}

pub fn studio_save_characters_and_glossary(state: &AppState, path: &str, args: &[Value]) -> Value {
    let Some(proj_dir) = TranslationProject::find_project_dir(&state.paths.projects_dir, path) else {
        return json!({ "ok": false, "error": "Проект перевода не найден." });
    };
    let Ok(mut proj) = TranslationProject::load(&proj_dir) else {
        return json!({ "ok": false, "error": "Не удалось загрузить project.json" });
    };

    let chars = args.get(1).and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let terms = args.get(2).and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let diags = args.get(3).and_then(|v| v.as_array()).cloned().unwrap_or_default();

    for c in &chars {
        if let Some(src) = c.get("source").and_then(|v| v.as_str()) {
            let clean_src = src.trim();
            if !clean_src.is_empty()
                && let Some(raw_g) = c.get("gender").and_then(|v| v.as_str())
            {
                proj.character_genders
                    .insert(clean_src.to_string(), norm_proj_gender(raw_g));
            }
        }
    }

    let mut modified = 0usize;
    let mut diag_map = HashMap::new();
    for d in diags {
        if let (Some(id), Some(tr)) = (
            d.get("id").and_then(|v| v.as_str()),
            d.get("translation").and_then(|v| v.as_str()),
        ) {
            diag_map.insert(id.to_string(), tr.to_string());
        }
    }
    let mut tm_rows = Vec::new();
    let empty_rpg = HashMap::new();
    for e in &mut proj.entries {
        if let Some(new_tr) = diag_map.get(&e.id)
            && !new_tr.trim().is_empty()
        {
            e.translation = new_tr.clone();
            e.status = "manual".into();
            let (_, g_code) = resolve_entry_speaker_and_gender(
                &e.source,
                e.speaker.as_deref(),
                &e.kind,
                &proj.character_genders,
                &empty_rpg,
            );
            let tm_k = tm_cache_key_raw(&e.source, &e.kind, &g_code);
            tm_rows.push((tm_k, e.source.clone(), new_tr.clone()));
            modified += 1;
        }
    }

    let mut to_glossary = Vec::new();
    for item in chars.into_iter().chain(terms.into_iter()) {
        if let (Some(s), Some(t)) = (
            item.get("source").and_then(|v| v.as_str()),
            item.get("translation").and_then(|v| v.as_str()),
        ) {
            if !s.trim().is_empty() && !t.trim().is_empty() {
                to_glossary.push((s.trim().to_string(), t.trim().to_string(), "Персонаж / Термин".to_string()));
            }
        }
    }
    if !to_glossary.is_empty() {
        if let Err(e) = GlossaryManager::add_many(&state.paths.glossary_path(), &to_glossary) {
            tracing::warn!("Glossary save failed: {e}");
        }
    }

    if let Err(e) = proj.save(&proj_dir) {
        return json!({ "ok": false, "error": e.to_string() });
    }
    let det = detect_game(Path::new(&proj.game_dir));
    if !tm_rows.is_empty()
        && let Ok(mut tm) = TranslationMemory::open(&state.paths.tm_db_path())
    {
        if let Err(e) = tm.put_many(&det.engine_short, &tm_rows) {
            tracing::warn!("TM save failed: {e}");
        }
    }
    if let Err(e) = reinject_project(state, &proj_dir, &proj) {
        return json!({ "ok": false, "error": format!("Сохранено в проект, но внедрение в игру не удалось: {e}") });
    }

    json!({
        "ok": true,
        "message": format!("Сохранено правок: {modified}, терминов глоссария: {}", to_glossary.len())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state(base: &Path) -> AppState {
        let paths = KotodamaPaths {
            app_root: base.to_path_buf(),
            data_dir: base.to_path_buf(),
            cache_dir: base.join("cache"),
            logs_dir: base.join("logs"),
            models_dir: base.join("models"),
            patches_dir: base.join("patches"),
            projects_dir: base.join("projects"),
            tools_dir: base.join("tools"),
            resources_dir: base.join("resources"),
        };
        AppState {
            paths,
            settings: std::sync::Mutex::new(Settings::default()),
            active_styles: std::sync::Mutex::new(Vec::new()),
            bypass_tm_read: std::sync::Mutex::new(false),
            llm_client: crate::LlmClient::new(),
            llama_server: Arc::new(tokio::sync::Mutex::new(None)),
            cancel_flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            download_cancel_flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            queue_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            download_active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            live_overlay: Arc::new(crate::LiveOverlayController::new()),
        }
    }

    #[test]
    fn context_gender_tm_and_prev_scene_work_cleanly() {
        // 1. TM cache keys split 1st-person gendered lines while keeping neutral/UI shared
        assert_eq!(tm_cache_key_raw("I missed you!", "dialogue", "f"), "f::I missed you!");
        assert_eq!(tm_cache_key_raw("I missed you!", "dialogue", "m"), "m::I missed you!");
        assert_eq!(tm_cache_key_raw("I missed you!", "dialogue", "neutral"), "I missed you!");
        assert_eq!(tm_cache_key_raw("Good morning!", "dialogue", "f"), "Good morning!");
        assert_eq!(tm_cache_key_raw("Go outside", "choice", "m"), "Go outside");

        // 2. Explicit user "neutral" and protagonist default neutral are preserved
        let mut genders = HashMap::new();
        genders.insert("Soraya".into(), "neutral".into());
        let pairs = [("Soraya", "Hi"), ("Beatrice", "Hello")];
        infer_and_seed_genders(&pairs, &mut genders);
        assert_eq!(genders.get("Soraya").map(String::as_str), Some("neutral"));
        assert_eq!(genders.get("Beatrice").map(String::as_str), Some("f"));
        assert!(!genders.contains_key("Игрок"));

        // 3. RPG Maker header resolution & prev-context same-scene filtering (skipping UI & foreign scenes)
        let rpg_map = HashMap::from([("Mei".into(), "Мэй".into())]);
        genders.insert("Mei".into(), "f".into());
        let (spk_rpg, g_rpg) = resolve_entry_speaker_and_gender(
            "\\C[18]Mei\\C[0]\nI did my best!",
            None,
            "dialogue",
            &genders,
            &rpg_map,
        );
        assert_eq!(spk_rpg.as_deref(), Some("Мэй"));
        assert_eq!(g_rpg, "f");

        let (spk_mc, g_mc) = resolve_entry_speaker_and_gender(
            "I'm fine.",
            Some("Игрок"),
            "dialogue",
            &genders,
            &rpg_map,
        );
        assert_eq!(spk_mc.as_deref(), Some("Игрок"));
        assert_eq!(g_mc, "neutral");

        let slice = vec![
            ("Main Menu", Some("Интерфейс"), "ui", "other.rpyc"),
            ("Beatrice line", Some("Beatrice"), "dialogue", "univ.rpyc"),
            ("Press E", Some("Интерфейс"), "ui", "univ.rpyc"),
            ("\\C[18]Mei\\C[0]\nAre you coming?", None, "dialogue", "univ.rpyc"),
            ("Wait for me!", Some("Игрок"), "dialogue", "univ.rpyc"),
        ];
        let ctx = collect_prev_context_slice(&slice, 4, &genders, &rpg_map);
        assert_eq!(
            ctx,
            vec![
                "Beatrice (female): Beatrice line".to_string(),
                "Мэй (female): Are you coming?".to_string(),
            ]
        );
    }

    #[test]
    fn prev_context_entries_matches_full_slice_context() {
        let make = |id: &str, source: &str, speaker: Option<&str>, kind: &str, scene: &str| {
            ProjectEntry {
                id: id.into(),
                source: source.into(),
                translation: String::new(),
                speaker: speaker.map(String::from),
                kind: kind.into(),
                scene: scene.into(),
                status: "pending".into(),
                params_sig: String::new(),
            }
        };
        let entries = vec![
            make("1", "Main Menu", Some("Интерфейс"), "ui", "menu"),
            make("2", "Are you coming?", Some("Beatrice"), "dialogue", "forest"),
            make("3", "Press E", Some("Интерфейс"), "ui", "forest"),
            make("4", "Wait for me!", Some("Игрок"), "dialogue", "forest"),
            make("5", "A new scene", Some("Alex"), "dialogue", "harbor"),
            make("6", "Where are we going?", Some("Beatrice"), "dialogue", "harbor"),
            make("7", "To the old tower.", Some("Alex"), "dialogue", "harbor"),
            make("8", "The end", None, "dialogue", "harbor"),
        ];
        let pairs: Vec<(&str, Option<&str>, &str, &str)> = entries
            .iter()
            .map(|e| {
                (
                    e.source.as_str(),
                    e.speaker.as_deref(),
                    e.kind.as_str(),
                    e.scene.as_str(),
                )
            })
            .collect();
        let genders = HashMap::new();
        let rpg = HashMap::new();
        for idx in 0..entries.len() {
            assert_eq!(
                collect_prev_context_entries(&entries, idx, &genders, &rpg),
                collect_prev_context_slice(&pairs, idx, &genders, &rpg),
                "context mismatch at index {idx}"
            );
        }
    }

    #[test]
    fn prepared_glossary_prompt_matches_direct_filter() {
        let glossary = vec![
            ("Campus".to_string(), "Кампус".to_string()),
            ("Secret".to_string(), "Тайна".to_string()),
        ];
        let matcher = GlossaryMatcher::new(&glossary);
        let sources = vec!["I am at Campus.".to_string()];
        let chars = vec![("Beatrice".to_string(), "female".to_string())];
        let direct = sys_for_batch_ctx("BASE", &glossary, &sources, &chars);
        let prepared = sys_for_batch_prepared("BASE", &matcher, &sources, &chars);
        assert_eq!(direct, prepared);
        assert!(prepared.contains("Кампус"));
        assert!(!prepared.contains("Тайна"));
    }

    #[test]
    fn params_sig_tracks_relevant_settings_and_skips_manual_and_ui_properly() {
        let genders = HashMap::from([
            ("Beatrice".into(), "f".into()),
            ("Alex".into(), "m".into()),
        ]);
        let glossary = vec![
            ("Campus".to_string(), "Кампус".to_string()),
            ("Secret".to_string(), "Тайна".to_string()),
        ];

        // Switching only "font" or "none" must not change the signature.
        let s1 = normalized_style_key(&["slang".into(), "font".into()]);
        let s2 = normalized_style_key(&["none".into(), "slang".into()]);
        assert_eq!(s1, s2);

        let sig_base = compute_entry_params_sig(
            "Meet me at Campus.",
            Some("Beatrice"),
            "dialogue",
            "local:qwen2.5-14b",
            &s1,
            "18+",
            &genders,
            &glossary,
        );
        let sig_same_font_only = compute_entry_params_sig(
            "Meet me at Campus.",
            Some("Beatrice"),
            "dialogue",
            "local:qwen2.5-14b",
            &s2,
            "18+",
            &genders,
            &glossary,
        );
        assert_eq!(sig_base, sig_same_font_only);

        // Changing speaker gender or relevant glossary alters signature; unrelated glossary term does not.
        let genders_flipped = HashMap::from([
            ("Beatrice".into(), "m".into()),
            ("Alex".into(), "m".into()),
        ]);
        let sig_flipped = compute_entry_params_sig(
            "Meet me at Campus.",
            Some("Beatrice"),
            "dialogue",
            "local:qwen2.5-14b",
            &s1,
            "18+",
            &genders_flipped,
            &glossary,
        );
        assert_ne!(sig_base, sig_flipped);

        // Refresh rules: manual is always preserved; dialogue_choice skips UI; matching sig is skipped (checkpoint).
        let manual = ProjectEntry {
            id: "1".into(),
            source: "Meet me at Campus.".into(),
            translation: "Моя ручная правка".into(),
            speaker: Some("Beatrice".into()),
            kind: "dialogue".into(),
            scene: "s.rpy".into(),
            status: "manual".into(),
            params_sig: "".into(),
        };
        assert!(!entry_needs_refresh(&manual, "changed", &sig_base));
        assert!(!entry_needs_refresh(&manual, "dialogue_choice", &sig_base));

        let stale_ui = ProjectEntry {
            id: "2".into(),
            source: "Start Game".into(),
            translation: "Начать игру".into(),
            speaker: None,
            kind: "ui".into(),
            scene: "screens.rpy".into(),
            status: "ai".into(),
            params_sig: "".into(),
        };
        assert!(entry_needs_refresh(&stale_ui, "changed", &sig_base));
        assert!(!entry_needs_refresh(&stale_ui, "dialogue_choice", &sig_base));

        let fresh_dlg = ProjectEntry {
            id: "3".into(),
            source: "Meet me at Campus.".into(),
            translation: "Встретимся в кампусе.".into(),
            speaker: Some("Beatrice".into()),
            kind: "dialogue".into(),
            scene: "s.rpy".into(),
            status: "ai".into(),
            params_sig: sig_base.clone(),
        };
        assert!(!entry_needs_refresh(&fresh_dlg, "changed", &sig_base));
        assert!(entry_needs_refresh(&fresh_dlg, "changed", &sig_flipped));
        assert!(entry_needs_refresh(&fresh_dlg, "dialogue_choice", &sig_flipped));
    }

    #[test]
    fn format_project_csv_writes_utf8_bom_and_escapes_commas_and_quotes() {
        let proj = TranslationProject {
            game_dir: "C:/Games/Demo".into(),
            game_name: "Demo".into(),
            engine: "Ren'Py".into(),
            mode: "local".into(),
            entries: vec![
                ProjectEntry {
                    id: "1".into(),
                    source: "Hello, \"friend\"\nLine2".into(),
                    translation: "Привет, \"друг\"".into(),
                    speaker: Some("Alice".into()),
                    kind: "dialogue".into(),
                    scene: "s.rpy".into(),
                    status: "manual".into(),
                    params_sig: "".into(),
                },
                ProjectEntry {
                    id: "2".into(),
                    source: "Start".into(),
                    translation: String::new(),
                    speaker: None,
                    kind: "ui".into(),
                    scene: "screens.rpy".into(),
                    status: "pending".into(),
                    params_sig: "".into(),
                },
            ],
            forced_glossary: HashMap::new(),
            character_genders: HashMap::new(),
        };
        let csv = format_project_csv(&proj);
        assert!(csv.starts_with('\u{FEFF}'));
        assert!(csv.contains("ID,Speaker,Source,Translation,Status\r\n"));
        assert!(csv.contains("#1,Alice,\"Hello, \"\"friend\"\" Line2\",\"Привет, \"\"друг\"\"\",manual\r\n"));
        assert!(csv.contains("#2,Интерфейс,Start,,empty\r\n"));
    }

    #[test]
    fn parse_csv_line_handles_quoted_fields_and_doubled_quotes() {
        let cols = parse_csv_line("#1,Alice,\"Hello, \"\"friend\"\" Line2\",\"Привет, \"\"друг\"\"\",manual");
        assert_eq!(cols.len(), 5);
        assert_eq!(cols[0], "#1");
        assert_eq!(cols[1], "Alice");
        assert_eq!(cols[2], "Hello, \"friend\" Line2");
        assert_eq!(cols[3], "Привет, \"друг\"");
        assert_eq!(cols[4], "manual");
    }

    #[test]
    fn csv_import_checks_source_for_positional_ids_and_reports_mismatches() {
        let base = std::env::temp_dir().join(format!(
            "kotodama_csv_source_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&base);
        let game = base.join("DemoGame");
        fs::create_dir_all(&game).unwrap();
        let state = test_state(&base);
        let proj_dir = TranslationProject::project_dir(&state.paths.projects_dir, &game);
        TranslationProject {
            game_dir: game.display().to_string(),
            game_name: "DemoGame".into(),
            engine: "Test".into(),
            mode: "local".into(),
            entries: vec![
                ProjectEntry {
                    id: "a".into(),
                    source: "Hello".into(),
                    translation: String::new(),
                    speaker: Some("Bob".into()),
                    kind: "dialogue".into(),
                    scene: "a.rpy".into(),
                    status: "pending".into(),
                    params_sig: String::new(),
                },
                ProjectEntry {
                    id: "b".into(),
                    source: "World".into(),
                    translation: String::new(),
                    speaker: Some("Bob".into()),
                    kind: "dialogue".into(),
                    scene: "b.rpy".into(),
                    status: "pending".into(),
                    params_sig: String::new(),
                },
                ProjectEntry {
                    id: "c".into(),
                    source: "Multi\nLine".into(),
                    translation: String::new(),
                    speaker: Some("Bob".into()),
                    kind: "dialogue".into(),
                    scene: "c.rpy".into(),
                    status: "pending".into(),
                    params_sig: String::new(),
                },
            ],
            forced_glossary: HashMap::new(),
            character_genders: HashMap::new(),
        }
        .save(&proj_dir)
        .unwrap();
        let game_path = game.display().to_string();
        let header = "ID,Speaker,Source,Translation,Status\r\n";

        // Stale positional ID: #1 points at "Hello" now, but the CSV row came from
        // a different source text and no entry matches it. Must be rejected.
        let stale = base.join("stale.csv");
        fs::write(
            &stale,
            format!(
                "{header}#1,Bob,Unrelated old line,Old translation,manual\r\n#1,WrongSpeaker,Hello,Old translation,manual\r\n"
            ),
        )
        .unwrap();
        let res = studio_import_project_csv(&state, &game_path, &stale.display().to_string());
        assert_eq!(res["ok"], true);
        assert_eq!(res["updated"], 0);
        assert_eq!(res["missing"].as_array().unwrap().len(), 1);
        assert_eq!(res["mismatched"].as_array().unwrap().len(), 1);
        let saved = TranslationProject::load(&proj_dir).unwrap();
        assert!(saved.entries.iter().all(|e| e.translation.is_empty()));

        // A shifted positional ID with a matching source is applied by source,
        // never to the wrong positional entry.
        let shifted = base.join("shifted.csv");
        fs::write(
            &shifted,
            format!("{header}#1,Bob,World,Mir,manual\r\n"),
        )
        .unwrap();
        let res = studio_import_project_csv(&state, &game_path, &shifted.display().to_string());
        assert_eq!(res["updated"], 1);
        let saved = TranslationProject::load(&proj_dir).unwrap();
        assert_eq!(saved.entries[0].translation, "");
        assert_eq!(saved.entries[1].translation, "Mir");
        assert_eq!(saved.entries[1].status, "manual");

        // Normal legitimate export rows still work; a source with a newline is
        // exported as spaces, so the importer normalizes the same way.
        let legit = base.join("legit.csv");
        fs::write(
            &legit,
            format!(
                "{header}#1,Bob,Hello,Privet,manual\r\n#2,Bob,World,New world,manual\r\n#3,Bob,Multi Line,New line,manual\r\n"
            ),
        )
        .unwrap();
        let res = studio_import_project_csv(&state, &game_path, &legit.display().to_string());
        assert_eq!(res["updated"], 3);
        assert!(res["mismatched"].as_array().unwrap().is_empty());
        let saved = TranslationProject::load(&proj_dir).unwrap();
        assert_eq!(saved.entries[0].translation, "Privet");
        assert_eq!(saved.entries[1].translation, "New world");
        assert_eq!(saved.entries[2].translation, "New line");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn csv_import_rejects_ambiguous_duplicate_source_speaker_rows_without_clearing() {
        let base = std::env::temp_dir().join(format!(
            "kotodama_csv_ambiguous_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&base);
        let game = base.join("DemoGame");
        fs::create_dir_all(&game).unwrap();
        let state = test_state(&base);
        let proj_dir = TranslationProject::project_dir(&state.paths.projects_dir, &game);
        TranslationProject {
            game_dir: game.display().to_string(),
            game_name: "DemoGame".into(),
            engine: "Test".into(),
            mode: "local".into(),
            entries: vec![
                ProjectEntry {
                    id: "1".into(),
                    source: "Hello".into(),
                    translation: "Old one".into(),
                    speaker: Some("Alice".into()),
                    kind: "dialogue".into(),
                    scene: "a.rpy".into(),
                    status: "manual".into(),
                    params_sig: "sig-a".into(),
                },
                ProjectEntry {
                    id: "2".into(),
                    source: "Hello".into(),
                    translation: "Old two".into(),
                    speaker: Some("Alice".into()),
                    kind: "dialogue".into(),
                    scene: "b.rpy".into(),
                    status: "manual".into(),
                    params_sig: "sig-b".into(),
                },
                ProjectEntry {
                    id: "3".into(),
                    source: "Hello".into(),
                    translation: "Old three".into(),
                    speaker: Some("Bob".into()),
                    kind: "dialogue".into(),
                    scene: "c.rpy".into(),
                    status: "manual".into(),
                    params_sig: "sig-c".into(),
                },
            ],
            forced_glossary: HashMap::new(),
            character_genders: HashMap::new(),
        }
        .save(&proj_dir)
        .unwrap();
        let game_path = game.display().to_string();
        let header = "ID,Speaker,Source,Translation,Status\r\n";

        // Two entries share Source+Speaker. Even positional IDs must not be used
        // to guess; an exported empty cell must not clear either translation.
        let ambiguous_csv = base.join("ambiguous.csv");
        fs::write(
            &ambiguous_csv,
            format!(
                "{header}#1,Alice,Hello,,manual\r\n#2,Alice,Hello,New text,manual\r\n"
            ),
        )
        .unwrap();
        let res = studio_import_project_csv(
            &state,
            &game_path,
            &ambiguous_csv.display().to_string(),
        );
        assert_eq!(res["ok"], true);
        assert_eq!(res["updated"], 0);
        assert_eq!(res["ambiguous"].as_array().unwrap().len(), 2);
        let saved = TranslationProject::load(&proj_dir).unwrap();
        assert_eq!(saved.entries[0].translation, "Old one");
        assert_eq!(saved.entries[1].translation, "Old two");

        // A different Speaker resolves the pair uniquely; the Alice row stays
        // ambiguous and is still rejected, so no wrong entry is overwritten.
        let resolved_csv = base.join("resolved.csv");
        fs::write(
            &resolved_csv,
            format!(
                "{header}#3,Bob,Hello,Privet Bob,manual\r\n#3,Alice,Hello,Privet Alice,manual\r\n"
            ),
        )
        .unwrap();
        let res = studio_import_project_csv(
            &state,
            &game_path,
            &resolved_csv.display().to_string(),
        );
        assert_eq!(res["updated"], 1);
        assert_eq!(res["ambiguous"].as_array().unwrap().len(), 1);
        let saved = TranslationProject::load(&proj_dir).unwrap();
        assert_eq!(saved.entries[0].translation, "Old one");
        assert_eq!(saved.entries[1].translation, "Old two");
        assert_eq!(saved.entries[2].translation, "Privet Bob");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn same_source_different_speaker_or_scene_does_not_share_translation() {
        // Simulates the merge key used in run_translation_inner: identical source lines
        // with different speaker/kind/scene must keep their own translations.
        let a = ("Hello".to_string(), "Alice".to_string(), "dialogue".to_string(), "a.rpy".to_string());
        let b = ("Hello".to_string(), "Bob".to_string(), "dialogue".to_string(), "a.rpy".to_string());
        let c = ("Hello".to_string(), "Alice".to_string(), "choice".to_string(), "a.rpy".to_string());
        assert_ne!(a, b);
        assert_ne!(a, c);
        let mut map: HashMap<(String, String, String, String), String> = HashMap::new();
        map.insert(a.clone(), "Привет от Алисы".into());
        map.insert(b.clone(), "Здравствуй от Боба".into());
        assert_eq!(map.get(&a).unwrap(), "Привет от Алисы");
        assert_eq!(map.get(&b).unwrap(), "Здравствуй от Боба");
        assert!(!map.contains_key(&c));
    }

    #[test]
    fn project_progress_never_falls_back_to_another_games_project() {
        let base = std::env::temp_dir().join(format!(
            "kotodama_project_scope_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let game_a = base.join("GameA");
        let game_b = base.join("GameB");
        fs::create_dir_all(&game_a).unwrap();
        fs::create_dir_all(&game_b).unwrap();
        let paths = KotodamaPaths {
            app_root: base.clone(),
            data_dir: base.clone(),
            cache_dir: base.join("cache"),
            logs_dir: base.join("logs"),
            models_dir: base.join("models"),
            patches_dir: base.join("patches"),
            projects_dir: base.join("projects"),
            tools_dir: base.join("tools"),
            resources_dir: base.join("resources"),
        };
        let state = AppState {
            paths,
            settings: std::sync::Mutex::new(Settings::default()),
            active_styles: std::sync::Mutex::new(Vec::new()),
            bypass_tm_read: std::sync::Mutex::new(false),
            llm_client: crate::LlmClient::new(),
            llama_server: Arc::new(tokio::sync::Mutex::new(None)),
            cancel_flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            download_cancel_flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            queue_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            download_active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            live_overlay: Arc::new(crate::LiveOverlayController::new()),
        };
        let game_a_path = game_a.display().to_string();
        let proj_dir = TranslationProject::project_dir(&state.paths.projects_dir, &game_a);
        fs::create_dir_all(&proj_dir).unwrap();
        TranslationProject {
            game_dir: game_a_path.clone(),
            game_name: "GameA".into(),
            engine: "Ren'Py".into(),
            mode: "local".into(),
            entries: vec![ProjectEntry {
                id: "1".into(),
                source: "Hello".into(),
                translation: "Привет".into(),
                speaker: None,
                kind: "dialogue".into(),
                scene: "a.rpy".into(),
                status: "ai".into(),
                params_sig: "".into(),
            }],
            forced_glossary: HashMap::new(),
            character_genders: HashMap::new(),
        }
        .save(&proj_dir)
        .unwrap();

        let own = studio_get_project_strings(&state, &game_a_path);
        assert_eq!(own["ok"], true);
        assert_eq!(own["counts"]["all"], 1);

        let other_path = game_b.display().to_string();
        let missing = studio_get_project_strings(&state, &other_path);
        assert_eq!(missing["ok"], false);
        assert!(missing.get("counts").is_none());
        assert_eq!(studio_export_project_csv(&state, &other_path)["ok"], false);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extract_only_saves_project_without_touching_game_files() {
        let base = std::env::temp_dir().join(format!(
            "kotodama_extract_only_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let game = base.join("DemoGame");
        let data = game.join("www").join("data");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("System.json"), json!({"gameTitle": "Demo", "terms": {}}).to_string()).unwrap();
        fs::write(data.join("CommonEvents.json"), "[]").unwrap();
        let map = json!({"displayName": "", "events": [{"pages": [{"list": [
            {"code": 356, "indent": 0, "parameters": ["GabText Hello bubble"]}
        ]}]}]});
        let map_path = data.join("Map001.json");
        let original_map = map.to_string();
        fs::write(&map_path, &original_map).unwrap();
        let paths = KotodamaPaths {
            app_root: base.clone(),
            data_dir: base.clone(),
            cache_dir: base.join("cache"),
            logs_dir: base.join("logs"),
            models_dir: base.join("models"),
            patches_dir: base.join("patches"),
            projects_dir: base.join("projects"),
            tools_dir: base.join("tools"),
            resources_dir: base.join("resources"),
        };
        let state = AppState {
            paths,
            settings: std::sync::Mutex::new(Settings::default()),
            active_styles: std::sync::Mutex::new(Vec::new()),
            bypass_tm_read: std::sync::Mutex::new(false),
            llm_client: crate::LlmClient::new(),
            llama_server: Arc::new(tokio::sync::Mutex::new(None)),
            cancel_flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            download_cancel_flag: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            queue_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            download_active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            live_overlay: Arc::new(crate::LiveOverlayController::new()),
        };
        let path = game.display().to_string();
        let result = extract_project_only(&state, &path).unwrap();
        assert_eq!(result["ok"], true);
        assert_eq!(result["total"], 2);
        assert_eq!(result["pending"], 2);
        assert_eq!(result["translated"], 0);
        let proj_dir = TranslationProject::project_dir(&state.paths.projects_dir, &game);
        let project = TranslationProject::load(&proj_dir).unwrap();
        let bubble = project.entries.iter().find(|e| e.source == "Hello bubble").unwrap();
        assert!(bubble.translation.is_empty());
        assert_eq!(fs::read_to_string(&map_path).unwrap(), original_map);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extract_merge_keeps_translations_and_adds_new_rows() {
        let existing = TranslationProject {
            game_dir: "C:/Games/Demo".into(),
            game_name: "Demo".into(),
            engine: "RPG Maker MV/MZ".into(),
            mode: "local".into(),
            entries: vec![ProjectEntry {
                id: "map:Map001.json:1:0:gab:0".into(),
                source: "Hello bubble".into(),
                translation: "Привет".into(),
                speaker: None,
                kind: "dialogue".into(),
                scene: "Map001.json".into(),
                status: "manual".into(),
                params_sig: String::new(),
            }],
            forced_glossary: HashMap::new(),
            character_genders: HashMap::new(),
        };
        let fresh = vec![
            kotodama_engines::types::ExtractedEntry {
                id: "map:Map001.json:1:0:gab:0".into(),
                source: "Hello bubble".into(),
                speaker: None,
                kind: "dialogue".into(),
                scene: "Map001.json".into(),
            },
            kotodama_engines::types::ExtractedEntry {
                id: "map:Map001.json:1:0:gab:5".into(),
                source: "New bubble".into(),
                speaker: None,
                kind: "dialogue".into(),
                scene: "Map001.json".into(),
            },
        ];
        let merged = merge_extracted_entries(existing, fresh);
        assert_eq!(merged.entries.len(), 2);
        assert_eq!(merged.entries[0].translation, "Привет");
        assert_eq!(merged.entries[0].status, "manual");
        assert_eq!(merged.entries[1].source, "New bubble");
        assert!(merged.entries[1].translation.is_empty());
        assert_eq!(merged.entries[1].status, "pending");
    }

    #[test]
    fn force_fresh_production_prepare_and_selection_preserve_old_project_on_failure() {
        let base = std::env::temp_dir().join(format!(
            "kotodama_force_fresh_integration_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&base);
        let game = base.join("DemoGame");
        let data = game.join("www").join("data");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("System.json"), json!({"gameTitle": "Demo", "terms": {}}).to_string()).unwrap();
        fs::write(data.join("CommonEvents.json"), "[]").unwrap();
        let map = json!({"displayName": "", "events": [{"pages": [{"list": [
            {"code": 356, "indent": 0, "parameters": ["GabText Hello bubble"]}
        ]}]}]});
        fs::write(data.join("Map001.json"), map.to_string()).unwrap();
        let state = test_state(&base);
        let game_path_str = game.display().to_string();
        let det = kotodama_engines::detect_game(std::path::Path::new(&game_path_str));
        assert!(det.ok);
        let proj_dir = TranslationProject::project_dir(&state.paths.projects_dir, &game);

        // Real production preparation creates the project from the real extraction path.
        let mut first =
            prepare_project_for_run(&proj_dir, &game, &det, None, "local", false).unwrap();
        assert!(!first.entries.is_empty());
        for (i, e) in first.entries.iter_mut().enumerate() {
            e.translation = format!("OLD TRANSLATION {i}");
            e.status = "manual".into();
            e.params_sig = format!("old-sig-{i}");
        }
        first.forced_glossary.insert("Campus".into(), "Кампус".into());
        first.character_genders.insert("Alice".into(), "f".into());
        first.save(&proj_dir).unwrap();
        let before = TranslationProject::load(&proj_dir).unwrap();

        // The run's real prepare path with force_fresh=true must use the existing
        // project as its working base, not build a blank project.
        let mut project =
            prepare_project_for_run(&proj_dir, &game, &det, None, "local", true).unwrap();
        assert_eq!(project.entries.len(), before.entries.len());
        for old in &before.entries {
            let e = project
                .entries
                .iter()
                .find(|e| e.id == old.id)
                .unwrap_or_else(|| panic!("entry {} disappeared after force_fresh prepare", old.id));
            assert_eq!(e.translation, old.translation);
            assert_eq!(e.status, old.status);
            assert_eq!(e.params_sig, old.params_sig);
        }
        assert_eq!(project.forced_glossary, before.forced_glossary);
        assert_eq!(project.character_genders.get("Alice").map(String::as_str), Some("f"));
        // prepare_project_for_run already saved the working base: disk must be intact.
        let disk_after_prepare = TranslationProject::load(&proj_dir).unwrap();
        assert_eq!(disk_after_prepare.entries.len(), before.entries.len());
        assert!(disk_after_prepare.entries.iter().all(|e| !e.translation.is_empty()));
        assert_eq!(disk_after_prepare.forced_glossary, before.forced_glossary);

        // Real selection path used by run_translation_inner with force_fresh.
        let sigs = vec!["new-sig".to_string(); project.entries.len()];
        let identity = |s: &str| s.to_string();
        let selection = select_entries_for_translation(
            &mut project,
            true,
            "",
            None,
            &sigs,
            &HashMap::new(),
            &identity,
        );
        assert_eq!(selection.pending_indices.len(), project.entries.len());
        assert_eq!(selection.done_count, 0);
        for old in &before.entries {
            let e = project.entries.iter().find(|e| e.id == old.id).unwrap();
            assert_eq!(e.translation, old.translation, "selection must not clear old text");
        }

        // Failing translator: every queued result is None. apply_checked_results is
        // the same acceptance function used by run_translation_inner.
        let queued = selection.pending_indices.clone();
        let mut done = selection.done_count;
        let mut tm_pending = Vec::new();
        let (_, missed) = apply_checked_results(
            &mut project,
            &queued,
            vec![None; queued.len()],
            &identity,
            &HashMap::new(),
            &sigs,
            true,
            "ai",
            &mut tm_pending,
            &mut done,
        );
        assert_eq!(missed, queued);
        assert_eq!(done, 0);
        assert!(tm_pending.is_empty());

        // Cancel/error save path: persist the working project exactly as the run does.
        project.save(&proj_dir).unwrap();
        let saved = TranslationProject::load(&proj_dir).unwrap();
        assert_eq!(saved.entries.len(), before.entries.len());
        for old in &before.entries {
            let e = saved.entries.iter().find(|e| e.id == old.id).unwrap();
            assert_eq!(e.translation, old.translation, "old translation must survive a failed force_fresh run");
            assert_eq!(e.status, old.status);
            assert_eq!(e.params_sig, old.params_sig);
        }
        assert_eq!(saved.forced_glossary, before.forced_glossary);
        assert_eq!(saved.character_genders.get("Alice").map(String::as_str), Some("f"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn absorb_outcome_accepts_added_without_snapshot_reported_as_modified() {
        let base = std::env::temp_dir().join(format!(
            "kotodama_absorb_added_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&base);
        let game = base.join("game");
        let proj = base.join("project");
        let rel = "game/zz_kotodama.rpy";
        fs::create_dir_all(game.join("game")).unwrap();
        fs::write(game.join(rel), "# generated hook").unwrap();
        // First run recorded this Kotodama-created hook as added (no snapshot).
        BackupManager::record_added_file(&proj, &game, rel).unwrap();
        // On a repeat run the engine sees the file exists and reports it as modified.
        let outcome = InjectionOutcome {
            files_modified: vec![game.join(rel).display().to_string()],
            files_added: vec![],
            warnings: vec![],
        };
        absorb_injection_outcome(&proj, &game, &outcome)
            .expect("added-without-snapshot must not be treated as manifest-incomplete");
        let manifest = BackupManager::try_load_manifest(&proj, &game).unwrap();
        assert!(manifest.added_files.contains(&rel.to_string()));
        assert!(!manifest.modified_files.contains(&rel.to_string()));
        assert!(!proj.join("backup").join("files").join(rel).exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn corrupted_project_json_is_backed_up_not_treated_as_missing() {
        let base = std::env::temp_dir().join(format!(
            "kotodama_corrupt_project_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&base);
        let proj_dir = base.join("project");
        fs::create_dir_all(&proj_dir).unwrap();
        let path = proj_dir.join("project.json");
        let corrupt = "{\"entries\": [{\"source\": \"Hello\"";
        fs::write(&path, corrupt).unwrap();

        let err = load_project_for_update(&proj_dir).unwrap_err().to_string();
        assert!(err.contains("project.json"), "error must surface the damaged project: {err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), corrupt, "the existing file must not be overwritten");
        let backups: Vec<_> = fs::read_dir(&proj_dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("project.json.corrupt-")
            })
            .collect();
        assert_eq!(backups.len(), 1, "a recovery copy must be created");
        assert_eq!(fs::read_to_string(backups[0].path()).unwrap(), corrupt);

        // A genuinely missing project is still allowed (first run).
        let missing = load_project_for_update(&base.join("not_created_yet")).unwrap();
        assert!(missing.is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn failed_force_fresh_result_keeps_previous_translation_until_accepted() {
        let mut project = TranslationProject {
            game_dir: "C:/Games/Demo".into(),
            game_name: "Demo".into(),
            engine: "Test".into(),
            mode: "local".into(),
            entries: vec![ProjectEntry {
                id: "1".into(),
                source: "Hello".into(),
                translation: "Privet".into(),
                speaker: None,
                kind: "dialogue".into(),
                scene: "a.rpy".into(),
                status: "ai".into(),
                params_sig: "sig-old".into(),
            }],
            forced_glossary: HashMap::new(),
            character_genders: HashMap::new(),
        };
        let identity = |s: &str| s.to_string();
        let sigs = vec!["sig-new".to_string()];
        let mut tm_pending = Vec::new();
        let mut done = 0usize;

        // A failed/missing result for a force_fresh entry must not erase the old text.
        let (_, missed) = apply_checked_results(
            &mut project,
            &[0],
            vec![None],
            &identity,
            &HashMap::new(),
            &sigs,
            true,
            "ai",
            &mut tm_pending,
            &mut done,
        );
        assert_eq!(missed, vec![0]);
        assert_eq!(project.entries[0].translation, "Privet");
        assert_eq!(project.entries[0].status, "ai");
        assert_eq!(project.entries[0].params_sig, "sig-old");
        assert_eq!(done, 0);

        // An untranslated copy is rejected too, leaving the old translation intact.
        let (_, missed) = apply_checked_results(
            &mut project,
            &[0],
            vec![Some("Hello".into())],
            &identity,
            &HashMap::new(),
            &sigs,
            true,
            "ai",
            &mut tm_pending,
            &mut done,
        );
        assert_eq!(missed, vec![0]);
        assert_eq!(project.entries[0].translation, "Privet");

        // Only an accepted result replaces translation, status and signature.
        let (rows, missed) = apply_checked_results(
            &mut project,
            &[0],
            vec![Some("Новый".into())],
            &identity,
            &HashMap::new(),
            &sigs,
            true,
            "ai",
            &mut tm_pending,
            &mut done,
        );
        assert!(missed.is_empty());
        assert_eq!(rows.len(), 1);
        assert_eq!(project.entries[0].translation, "Новый");
        assert_eq!(project.entries[0].status, "ai");
        assert_eq!(project.entries[0].params_sig, "sig-new");
        assert_eq!(done, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn blocking_io_helper_runs_borrowed_closures_on_multithread_runtime() {
        let suffix = String::from("ok");
        assert_eq!(run_blocking_io(|| format!("{suffix}")), "ok");
    }

    #[tokio::test]
    async fn blocking_io_helper_falls_back_on_current_thread_runtime() {
        assert_eq!(run_blocking_io(|| 42), 42);
    }
}
