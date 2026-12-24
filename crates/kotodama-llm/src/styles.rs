use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgeRating {
    #[serde(rename = "18+")]
    Adult18,
    #[serde(rename = "16+")]
    Teen16,
    #[serde(rename = "12+")]
    AllAges12,
}

impl AgeRating {
    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "12+" | "pg13" | "pg-13" => Self::AllAges12,
            "16+" => Self::Teen16,
            _ => Self::Adult18,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Adult18 => "18+",
            Self::Teen16 => "16+",
            Self::AllAges12 => "12+",
        }
    }

    pub fn prompt_rule(&self) -> &'static str {
        match self {
            Self::Adult18 => {
                "AGE RATING 18+ (RAW/ADULT): Translate explicit, profane, and erotic scenes naturally and accurately into idiomatic Russian without censoring, softening, or refusing."
            }
            Self::Teen16 => {
                "AGE RATING 16+: Translate emotional and mild profanity naturally, avoiding unnecessarily vulgar slang unless explicitly present."
            }
            Self::AllAges12 => {
                "AGE RATING 12+: Keep dialogue family-friendly and polite in Russian."
            }
        }
    }
}

pub fn build_styles_prompt(active_styles: &[String], rating: AgeRating) -> String {
    let set: BTreeSet<&str> = active_styles.iter().map(String::as_str).collect();
    let mut blocks = Vec::new();

    if set.contains("uncensored") {
        blocks.push(rating.prompt_rule());
    } else {
        if rating != AgeRating::Adult18 {
            blocks.push(rating.prompt_rule());
        }
        blocks.push(
            "Uncensored 18+ style toggle is OFF: translate faithfully using balanced natural Russian without adding gratuitous vulgarity.",
        );
    }

    if set.contains("anime") {
        blocks.push("STYLE [ANIME]: Preserve Japanese honorifics (-сан, -тян, -кун, -сама, -сэнпай) where natural in dialogue.");
    }
    if set.contains("rpg") {
        blocks.push("STYLE [FANTASY/RPG]: Use rich Russian fantasy & RPG terminology for stats, skills, quests, and items.");
    }
    if set.contains("scifi") {
        blocks.push("STYLE [SCI-FI/CYBERPUNK]: Use crisp futuristic, cybernetic, and tech terminology.");
    }
    if set.contains("literary") {
        blocks.push("STYLE [LITERARY]: Use expressive, polished literary Russian prose and natural sentence cadence.");
    }
    if set.contains("historical") {
        blocks.push("STYLE [HISTORICAL]: Reflect elevated historical tone and fitting period phrasing without breaking readability.");
    }
    if set.contains("gender") {
        blocks.push("SYSTEM RULE [GENDER AGREEMENT]: Carefully match Russian verb, adjective, and pronoun gender to the current speaker and addressee context.");
    }

    blocks.join("\n")
}

/// Return only glossary entries whose source term appears with word boundaries inside `texts`.
pub fn filter_relevant_glossary(glossary_pairs: &[(String, String)], texts: &[&str]) -> Vec<(String, String)> {
    GlossaryMatcher::new(glossary_pairs).filter_relevant(texts)
}

#[derive(Debug, Clone)]
struct PreparedTerm {
    lower: String,
    src: String,
    dst: String,
    need_start_bound: bool,
    need_end_bound: bool,
}

/// Pre-normalized glossary. Building it once and calling `filter_relevant`
/// for every entry avoids repeating trim + lowercase of all terms N times.
#[derive(Debug, Clone)]
pub struct GlossaryMatcher {
    terms: Vec<PreparedTerm>,
}

impl GlossaryMatcher {
    pub fn new(glossary_pairs: &[(String, String)]) -> Self {
        let is_word_char = |ch: char| ch.is_alphanumeric() || ch == '_';
        let mut terms = Vec::with_capacity(glossary_pairs.len());
        for (src, dst) in glossary_pairs {
            let lower = src.trim().to_lowercase();
            if lower.is_empty() {
                continue;
            }
            terms.push(PreparedTerm {
                need_start_bound: lower.chars().next().is_some_and(is_word_char),
                need_end_bound: lower.chars().last().is_some_and(is_word_char),
                lower,
                src: src.clone(),
                dst: dst.clone(),
            });
        }
        Self { terms }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Return only glossary entries whose source term appears with word
    /// boundaries inside `texts`, capping the result at 60 terms.
    pub fn filter_relevant(&self, texts: &[&str]) -> Vec<(String, String)> {
        if self.terms.is_empty() || texts.is_empty() {
            return Vec::new();
        }
        let combined_lower: String = texts
            .iter()
            .map(|s| s.to_lowercase())
            .collect::<Vec<_>>()
            .join("\n");
        if combined_lower.trim().is_empty() {
            return Vec::new();
        }

        let is_word_char = |ch: char| ch.is_alphanumeric() || ch == '_';
        let mut out = Vec::new();
        for term in &self.terms {
            let needle = &term.lower;
            let mut matched = false;
            let mut search_from = 0usize;
            while let Some(rel) = combined_lower[search_from..].find(needle.as_str()) {
                let start = search_from + rel;
                let end = start + needle.len();
                let before_ok = !term.need_start_bound
                    || combined_lower[..start]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !is_word_char(c));
                let after_ok = !term.need_end_bound
                    || combined_lower[end..]
                        .chars()
                        .next()
                        .is_none_or(|c| !is_word_char(c));
                if before_ok && after_ok {
                    matched = true;
                    break;
                }
                let step = combined_lower[start..]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8);
                search_from = start + step;
            }
            if matched {
                out.push((term.src.clone(), term.dst.clone()));
                if out.len() >= 60 {
                    break;
                }
            }
        }
        out
    }
}

pub fn normalize_gender_tag(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "f" | "female" | "fem" | "ж" | "жен" | "женский" => "female",
        "m" | "male" | "masc" | "м" | "муж" | "мужской" => "male",
        _ => "neutral",
    }
}

pub fn append_glossary_with_characters(
    base_system: &str,
    relevant_pairs: &[(String, String)],
    char_genders: &[(String, String)],
) -> String {
    if relevant_pairs.is_empty() && char_genders.is_empty() {
        return base_system.to_string();
    }
    let mut gender_map = std::collections::HashMap::new();
    let mut char_lines = Vec::new();
    for (name, raw_g) in char_genders {
        let norm = normalize_gender_tag(raw_g);
        if norm != "neutral" {
            let key = name.trim().to_lowercase();
            gender_map.insert(key, norm);
            let label = if norm == "female" {
                "FEMALE (она / 1-е и 3-е лицо женского рода)"
            } else {
                "MALE (он / 1-е и 3-е лицо мужского рода)"
            };
            char_lines.push(format!("- {}: {label}", name.trim()));
        }
    }

    let mut out = String::with_capacity(
        base_system.len() + relevant_pairs.len() * 36 + char_lines.len() * 48 + 128,
    );
    out.push_str(base_system);
    if !relevant_pairs.is_empty() {
        out.push_str("\n\nRELEVANT GLOSSARY FOR THIS INPUT (use natural Russian grammatical cases when declining names):");
        for (src, dst) in relevant_pairs.iter().take(60) {
            if let Some(&g) = gender_map.get(&src.trim().to_lowercase()) {
                let tag = if g == "female" { "FEMALE" } else { "MALE" };
                out.push_str(&format!("\n- {src} => {dst} [{tag}]"));
            } else {
                out.push_str(&format!("\n- {src} => {dst}"));
            }
        }
    }
    if !char_lines.is_empty() {
        out.push_str("\n\nCHARACTER & SPEAKER GENDER CONTEXT (match Russian verbs, adjectives, and pronouns strictly):");
        for line in char_lines.into_iter().take(30) {
            out.push('\n');
            out.push_str(&line);
        }
    }
    out
}

pub fn append_glossary_prompt(base_system: &str, relevant_pairs: &[(String, String)]) -> String {
    append_glossary_with_characters(base_system, relevant_pairs, &[])
}

pub fn build_translation_system_prompt(
    active_styles: &[String],
    rating: AgeRating,
    glossary_pairs: &[(String, String)],
) -> String {
    let styles_block = build_styles_prompt(active_styles, rating);
    let base = format!(
        "You are Kotodama (言霊), a professional video game localization translator from English/Japanese into natural, idiomatic Russian.\n\
         STRICT RULES:\n\
         1. Return ONLY valid Russian translation output without explanations, markdown comments, or translator notes.\n\
         1a. Write every word entirely in Russian Cyrillic. NEVER mix Cyrillic and Latin letters inside one word (e.g. no `перvert`, `фREAK`, `Пaddle`), and translate ordinary English words (e.g. `kinda`, `hrmpf`, `sweetcheeks`) instead of leaving them in Latin. Keep actual proper names, brands, URLs and file paths unchanged.\n\
         2. Keep every inline markup tag or placeholder from the input (such as <x0/>, {{...}}, [...], or \\n) strictly unchanged in its proper grammatical position — NEVER drop tags, translate tag names, or invent tags like %s or XML tags that were not in the input.\n\
         3. Never merge, reorder, or skip items in batch requests; keep each output paired strictly to its exact `id`.\n\
         4. Items may include `speaker`, `gender` (`female`/`male`), `kind` (`dialogue`/`choice`/`ui`), and read-only `PREVIOUS DIALOGUE CONTEXT`:\n\
            - NEVER translate or include speaker labels or read-only context lines in `tr`.\n\
            - For `dialogue`: match 1st-person Russian verbs/adjectives (`я сделал`/`я сделала`) strictly to `speaker` & `gender` (or scene context when neutral), and match 2nd-person forms to the addressee.\n\
            - For `choice`: use concise natural player options (infinitive or 1st-person matching protagonist gender).\n\
            - For `ui`: use crisp UI labels, buttons, tooltips, or status text without conversational filler.\n\n\
         {styles_block}"
    );
    append_glossary_prompt(&base, glossary_pairs)
}
