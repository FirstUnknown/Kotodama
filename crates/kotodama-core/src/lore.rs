use std::collections::{HashMap, HashSet};

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScannedLoreTerm {
    pub source: String,
    pub target: String,
    pub category: String,
    pub count: usize,
    pub approved: bool,
}

pub struct LoreScanner;

impl LoreScanner {
    fn known_title(word: &str) -> Option<&'static str> {
        match word.to_lowercase().as_str() {
            "lady" => Some("Леди"),
            "lord" => Some("Лорд"),
            "captain" => Some("Капитан"),
            "commander" => Some("Командир"),
            "doctor" | "dr." | "dr" => Some("Доктор"),
            "professor" | "prof." => Some("Профессор"),
            "princess" => Some("Принцесса"),
            "prince" => Some("Принц"),
            "master" => Some("Мастер"),
            "mistress" => Some("Госпожа"),
            "elder" => Some("Старейшина"),
            _ => None,
        }
    }

    fn known_name(word: &str) -> Option<&'static str> {
        match word.to_lowercase().as_str() {
            "evelyn" => Some("Эвелин"),
            "luna" => Some("Луна"),
            "sam" => Some("Сэм"),
            "john" => Some("Джон"),
            "jane" => Some("Джейн"),
            "monica" => Some("Моника"),
            "miku" => Some("Мику"),
            "alice" => Some("Алиса"),
            "lisa" => Some("Лиза"),
            "sarah" => Some("Сара"),
            "michael" => Some("Майкл"),
            "david" => Some("Дэвид"),
            "alex" => Some("Алекс"),
            "emma" => Some("Эмма"),
            "olivia" => Some("Оливия"),
            "sophia" => Some("София"),
            "anna" => Some("Анна"),
            "maria" => Some("Мария"),
            "victoria" => Some("Виктория"),
            "chloe" => Some("Хлоя"),
            "lily" => Some("Лили"),
            "arthur" => Some("Артур"),
            "merlin" => Some("Мерлин"),
            "ellie" => Some("Элли"),
            "maid" => Some("Горничная"),
            "unknown" => Some("Неизвестный"),
            _ => None,
        }
    }

    pub fn transliterate(name: &str) -> String {
        let s = name.trim();
        if s.is_empty() {
            return String::new();
        }
        let words: Vec<&str> = s.split_whitespace().collect();
        if words.len() > 1 {
            return words
                .into_iter()
                .map(|w| Self::known_title(w).map(str::to_string).unwrap_or_else(|| Self::transliterate(w)))
                .collect::<Vec<_>>()
                .join(" ");
        }
        if let Some((left, right)) = s.split_once('-') {
            let p0 = Self::transliterate(left);
            let right_tr = Self::transliterate(right);
            let p1 = match right.to_lowercase().as_str() {
                "san" => "сан",
                "kun" => "кун",
                "chan" => "тян",
                "sama" => "сама",
                "senpai" => "сэмпай",
                "dono" => "доно",
                "sensei" => "сэнсэй",
                _ => right_tr.as_str(),
            };
            return format!("{p0}-{p1}");
        }
        if let Some(known) = Self::known_name(s) {
            return known.to_string();
        }

        let mut low = s.to_lowercase();
        let rules = [
            ("sch", "щ"), ("sh", "ш"), ("ch", "ч"), ("th", "т"), ("ph", "ф"),
            ("ya", "я"), ("yu", "ю"), ("yo", "ё"), ("ye", "е"), ("ck", "к"),
            ("ee", "и"), ("oo", "у"), ("ea", "и"), ("ai", "ай"), ("ay", "эй"),
            ("ey", "ей"), ("oi", "ой"), ("oy", "ой"),
            ("a", "а"), ("b", "б"), ("v", "в"), ("w", "в"), ("g", "г"),
            ("d", "д"), ("e", "е"), ("z", "з"), ("i", "и"), ("j", "дж"),
            ("k", "к"), ("l", "л"), ("m", "м"), ("n", "н"), ("o", "о"),
            ("p", "п"), ("r", "р"), ("s", "с"), ("t", "т"), ("u", "у"),
            ("f", "ф"), ("h", "х"), ("c", "к"), ("x", "кс"), ("y", "и"), ("q", "к"),
        ];
        for (eng, rus) in rules {
            low = low.replace(eng, rus);
        }
        let mut chars = low.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        }
    }

    pub fn scan_texts(entries: &[(&str, &str)]) -> Vec<ScannedLoreTerm> {
        let mut speakers: HashMap<String, usize> = HashMap::new();
        let mut entities: HashMap<(String, &'static str), usize> = HashMap::new();

        let honorifics_re = Regex::new(r"\b([A-Z][a-z]+)[-\s](?i:san|kun|chan|sama|senpai|dono|sensei)\b").unwrap();
        let titles_re = Regex::new(r"\b(Lord|Lady|Captain|Commander|Doctor|Dr\.|Professor|Prof\.|Princess|Prince|Master|Mistress|Elder)\s+([A-Z][a-z]+)\b").unwrap();
        let loc_re = Regex::new(r"\b([A-Z][a-z]+)\s+(Academy|Kingdom|Empire|Guild|Forest|Castle|Tower|Cave|Dungeon|Village|Town|City|Shrine|Temple)\b").unwrap();

        for (speaker, text) in entries {
            let spk = speaker.trim().trim_matches(|c| c == '\'' || c == '"' || c == '[' || c == ']');
            if spk.len() >= 2 && !spk.chars().all(|c| c.is_ascii_digit()) {
                *speakers.entry(spk.to_string()).or_insert(0) += 1;
            }
            for cap in honorifics_re.captures_iter(text) {
                let ent = format!("{}-{}", &cap[1], &cap[2]);
                *entities.entry((ent, "Имя с суффиксом")).or_insert(0) += 1;
            }
            for cap in titles_re.captures_iter(text) {
                let ent = format!("{} {}", &cap[1], &cap[2]);
                *entities.entry((ent, "Титул")).or_insert(0) += 1;
            }
            for cap in loc_re.captures_iter(text) {
                let ent = format!("{} {}", &cap[1], &cap[2]);
                *entities.entry((ent, "Локация")).or_insert(0) += 1;
            }
        }

        let mut spk_vec: Vec<_> = speakers.into_iter().collect();
        spk_vec.sort_by(|a, b| b.1.cmp(&a.1));

        let mut ent_vec: Vec<_> = entities.into_iter().collect();
        ent_vec.sort_by(|a, b| b.1.cmp(&a.1));

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (spk, count) in spk_vec.into_iter().take(60) {
            if seen.insert(spk.to_lowercase()) {
                out.push(ScannedLoreTerm {
                    target: Self::transliterate(&spk),
                    source: spk,
                    category: "Имя / Спикер".into(),
                    count,
                    approved: true,
                });
            }
        }
        for ((ent, cat), count) in ent_vec.into_iter().take(60) {
            if seen.insert(ent.to_lowercase()) {
                out.push(ScannedLoreTerm {
                    target: Self::transliterate(&ent),
                    source: ent,
                    category: cat.into(),
                    count,
                    approved: true,
                });
            }
        }
        out
    }

    fn known_gender(name: &str) -> Option<&'static str> {
        let low = name.trim().to_lowercase();
        for tok in low.split(|c: char| !c.is_alphabetic()) {
            match tok {
                "lady" | "mistress" | "princess" | "queen" | "girl" | "woman" | "maid"
                | "sister" | "mom" | "mother" | "aunt" | "nun" | "waitress" | "actress"
                | "mrs" | "ms" | "miss" => return Some("f"),
                "lord" | "prince" | "king" | "boy" | "man" | "brother" | "dad" | "father"
                | "uncle" | "monk" | "mr" | "sir" => return Some("m"),
                _ => {}
            }
        }
        match low.as_str() {
            "evelyn" | "luna" | "jane" | "monica" | "miku" | "alice" | "lisa" | "sarah"
            | "emma" | "olivia" | "sophia" | "anna" | "maria" | "victoria" | "chloe"
            | "lily" | "ellie" | "soraya" | "marlie" | "beatrice" | "elaine" | "jasmine"
            | "amanda" | "emily" | "claire" | "ashley" | "rachel" | "hannah" | "jessica"
            | "megan" | "amy" | "karen" | "laura" | "rebecca" | "elena" | "nina" | "mia"
            | "grace" | "ruby" | "daisy" | "eva" | "stella" | "zoe" | "ariana" => Some("f"),
            "john" | "michael" | "david" | "arthur" | "merlin" | "peter" | "james"
            | "robert" | "william" | "richard" | "thomas" | "daniel" | "paul" | "mark"
            | "kevin" | "brian" | "jack" | "ezra" | "adam" | "luke" | "markus"
            | "marcus" | "lucas" | "noah" | "oliver" | "henry" | "leo" | "max" => Some("m"),
            _ => None,
        }
    }

    fn has_word(lower_text: &str, word: &str) -> bool {
        let is_w = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let mut from = 0usize;
        while let Some(rel) = lower_text[from..].find(word) {
            let start = from + rel;
            let end = start + word.len();
            let left_ok = lower_text[..start].chars().next_back().is_none_or(|c| !is_w(c));
            let right_ok = lower_text[end..].chars().next().is_none_or(|c| !is_w(c));
            if left_ok && right_ok {
                return true;
            }
            from = end;
        }
        false
    }

    /// Infer likely `"f"` / `"m"` gender per character speaker using titles, names, and unambiguous pronoun mentions.
    /// Generic labels (`Интерфейс`, `Выбор`, `Диалог`, `Игрок`) are skipped so unspecified protagonist defaults to neutral.
    pub fn infer_character_genders(entries: &[(&str, &str)]) -> HashMap<String, String> {
        let mut speakers: HashSet<String> = HashSet::new();
        for (spk, _) in entries {
            let clean = spk
                .trim()
                .trim_matches(|c| c == '\'' || c == '"' || c == '[' || c == ']');
            if clean.len() < 2 || clean.len() > 32 || clean.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let low = clean.to_lowercase();
            if matches!(
                low.as_str(),
                "интерфейс" | "выбор" | "диалог" | "система" | "экран (live)" | "игрок" | "narrator" | "unknown"
            ) {
                continue;
            }
            speakers.insert(clean.to_string());
        }

        let mut scores: HashMap<String, (i32, i32)> = HashMap::new();
        for spk in &speakers {
            let entry = scores.entry(spk.clone()).or_insert((0, 0));
            match Self::known_gender(spk) {
                Some("f") => entry.0 += 4,
                Some("m") => entry.1 += 4,
                _ => {}
            }
        }

        // Prepare matchable ASCII tokens per speaker (avoid 1-2 letter noisy tokens)
        let spk_tokens: Vec<(String, String)> = speakers
            .iter()
            .filter_map(|spk| {
                let first_tok = spk
                    .split_whitespace()
                    .find(|t| t.len() >= 3 && t.chars().all(|c| c.is_ascii_alphabetic()))
                    .unwrap_or(spk.as_str());
                if first_tok.len() >= 3 && first_tok.chars().all(|c| c.is_ascii_alphabetic()) {
                    Some((spk.clone(), first_tok.to_lowercase()))
                } else {
                    None
                }
            })
            .collect();

        for (spk_raw, text) in entries {
            // Focus on narration/unattributed lines where third-person pronouns unambiguously refer to the mentioned character
            if !spk_raw.trim().is_empty() {
                continue;
            }
            let low = text.to_lowercase();
            let fem_pron = Self::has_word(&low, "she")
                || Self::has_word(&low, "her")
                || Self::has_word(&low, "hers")
                || Self::has_word(&low, "herself");
            let masc_pron = Self::has_word(&low, "he")
                || Self::has_word(&low, "him")
                || Self::has_word(&low, "his")
                || Self::has_word(&low, "himself");
            if fem_pron == masc_pron {
                continue;
            }
            let matched: Vec<&String> = spk_tokens
                .iter()
                .filter(|(_, tok)| Self::has_word(&low, tok))
                .map(|(full, _)| full)
                .collect();
            if matched.len() == 1 {
                let sc = scores.entry(matched[0].clone()).or_insert((0, 0));
                if fem_pron {
                    sc.0 += 1;
                } else {
                    sc.1 += 1;
                }
            }
        }

        let mut out = HashMap::new();
        for (spk, (f_score, m_score)) in scores {
            if f_score >= 2 && f_score >= m_score * 3 + (if m_score == 0 { 0 } else { 1 }) {
                out.insert(spk, "f".to_string());
            } else if m_score >= 2 && m_score >= f_score * 3 + (if f_score == 0 { 0 } else { 1 }) {
                out.insert(spk, "m".to_string());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infers_character_genders_from_names_titles_and_pronouns_keeping_mc_neutral() {
        let entries = [
            ("Soraya", "Hi there!"),
            ("Zylar", "Ready?"),
            ("", "Zylar adjusts his jacket before he steps inside."),
            ("", "Later, Zylar checks his watch because he is late."),
            ("Lady Vance", "Follow me."),
            ("Игрок", "I'm ready."),
            ("Interviewer", "Welcome."),
        ];
        let map = LoreScanner::infer_character_genders(&entries);
        assert_eq!(map.get("Soraya").map(String::as_str), Some("f"));
        assert_eq!(map.get("Lady Vance").map(String::as_str), Some("f"));
        assert_eq!(map.get("Zylar").map(String::as_str), Some("m"));
        assert!(!map.contains_key("Игрок"));
        assert!(!map.contains_key("Interviewer"));
    }
}
