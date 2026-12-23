use std::collections::HashMap;
use std::fs;
use std::path::Path;

use anyhow::{bail, Result};

#[derive(Debug, Clone)]
pub struct SpmPiece {
    pub piece: String,
    pub score: f32,
    pub is_control_or_unknown: bool,
}

#[derive(Debug, Clone)]
pub struct SentencePieceModel {
    pub pieces: Vec<SpmPiece>,
    pub piece_to_score: HashMap<String, f32>,
    pub max_piece_char_len: usize,
}

impl SentencePieceModel {
    /// Decode binary `.spm` SentencePiece ModelProto using pure-Rust protobuf wire parsing.
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path)?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut pieces = Vec::new();
        let mut pos = 0usize;

        while pos < bytes.len() {
            let Some((tag, next)) = read_varint(bytes, pos) else {
                break;
            };
            pos = next;
            let field_num = tag >> 3;
            let wire_type = tag & 0x07;
            match (field_num, wire_type) {
                // ModelProto.pieces = field 1, length-delimited
                (1, 2) => {
                    let Some((len, after_len)) = read_varint(bytes, pos) else {
                        break;
                    };
                    let end = after_len.saturating_add(len as usize).min(bytes.len());
                    if let Some(sp) = parse_sentence_piece(&bytes[after_len..end]) {
                        pieces.push(sp);
                    }
                    pos = end;
                }
                _ => {
                    let Some(next_pos) = skip_field(bytes, pos, wire_type) else {
                        break;
                    };
                    pos = next_pos;
                }
            }
        }

        if pieces.is_empty() {
            bail!("Не удалось прочитать токены из .spm файла");
        }

        let mut piece_to_score = HashMap::with_capacity(pieces.len());
        let mut max_piece_char_len = 1usize;
        for p in &pieces {
            if !p.is_control_or_unknown {
                max_piece_char_len = max_piece_char_len.max(p.piece.chars().count());
                piece_to_score.insert(p.piece.clone(), p.score);
            }
        }

        Ok(Self {
            pieces,
            piece_to_score,
            max_piece_char_len,
        })
    }

    /// Encode text to SentencePiece token pieces using Viterbi (highest-score Unigram segmentation).
    pub fn encode_pieces(&self, text: &str) -> Vec<String> {
        let cleaned = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if cleaned.is_empty() {
            return Vec::new();
        }
        let normalized = format!("▁{}", cleaned.replace(' ', "▁"));
        let chars: Vec<char> = normalized.chars().collect();
        let n = chars.len();

        let mut best_score = vec![f64::NEG_INFINITY; n + 1];
        let mut back = vec![0usize; n + 1];
        best_score[0] = 0.0;

        for i in 0..n {
            if best_score[i] == f64::NEG_INFINITY {
                continue;
            }
            let max_end = (i + self.max_piece_char_len).min(n);
            let mut matched_any = false;
            for j in (i + 1)..=max_end {
                let sub: String = chars[i..j].iter().collect();
                if let Some(&sc) = self.piece_to_score.get(&sub) {
                    matched_any = true;
                    let cand = best_score[i] + (sc as f64);
                    if cand > best_score[j] {
                        best_score[j] = cand;
                        back[j] = i;
                    }
                }
            }
            // Single-character fallback so unknown characters never stall segmentation
            if !matched_any || best_score[i + 1] == f64::NEG_INFINITY {
                let cand = best_score[i] - 50.0;
                if cand > best_score[i + 1] {
                    best_score[i + 1] = cand;
                    back[i + 1] = i;
                }
            }
        }

        let mut out = Vec::new();
        let mut cur = n;
        while cur > 0 {
            let prev = back[cur];
            let sub: String = chars[prev..cur].iter().collect();
            out.push(sub);
            cur = prev;
        }
        out.reverse();
        out
    }

    pub fn decode_pieces(pieces: &[String]) -> String {
        let joined: String = pieces
            .iter()
            .filter(|p| !matches!(p.as_str(), "<s>" | "</s>" | "<pad>" | "<unk>"))
            .map(String::as_str)
            .collect();
        joined.replace('▁', " ").trim().to_string()
    }
}

fn parse_sentence_piece(data: &[u8]) -> Option<SpmPiece> {
    let mut piece = String::new();
    let mut score = 0.0_f32;
    let mut kind = 1u64; // NORMAL = 1
    let mut pos = 0usize;

    while pos < data.len() {
        let (tag, next) = read_varint(data, pos)?;
        pos = next;
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        match (field_num, wire_type) {
            (1, 2) => {
                let (len, after_len) = read_varint(data, pos)?;
                let end = after_len.saturating_add(len as usize).min(data.len());
                piece = String::from_utf8_lossy(&data[after_len..end]).into_owned();
                pos = end;
            }
            (2, 5) => {
                if pos + 4 <= data.len() {
                    score = f32::from_le_bytes(data[pos..pos + 4].try_into().ok()?);
                    pos += 4;
                } else {
                    break;
                }
            }
            (3, 0) => {
                let (val, next_pos) = read_varint(data, pos)?;
                kind = val;
                pos = next_pos;
            }
            _ => pos = skip_field(data, pos, wire_type)?,
        }
    }
    if piece.is_empty() {
        None
    } else {
        Some(SpmPiece {
            piece,
            score,
            is_control_or_unknown: matches!(kind, 2 | 3),
        })
    }
}

fn read_varint(data: &[u8], mut pos: usize) -> Option<(u64, usize)> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while pos < data.len() && shift < 64 {
        let b = data[pos];
        pos += 1;
        val |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Some((val, pos));
        }
        shift += 7;
    }
    None
}

fn skip_field(data: &[u8], pos: usize, wire_type: u64) -> Option<usize> {
    match wire_type {
        0 => read_varint(data, pos).map(|(_, p)| p),
        1 => Some((pos + 8).min(data.len())),
        2 => read_varint(data, pos).map(|(l, p)| p.saturating_add(l as usize).min(data.len())),
        5 => Some((pos + 4).min(data.len())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spm_loads_and_roundtrips_real_or_synthetic() {
        // Test against synthetic mini protobuf ModelProto containing "▁Hello" (-1.0) and "▁world" (-1.5)
        fn encode_sp(piece: &str, score: f32) -> Vec<u8> {
            let mut body = Vec::new();
            body.push(0x0a); // field 1 string
            body.push(piece.len() as u8);
            body.extend_from_slice(piece.as_bytes());
            body.push(0x15); // field 2 float
            body.extend_from_slice(&score.to_le_bytes());
            let mut wrapped = vec![0x0a, body.len() as u8];
            wrapped.extend_from_slice(&body);
            wrapped
        }
        let mut raw = Vec::new();
        raw.extend_from_slice(&encode_sp("▁Hello", -1.0));
        raw.extend_from_slice(&encode_sp("▁world", -1.2));

        let spm = SentencePieceModel::from_bytes(&raw).unwrap();
        let pieces = spm.encode_pieces("Hello world");
        assert_eq!(pieces, vec!["▁Hello", "▁world"]);
        assert_eq!(SentencePieceModel::decode_pieces(&pieces), "Hello world");
    }
}
