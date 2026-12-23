use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::tags::{
    check_entry_qa, clean_translation_output, is_untranslated_copy, peel_outer_tags, protect_tags,
    restore_tags,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmEndpoint {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
}

#[derive(Debug, Clone, Default)]
pub struct TranslationInputItem {
    pub text: String,
    pub speaker: Option<String>,
    pub gender: Option<String>,
    pub kind: Option<String>,
    pub prev_context: Vec<String>,
}

impl TranslationInputItem {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }
}

#[derive(Clone)]
pub struct LlmClient {
    http: Client,
}

impl Default for LlmClient {
    fn default() -> Self {
        Self::new()
    }
}

impl LlmClient {
    pub fn new() -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(180))
            .build()
            .expect("reqwest client");
        Self { http }
    }

    fn normalize_url(base_url: &str, suffix: &str) -> String {
        let trimmed = base_url.trim().trim_end_matches('/');
        format!("{trimmed}/{suffix}")
    }

    pub async fn chat(&self, ep: &LlmEndpoint, system: &str, user: &str, max_tokens: u32) -> Result<String> {
        self.chat_with_retry(ep, system, user, max_tokens, 0, None, None)
            .await
    }

    fn parse_retry_delay_secs(retry_after_header: Option<&str>, msg: &str, attempt: usize) -> u64 {
        if let Some(h) = retry_after_header
            && let Ok(secs) = h.trim().parse::<u64>()
        {
            return secs.clamp(2, 65);
        }
        // Gemini often includes: "Please retry in 18.42s."
        let low = msg.to_ascii_lowercase();
        if let Some(pos) = low.find("retry in ") {
            let tail = &low[pos + 9..];
            let num: String = tail
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if let Ok(val) = num.parse::<f64>() {
                return (val.ceil() as u64 + 1).clamp(2, 65);
            }
        }
        match attempt {
            0 => 5,
            1 => 12,
            2 => 22,
            _ => 35,
        }
    }

    async fn sleep_cancellable(total_secs: u64, cancel: Option<&AtomicBool>) -> Result<()> {
        let steps = (total_secs * 4).max(1);
        for _ in 0..steps {
            if let Some(flag) = cancel
                && flag.load(Ordering::SeqCst)
            {
                bail!("Отменено пользователем");
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn chat_with_retry(
        &self,
        ep: &LlmEndpoint,
        system: &str,
        user: &str,
        max_tokens: u32,
        max_retries: usize,
        cancel: Option<&AtomicBool>,
        cooldown: Option<&Arc<Mutex<Instant>>>,
    ) -> Result<String> {
        self.chat_with_retry_ext(ep, system, user, max_tokens, max_retries, cancel, cooldown, None)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn chat_with_retry_ext(
        &self,
        ep: &LlmEndpoint,
        system: &str,
        user: &str,
        max_tokens: u32,
        max_retries: usize,
        cancel: Option<&AtomicBool>,
        cooldown: Option<&Arc<Mutex<Instant>>>,
        response_format: Option<&Value>,
    ) -> Result<String> {
        let url = Self::normalize_url(&ep.base_url, "chat/completions");
        let is_local = ep.base_url.contains("127.0.0.1") || ep.base_url.contains("localhost");
        let mut use_rf = response_format.cloned();
        let mut schema_fallback_used = false;

        for attempt in 0..=max_retries {
            if let Some(flag) = cancel
                && flag.load(Ordering::SeqCst)
            {
                bail!("Отменено пользователем");
            }

            if let Some(cd) = cooldown {
                let wait_dur = {
                    let guard = cd.lock().await;
                    let now = Instant::now();
                    if *guard > now {
                        Some(*guard - now)
                    } else {
                        None
                    }
                };
                if let Some(dur) = wait_dur {
                    Self::sleep_cancellable(dur.as_secs().max(1), cancel).await?;
                }
            }

            let mut body = json!({
                "model": ep.model,
                "messages": [
                    { "role": "system", "content": system },
                    { "role": "user", "content": user }
                ],
                "temperature": 0.15,
                "max_tokens": max_tokens,
                "stop": ["<|im_end|>", "</s>", "<|eot_id|>", "<end_of_turn>"]
            });
            if is_local {
                body["repeat_penalty"] = json!(1.05);
            }
            if let Some(ref rf) = use_rf {
                body["response_format"] = rf.clone();
            }

            let mut req = self.http.post(&url).json(&body);
            if !ep.api_key.trim().is_empty() {
                req = req.bearer_auth(ep.api_key.trim());
            }

            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    if attempt < max_retries {
                        Self::sleep_cancellable(3 + (attempt as u64) * 3, cancel).await?;
                        continue;
                    }
                    return Err(e).with_context(|| format!("HTTP POST {url}"));
                }
            };

            let status = resp.status();
            let retry_hdr = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .map(String::from);
            let raw_text = resp.text().await.unwrap_or_default();
            let val: Value = serde_json::from_str(&raw_text).unwrap_or(Value::Null);

            if !status.is_success() {
                let msg = val
                    .pointer("/error/message")
                    .and_then(|v| v.as_str())
                    .or_else(|| val.pointer("/0/error/message").and_then(|v| v.as_str()))
                    .unwrap_or(if raw_text.trim().is_empty() {
                        "API error"
                    } else {
                        raw_text.trim()
                    });
                let code = status.as_u16();
                if matches!(code, 400 | 422) && use_rf.is_some() && !schema_fallback_used {
                    use_rf = None;
                    schema_fallback_used = true;
                    continue;
                }
                let is_rate_or_transient = matches!(code, 429 | 500 | 502 | 503 | 504);
                if is_rate_or_transient && attempt < max_retries {
                    let wait_s = Self::parse_retry_delay_secs(retry_hdr.as_deref(), msg, attempt);
                    if let Some(cd) = cooldown {
                        let until = Instant::now() + Duration::from_secs(wait_s);
                        let mut guard = cd.lock().await;
                        if until > *guard {
                            *guard = until;
                        }
                    }
                    Self::sleep_cancellable(wait_s, cancel).await?;
                    continue;
                }
                if code == 429 {
                    bail!("RATE_LIMIT: HTTP {status}: {msg}");
                }
                bail!("HTTP {status}: {msg}");
            }

            let content = val
                .pointer("/choices/0/message/content")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(content_str) = content else {
                let err_msg = val
                    .pointer("/error/message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Пустой ответ или неверный JSON от API");
                if attempt < max_retries {
                    Self::sleep_cancellable(1, cancel).await?;
                    continue;
                }
                bail!("Некорректный ответ LLM: {err_msg}");
            };
            return Ok(clean_translation_output(content_str));
        }

        bail!("RATE_LIMIT: Превышено число попыток при ожидании лимита API")
    }

    pub async fn test_connection(&self, ep: &LlmEndpoint) -> Result<String> {
        self.chat(
            ep,
            "You translate short game text into natural Russian. Return only the Russian translation.",
            "Hello, adventurer! Ready to explore the dungeon?",
            96,
        )
        .await
    }

    pub async fn list_models(&self, base_url: &str, api_key: &str) -> Result<Vec<String>> {
        let url = Self::normalize_url(base_url, "models");
        let mut req = self.http.get(&url);
        if !api_key.trim().is_empty() {
            req = req.bearer_auth(api_key.trim());
        }
        let resp = req.send().await.with_context(|| format!("HTTP GET {url}"))?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let msg = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| v.pointer("/error/message").and_then(|x| x.as_str()).map(String::from))
                .unwrap_or_else(|| {
                    let short: String = body.chars().take(160).collect();
                    if short.trim().is_empty() { "Failed to fetch models".into() } else { short }
                });
            bail!("HTTP {status}: {msg}");
        }
        let val: Value = serde_json::from_str(&body).context("Invalid JSON from /models")?;
        let mut models: Vec<String> = val
            .get("data")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|m| m.get("id").and_then(|x| x.as_str()).map(String::from))
            .collect();
        models.sort();
        Ok(models)
    }

    /// Translate a small batch of lines safely using numbered JSON payload with tag protection.
    /// Items that are missing from the response or echoed back untranslated return `None`.
    pub async fn translate_batch_checked(
        &self,
        ep: &LlmEndpoint,
        system: &str,
        lines: &[String],
    ) -> Result<Vec<Option<String>>> {
        self.translate_batch_cancellable(ep, system, lines, 2, None, None)
            .await
    }

    pub async fn translate_batch_cancellable(
        &self,
        ep: &LlmEndpoint,
        system: &str,
        lines: &[String],
        max_retries: usize,
        cancel: Option<&AtomicBool>,
        cooldown: Option<&Arc<Mutex<Instant>>>,
    ) -> Result<Vec<Option<String>>> {
        let items: Vec<TranslationInputItem> =
            lines.iter().map(|s| TranslationInputItem::plain(s.clone())).collect();
        self.translate_batch_with_context(ep, system, &items, max_retries, cancel, cooldown)
            .await
    }

    pub async fn translate_batch_with_context(
        &self,
        ep: &LlmEndpoint,
        system: &str,
        items: &[TranslationInputItem],
        max_retries: usize,
        cancel: Option<&AtomicBool>,
        cooldown: Option<&Arc<Mutex<Instant>>>,
    ) -> Result<Vec<Option<String>>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }

        let mut prepared = Vec::with_capacity(items.len());
        let mut active_indices = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let (prefix, core, suffix) = peel_outer_tags(&item.text);
            let prot = protect_tags(core);
            let needs_llm = !core.trim().is_empty() && core.chars().any(|c| c.is_alphanumeric());
            if needs_llm {
                active_indices.push(i);
            }
            prepared.push((prefix, core, suffix, prot, needs_llm));
        }

        if active_indices.is_empty() {
            return Ok(items.iter().map(|it| Some(it.text.clone())).collect());
        }

        let payload: Vec<Value> = active_indices
            .iter()
            .enumerate()
            .map(|(p_id, &orig_i)| {
                let it = &items[orig_i];
                let mut obj = serde_json::Map::new();
                obj.insert("id".into(), json!(p_id));
                if let Some(ref spk) = it.speaker {
                    let s = spk.trim();
                    if !s.is_empty() && s != "Диалог" {
                        obj.insert("speaker".into(), json!(s));
                    }
                }
                if let Some(ref g) = it.gender {
                    let gl = g.trim();
                    if !gl.is_empty() && gl != "neutral" {
                        obj.insert("gender".into(), json!(gl));
                    }
                }
                if let Some(ref k) = it.kind {
                    let kl = k.trim();
                    if !kl.is_empty() && kl != "dialogue" {
                        obj.insert("kind".into(), json!(kl));
                    }
                }
                obj.insert("text".into(), json!(prepared[orig_i].3.masked));
                Value::Object(obj)
            })
            .collect();

        let count = active_indices.len();
        let has_xml_tags = active_indices.iter().any(|&i| !prepared[i].3.tokens.is_empty());
        let tag_rule = if has_xml_tags {
            " keep every `<xN/>` XML tag unchanged in place,"
        } else {
            " do NOT insert or invent any XML/HTML tags,"
        };
        let context_header = active_indices
            .first()
            .map(|&idx| &items[idx].prev_context)
            .filter(|ctx| !ctx.is_empty())
            .map(|ctx| {
                format!(
                    "PREVIOUS DIALOGUE CONTEXT (read-only reference for gender/addressing, do NOT translate or include in output):\n{}\n\n",
                    ctx.join("\n")
                )
            })
            .unwrap_or_default();
        let user_prompt = format!(
            "{context_header}Translate ALL {count} JSON items' `text` into Russian (ids 0..{}). Do NOT skip any item,{tag_rule} and match each output strictly to its exact `id`. Return ONLY a JSON array of `{{\"id\": <number>, \"tr\": <string>}}`:\n{}",
            count - 1,
            serde_json::to_string(&payload)?
        );

        let local_schema = (ep.model == "local-gguf"
            && (ep.base_url.contains("127.0.0.1") || ep.base_url.contains("localhost")))
        .then(|| {
            json!({
                "type": "json_schema",
                "json_schema": {
                    "name": "translation_batch",
                    "strict": true,
                    "schema": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": { "type": "integer" },
                                "tr": { "type": "string" }
                            },
                            "required": ["id", "tr"],
                            "additionalProperties": false
                        }
                    }
                }
            })
        });

        let max_tok = if count > 25 { 6144 } else { 3072 };
        let raw = self
            .chat_with_retry_ext(
                ep,
                system,
                &user_prompt,
                max_tok,
                max_retries,
                cancel,
                cooldown,
                local_schema.as_ref(),
            )
            .await?;
        let parsed = Self::extract_json_array(&raw)?;
        let raw_ids: Vec<Option<usize>> = parsed
            .iter()
            .map(|item| {
                item.get("id").and_then(|v| {
                    v.as_u64()
                        .map(|n| n as usize)
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<usize>().ok()))
                })
            })
            .collect();
        let one_based = count > 0
            && raw_ids.iter().flatten().all(|&id| (1..=count).contains(&id))
            && !raw_ids.iter().flatten().any(|&id| id == 0)
            && (raw_ids.iter().flatten().any(|&id| id == count)
                || (parsed.len() == count && raw_ids.first() == Some(&Some(1))));

        // Reject duplicated IDs to prevent silent row shifting (e.g. off-by-N alignment bugs).
        let has_any_id = raw_ids.iter().any(|x| x.is_some());
        let mut id_counts: HashMap<usize, usize> = HashMap::new();
        for id in raw_ids.iter().flatten() {
            let norm = if one_based { *id - 1 } else { *id };
            *id_counts.entry(norm).or_insert(0) += 1;
        }
        let dup_ids: HashSet<usize> = id_counts
            .into_iter()
            .filter_map(|(k, c)| (c > 1).then_some(k))
            .collect();

        let mut map: HashMap<usize, String> = HashMap::new();
        let positional_only = !has_any_id && parsed.len() == count;
        for (pos, item) in parsed.iter().enumerate() {
            let id_opt = raw_ids[pos]
                .map(|id| if one_based { id - 1 } else { id })
                .or(if positional_only { Some(pos) } else { None });
            let tr_opt = item
                .get("tr")
                .or_else(|| item.get("text"))
                .or_else(|| item.get("translation"))
                .or_else(|| item.get("ru"))
                .and_then(|v| v.as_str());
            if let (Some(id), Some(tr)) = (id_opt, tr_opt)
                && id < count
                && !dup_ids.contains(&id)
            {
                map.insert(id, tr.to_string());
            }
        }

        let mut out: Vec<Option<String>> = items
            .iter()
            .enumerate()
            .map(|(i, orig)| (!prepared[i].4).then(|| orig.text.clone()))
            .collect();
        for (p_id, &orig_i) in active_indices.iter().enumerate() {
            let (prefix, _, suffix, ref prot, _) = prepared[orig_i];
            let candidate = map
                .get(&p_id)
                .map(|t| format!("{prefix}{}{suffix}", restore_tags(t, prot)));
            // Reject untranslated copies, broken tags, mixed-script artifacts and
            // untranslated English words here; the pipeline can then retry these
            // rows individually instead of wasting a full batch.
            let valid = candidate.filter(|tr| {
                !is_untranslated_copy(&items[orig_i].text, tr)
                    && check_entry_qa(&items[orig_i].text, tr).is_empty()
            });
            out[orig_i] = valid;
        }
        Ok(out)
    }

    /// Fallback single-line plain-text translation with optional speaker/gender/scene context.
    #[allow(clippy::too_many_arguments)]
    pub async fn translate_single_cancellable(
        &self,
        ep: &LlmEndpoint,
        system: &str,
        line: &str,
        max_retries: usize,
        cancel: Option<&AtomicBool>,
        cooldown: Option<&Arc<Mutex<Instant>>>,
    ) -> Result<String> {
        let item = TranslationInputItem::plain(line);
        self.translate_single_with_context(ep, system, &item, max_retries, cancel, cooldown)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn translate_single_with_context(
        &self,
        ep: &LlmEndpoint,
        system: &str,
        item: &TranslationInputItem,
        max_retries: usize,
        cancel: Option<&AtomicBool>,
        cooldown: Option<&Arc<Mutex<Instant>>>,
    ) -> Result<String> {
        let line = item.text.as_str();
        let (prefix, core, suffix) = peel_outer_tags(line);
        if core.trim().is_empty() || !core.chars().any(|c| c.is_alphanumeric()) {
            return Ok(line.to_string());
        }
        let prot = protect_tags(core);
        let core_quoted = core.starts_with('"') || core.starts_with('«') || core.starts_with('\'');
        let tag_hint = if prot.tokens.is_empty() {
            String::new()
        } else {
            let list = (0..prot.tokens.len())
                .map(|i| format!("<x{i}/>"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(" Keep these exact XML tags verbatim in place: {list}.")
        };

        let mut meta_parts = Vec::new();
        if let Some(ref spk) = item.speaker {
            let s = spk.trim();
            if !s.is_empty() && s != "Диалог" {
                meta_parts.push(format!("speaker=\"{s}\""));
            }
        }
        if let Some(ref g) = item.gender {
            let gl = g.trim();
            if !gl.is_empty() && gl != "neutral" {
                meta_parts.push(format!("gender=\"{gl}\""));
            }
        }
        if let Some(ref k) = item.kind {
            let kl = k.trim();
            if !kl.is_empty() {
                meta_parts.push(format!("kind=\"{kl}\""));
            }
        }
        let meta_line = if meta_parts.is_empty() {
            String::new()
        } else {
            format!("Metadata: {}\n", meta_parts.join(", "))
        };
        let ctx_block = if item.prev_context.is_empty() {
            String::new()
        } else {
            format!(
                "Previous dialogue context (read-only, do NOT translate):\n{}\n",
                item.prev_context.join("\n")
            )
        };

        let mut best: Option<String> = None;
        let mut last_issue: Option<&'static str> = None;
        for pass in 0..2 {
            let extra = if pass == 0 {
                String::new()
            } else if let Some(issue) = last_issue {
                format!(
                    " IMPORTANT: Previous attempt had issue ({issue}). Keep EVERY <xN/> token intact, NEVER output `%s` or unrelated glossary words, and translate ALL English words into natural Russian."
                )
            } else {
                " IMPORTANT: Do not drop or rename any <xN/> tag, never invent `%s`, and translate ALL English words into natural Russian.".to_string()
            };
            let prompt = format!(
                "Translate ONLY the target line below into natural Russian.{tag_hint}{extra} Return ONLY the Russian translation string without quotes, metadata, or JSON:\n{ctx_block}{meta_line}Target line: {}",
                prot.masked
            );
            let raw = self
                .chat_with_retry_ext(ep, system, &prompt, 1024, max_retries, cancel, cooldown, None)
                .await?;
            let mut txt = raw.trim().to_string();
            if !core_quoted
                && ((txt.starts_with('"') && txt.ends_with('"'))
                    || (txt.starts_with('«') && txt.ends_with('»')))
                && txt.chars().count() >= 2
            {
                let mut ch = txt.chars();
                ch.next();
                ch.next_back();
                txt = ch.as_str().trim().to_string();
            }
            let restored = format!("{prefix}{}{suffix}", restore_tags(&txt, &prot));
            if is_untranslated_copy(line, &restored) {
                last_issue = Some("left untranslated");
                continue;
            }
            let qa = check_entry_qa(line, &restored);
            if qa.is_empty() {
                return Ok(restored);
            }
            last_issue = qa.first().copied();
            best = Some(restored);
        }

        if let Some(b) = best {
            Ok(b)
        } else {
            bail!("Модель не смогла перевести строку на русский")
        }
    }

    /// Translate a small batch of lines safely using numbered JSON payload with tag protection.
    pub async fn translate_batch(
        &self,
        ep: &LlmEndpoint,
        system: &str,
        lines: &[String],
    ) -> Result<Vec<String>> {
        let checked = self.translate_batch_checked(ep, system, lines).await?;
        Ok(checked
            .into_iter()
            .zip(lines.iter())
            .map(|(opt, orig)| opt.unwrap_or_else(|| orig.clone()))
            .collect())
    }

    fn extract_json_array(raw: &str) -> Result<Vec<Value>> {
        let trimmed = raw.trim();
        let slice = if let (Some(start), Some(end)) = (trimmed.find('['), trimmed.rfind(']'))
            && end > start
        {
            &trimmed[start..=end]
        } else {
            trimmed
        };
        if let Ok(arr) = serde_json::from_str::<Vec<Value>>(slice) {
            return Ok(arr);
        }
        // Recover individual JSON objects if response was truncated before closing `]`.
        if let Some(arr_start) = trimmed.find('[') {
            let mut recovered = Vec::new();
            let rest = &trimmed[arr_start..];
            let mut obj_start = None;
            let mut depth = 0usize;
            let mut in_str = false;
            let mut escaped = false;
            for (idx, ch) in rest.char_indices() {
                if in_str {
                    if escaped {
                        escaped = false;
                    } else if ch == '\\' {
                        escaped = true;
                    } else if ch == '"' {
                        in_str = false;
                    }
                    continue;
                }
                match ch {
                    '"' => in_str = true,
                    '{' => {
                        if depth == 0 {
                            obj_start = Some(idx);
                        }
                        depth += 1;
                    }
                    '}' => {
                        if depth > 0 {
                            depth -= 1;
                            if depth == 0
                                && let Some(s) = obj_start.take()
                                && let Ok(v) = serde_json::from_str::<Value>(&rest[s..=idx])
                            {
                                recovered.push(v);
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !recovered.is_empty() {
                return Ok(recovered);
            }
        }
        serde_json::from_str::<Vec<Value>>(slice).context("Expected JSON array from LLM batch")
    }
}
