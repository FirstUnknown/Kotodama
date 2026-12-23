use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;

fn tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(\{\{[^}]+\}\}|\{[^}]+\}|\[(?:'[^'\n]{0,40}'|"[^"\n]{0,40}")\.[a-zA-Z_][a-zA-Z0-9_]*\([^\]\n]{0,80}\)\]|\[(?:[a-zA-Z_][a-zA-Z0-9_.!|():,]*(?:\[[^\]]+\][a-zA-Z0-9_.!|():,]*)*|/[a-zA-Z][a-zA-Z0-9_]*|[a-zA-Z][a-zA-Z0-9_]*=[^\]\n]{1,32}|\d+)\]|</?[a-zA-Z][a-zA-Z0-9_]*(?:\s+[^<>\n]{0,40}|=[^<>\n]{0,40}|/)?>|\\[a-zA-Z]{1,4}\[\d+(?:,\s*\d+)*\]|\\(?:[nrtVNCPIWGvcpwgi]\[?\d*\]?|[\.\|!><\{\}\\\$\^])|%(?:\([a-zA-Z0-9_]+\))?[-+0#]*\d*(?:\.\d+)?[sdifuxXeEgGcr%])"#,
        )
        .expect("valid tag regex")
    })
}

fn spurious_printf_count(text: &str) -> usize {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"%(?:\([a-zA-Z0-9_]+\))?[-+0#]*\d*(?:\.\d+)?[sdifuxXeEgGc]")
            .expect("printf placeholder regex")
    });
    let bytes = text.as_bytes();
    re.find_iter(text)
        .filter(|m| {
            let prev_ok = m.start() == 0 || bytes.get(m.start() - 1) != Some(&b'%');
            let next_ok = !bytes.get(m.end()).is_some_and(|b| b.is_ascii_alphabetic());
            prev_ok && next_ok
        })
        .count()
}

fn think_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<think>.*?</think>").expect("think regex"))
}

fn placeholder_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:<|&lt;)\s*x\s*_?\s*(\d+)\s*/?\s*(?:>|&gt;)|(?:⟦|〖|【|\[\[|\[|<)\s*(?:KOTO|КОТО|KОТО|Кото|Kото|KKO|ККО)[_\-\s]*(\d+)\s*(?:⟧|〗|】|\]\]|\]|>)|(?:⟦|〖|【|\[\[|\[)\s*K\d{1,2}[_\-]+(\d+)\s*(?:⟧|〗|】|\]\]|\])",
        )
        .expect("placeholder regex")
    })
}

fn leftover_marker_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:⟦|〖|【)[^\s⟧〗】\n]{0,16}(?:⟧|〗|】)?").expect("leftover marker regex")
    })
}

fn rpg_speaker_header_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?s)^((?:\\[a-zA-Z]{1,4}\[\d+(?:,\s*\d+)*\]|\\[^\s\\])*?\\[Cc]\[[1-9]\d*\])([^\\{}\[\]\r\n]{1,36})(\\[Cc]\[0\][ \t]*\r?\n)([\s\S]+)$")
            .expect("rpg speaker header regex")
    })
}

#[derive(Debug, Clone)]
pub struct ProtectedText {
    pub masked: String,
    pub tokens: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpgSpeakerHeader<'a> {
    pub open_tags: &'a str,
    pub speaker: &'a str,
    pub close_tags: &'a str,
    pub body: &'a str,
}

/// Split an RPG Maker colored speaker line (`\>\C[18]Mei\C[0]\nDialogue...`) so speaker tags
/// stay intact in Rust instead of turning into multiple placeholder tokens in the LLM prompt.
pub fn split_rpg_speaker_header(input: &str) -> Option<RpgSpeakerHeader<'_>> {
    let caps = rpg_speaker_header_regex().captures(input)?;
    let speaker = caps.get(2)?.as_str();
    let body = caps.get(4)?.as_str();
    if body.trim().is_empty() || !speaker.chars().any(|c| c.is_alphabetic()) {
        return None;
    }
    Some(RpgSpeakerHeader {
        open_tags: caps.get(1)?.as_str(),
        speaker,
        close_tags: caps.get(3)?.as_str(),
        body,
    })
}

/// Peel leading & trailing non-translatable game tags (and surrounding outer whitespace)
/// so the translator only sees the translatable core text.
pub fn peel_outer_tags(input: &str) -> (&str, &str, &str) {
    let len = input.len();
    let re = tag_regex();
    let mut start = 0usize;

    // 1. Strip pure leading tag runs + whitespace attached between tags / linebreaks after tags
    loop {
        if start >= len {
            return (input, "", "");
        }
        let rest = &input[start..];
        if let Some(m) = re.find(rest)
            && m.start() == 0
        {
            start += m.end();
            let after = &input[start..];
            // Consume whitespace/newlines right after a leading tag only if followed by another tag
            // or up through a single newline separating tag header from dialogue text.
            let ws_len = after
                .char_indices()
                .take_while(|&(_, c)| c.is_whitespace())
                .last()
                .map(|(idx, c)| idx + c.len_utf8())
                .unwrap_or(0);
            if ws_len > 0 {
                let ws_slice = &after[..ws_len];
                if re.find(&after[ws_len..]).is_some_and(|m2| m2.start() == 0) {
                    start += ws_len;
                } else if let Some(nl_pos) = ws_slice.find('\n') {
                    let after_nl = &ws_slice[nl_pos + 1..];
                    let extra_lines = after_nl
                        .char_indices()
                        .take_while(|&(_, c)| c == '\r' || c == '\n')
                        .last()
                        .map(|(idx, c)| idx + c.len_utf8())
                        .unwrap_or(0);
                    start += nl_pos + 1 + extra_lines;
                    break;
                }
            }
            continue;
        }
        break;
    }

    // Include leading whitespace of `core` inside `prefix` so LLMs don't trim indentation.
    while start < len {
        let ch = input[start..].chars().next().unwrap();
        if ch.is_whitespace() {
            start += ch.len_utf8();
        } else {
            break;
        }
    }

    if start >= len {
        return (input, "", "");
    }

    // 2. Strip pure trailing tag runs and trailing whitespace from the end.
    let mut end = len;
    loop {
        if end <= start {
            break;
        }
        let sub = &input[start..end];
        let trimmed_end = sub.trim_end();
        let ws_tail = sub.len() - trimmed_end.len();
        if let Some(m) = re.find_iter(trimmed_end).last()
            && m.end() == trimmed_end.len()
        {
            end = start + m.start();
            continue;
        }
        if ws_tail > 0 {
            end -= ws_tail;
        }
        break;
    }

    (&input[..start], &input[start..end], &input[end..])
}

/// Replace game control tags and placeholders with clean XML `<x0/>` markers before sending to LLM.
pub fn protect_tags(input: &str) -> ProtectedText {
    let mut tokens = Vec::new();
    let masked = tag_regex()
        .replace_all(input, |caps: &regex::Captures<'_>| {
            let idx = tokens.len();
            tokens.push(caps[0].to_string());
            format!("<x{idx}/>")
        })
        .into_owned();
    ProtectedText { masked, tokens }
}

/// Restore `<xN/>` placeholders (plus legacy/corrupted `KOTO` variants) back to original engine codes/tags.
pub fn restore_tags(translated: &str, protected: &ProtectedText) -> String {
    placeholder_regex()
        .replace_all(translated, |caps: &regex::Captures<'_>| {
            let idx_str = caps
                .get(1)
                .or_else(|| caps.get(2))
                .or_else(|| caps.get(3))
                .map(|m| m.as_str())
                .unwrap_or("");
            let idx: usize = idx_str.parse().unwrap_or(usize::MAX);
            protected
                .tokens
                .get(idx)
                .cloned()
                .unwrap_or_else(|| caps[0].to_string())
        })
        .into_owned()
}

/// Returns true if translation still has any un-restored `<xN/>`, `KOTO`, or truncated bracket marker.
pub fn has_unrestored_marker(text: &str) -> bool {
    placeholder_regex().is_match(text) || leftover_marker_regex().is_match(text)
}

/// Strip reasoning `<think>` tags (including orphan `</think>` / unclosed `<think>`) and code fences.
pub fn clean_translation_output(raw: &str) -> String {
    let no_think = think_regex().replace_all(raw, "");
    let mut s = no_think.as_ref();
    // Handle pre-filled assistant template where `<think>` was omitted and only `...</think>` came back
    if let Some(end_idx) = s.to_ascii_lowercase().find("</think>") {
        s = &s[end_idx + "</think>".len()..];
    }
    // Handle truncated generation with opening `<think>` without closing tag
    if let Some(start_idx) = s.to_ascii_lowercase().find("<think>") {
        s = &s[..start_idx];
    }
    let mut cleaned = s.trim().to_string();
    if cleaned.starts_with("```") && cleaned.ends_with("```") && cleaned.len() >= 6 {
        let inner = &cleaned[3..cleaned.len() - 3];
        let body = if let Some(nl) = inner.find('\n') {
            let first = inner[..nl].trim();
            if first.len() <= 16 && first.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+')) {
                &inner[nl + 1..]
            } else {
                inner
            }
        } else {
            inner
        };
        cleaned = body.trim().to_string();
    }
    cleaned
}

/// Detect tokens that mix Cyrillic and Latin letters inside the same word
/// (e.g. "перvert", "фREAK", "Пaddle"). Such artifacts come from the LLM
/// partially transliterating a word and are always wrong.
fn has_mixed_script_word(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|tok| {
            let mut has_cyr = false;
            let mut has_lat = false;
            for c in tok.chars() {
                if ('\u{0400}'..='\u{04FF}').contains(&c) {
                    has_cyr = true;
                } else if c.is_ascii_alphabetic() {
                    has_lat = true;
                }
            }
            has_cyr && has_lat
        })
}

/// Count Latin-letter words (2+ letters) in the translation that were already present
/// in the source. A Russian translation should not retain stray English words
/// (e.g. "kinda", "sweetcheeks", "hrmpf") unless they are capitalised names/brands.
fn count_untranslated_latin_words(src: &str, tr: &str) -> usize {
    fn words(s: &str) -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 2)
            .map(|w| w.to_string())
            .collect()
    }
    let src_words: std::collections::HashSet<String> =
        words(src).into_iter().map(|w| w.to_ascii_lowercase()).collect();
    let mut cnt = 0usize;
    for w_orig in words(tr) {
        // Skip proper names/brands: words starting with an uppercase letter
        // (e.g. "First", "Robin") legitimately stay in Latin.
        if w_orig.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            continue;
        }
        let w = w_orig.to_ascii_lowercase();
        if !w.chars().all(|c| c.is_ascii_alphabetic()) {
            continue;
        }
        if src_words.contains(&w) && is_likely_english_word(&w) {
            cnt += 1;
        }
    }
    cnt
}

/// A rough guess of whether an all-ASCII word is an ordinary English word
/// (and therefore should have been translated) rather than a proper name.
fn is_likely_english_word(w: &str) -> bool {
    // Common short function/particle words and a small stoplist of frequent
    // English words seen left untranslated by local models.
    const WORDS: &[&str] = &[
        "the", "and", "not", "but", "for", "you", "one", "two", "all", "are", "was", "has",
        "can", "now", "then", "with", "this", "that", "from", "they", "them", "your", "have",
        "kinda", "gonna", "wanna", "yeah", "okay", "sure", "just", "like", "what", "when",
        "hrmpf", "sweetcheeks", "pervert", "farts", "bitch", "hell", "damn", "wait", "well",
        "please", "thank", "thanks", "sorry", "maybe", "first", "second", "yes", "no",
    ];
    WORDS.contains(&w)
}

/// Run lightweight localization QA checks matching Studio editor diagnostics.
pub fn check_entry_qa(src: &str, tr: &str) -> Vec<&'static str> {
    let mut warnings = Vec::new();
    if tr.trim().is_empty() && !src.trim().is_empty() {
        warnings.push("Пустой перевод");
        return warnings;
    }
    let src_prot = protect_tags(src);
    let mut src_counts: HashMap<&str, usize> = HashMap::new();
    for tok in &src_prot.tokens {
        *src_counts.entry(tok.as_str()).or_insert(0) += 1;
    }
    for (tok, expected_cnt) in src_counts {
        if tr.matches(tok).count() < expected_cnt {
            warnings.push("Потерян или изменён игровой тег/переменная");
            break;
        }
    }
    // Check tag order: the same tokens in a different order can break scripts
    // (e.g. colour/style tags around a placeholder).
    let tr_prot = protect_tags(tr);
    let src_order: Vec<&str> = src_prot.tokens.iter().map(String::as_str).collect();
    let tr_order: Vec<&str> = tr_prot.tokens.iter().map(String::as_str).collect();
    // A translation may repeat a token (extra is caught elsewhere); match prefix order.
    if !src_order.is_empty() && tr_order.len() >= src_order.len() {
        let mut idx = 0usize;
        for tok in &src_order {
            if let Some(rel) = tr_order[idx..].iter().position(|x| x == tok) {
                idx += rel + 1;
            } else {
                warnings.push("Нарушен порядок игровых тегов");
                break;
            }
        }
    }
    if has_unrestored_marker(tr) {
        warnings.push("Невосстановленный маркер тега KOTO");
    }
    if spurious_printf_count(tr) > spurious_printf_count(src) {
        warnings.push("Лишний или изменённый тег форматирования (%s)");
    }
    let low = tr.to_lowercase();
    if low.contains("примечание переводчика") || low.contains("note:") {
        warnings.push("Постороннее примечание модели в переводе");
    }
    // New: mixed-script words (Cyrillic + Latin in one token) and stray untranslated English words.
    let tr_plain = strip_tags_for_alpha(tr);
    if has_mixed_script_word(&tr_plain) {
        warnings.push("Смешанное письмо в слове (кириллица + латиница)");
    }
    let src_plain = strip_tags_for_alpha(src);
    if count_untranslated_latin_words(&src_plain, &tr_plain) > 0 {
        warnings.push("Непереведённое английское слово в переводе");
    }
    let has_cjk = |s: &str| {
        s.chars()
            .any(|c| ('\u{3040}'..='\u{30ff}').contains(&c) || ('\u{4e00}'..='\u{9fff}').contains(&c))
    };
    if has_cjk(&tr_plain) && !has_cjk(&src_plain) {
        warnings.push("В переводе остались китайские или японские символы");
    }
    warnings
}

fn strip_tags_for_alpha(s: &str) -> String {
    let masked = protect_tags(s).masked;
    placeholder_regex().replace_all(&masked, " ").into_owned()
}

/// Detect whether `tr` was silently left in English (or empty) instead of translated to Russian.
pub fn is_untranslated_copy(raw_src: &str, raw_tr: &str) -> bool {
    let tr_trimmed = raw_tr.trim();
    if tr_trimmed.is_empty() {
        return !raw_src.trim().is_empty();
    }
    let clean_src = strip_tags_for_alpha(raw_src);
    let clean_tr = strip_tags_for_alpha(raw_tr);

    let src_latin: usize = clean_src.chars().filter(|c| c.is_ascii_alphabetic()).count();
    let has_lowercase_latin = clean_src.chars().any(|c| c.is_ascii_lowercase());
    let has_cjk = clean_src
        .chars()
        .any(|c| ('\u{3040}'..='\u{30ff}').contains(&c) || ('\u{4e00}'..='\u{9fff}').contains(&c));

    // Short all-caps RPG stats like HP/MP/EXP/OK don't require Cyrillic translation,
    // but 2+ letter lowercase English ("No", "Go", "Up") and CJK text must be translated.
    if !has_cjk && ((src_latin < 2) || (!has_lowercase_latin && src_latin <= 4)) {
        return false;
    }

    let tr_cyrillic = clean_tr
        .chars()
        .any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    if !tr_cyrillic {
        return true;
    }

    clean_tr.trim() == clean_src.trim()
}
