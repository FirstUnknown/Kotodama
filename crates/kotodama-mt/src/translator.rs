use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use ort::session::Session;
use ort::value::Tensor;

use crate::spm::SentencePieceModel;

#[derive(Debug, Clone)]
pub struct MtModelFiles {
    pub onnx_dir: PathBuf,
    pub encoder_onnx: PathBuf,
    pub decoder_onnx: PathBuf,
    pub source_spm: PathBuf,
    pub target_spm: PathBuf,
    pub vocab_json: PathBuf,
}

pub fn opus_mt_onnx_specs() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        (
            "encoder_model_quantized.onnx",
            "https://huggingface.co/Xenova/opus-mt-en-ru/resolve/main/onnx/encoder_model_quantized.onnx",
            "97f28d8295d231b7da721ded06fa8c034787df2122cd8f85b904abdc4d15bd53",
        ),
        (
            "decoder_model_quantized.onnx",
            "https://huggingface.co/Xenova/opus-mt-en-ru/resolve/main/onnx/decoder_model_quantized.onnx",
            "7e4e602c31130176b086cd4bf31d6d08d44a6a367617e910870e0ea3e5408574",
        ),
        (
            "source.spm",
            "https://huggingface.co/Xenova/opus-mt-en-ru/resolve/main/source.spm",
            "16bebef1389a0b8ab452772c4e35b9e605e5713f8ac7baa71ca701394eaa086d",
        ),
        (
            "target.spm",
            "https://huggingface.co/Xenova/opus-mt-en-ru/resolve/main/target.spm",
            "745998e51ba5b058e38b7ac7765c25c43ed5c1c39cc92b27163b9b2e323c9d7c",
        ),
        (
            "vocab.json",
            "https://huggingface.co/Xenova/opus-mt-en-ru/resolve/main/vocab.json",
            "5cf0d95d930d8d3e783c9e2f46a72f08b43a18060dab4ddefbcb66a733efedcb",
        ),
    ]
}

pub fn locate_onnx_mt(models_dir: &Path) -> Option<MtModelFiles> {
    let dir = models_dir.join("opus-mt-en-ru-onnx");
    let enc = ["encoder_model_quantized.onnx", "encoder_model.onnx"]
        .into_iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file())?;
    let dec = ["decoder_model_quantized.onnx", "decoder_model.onnx"]
        .into_iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file())?;
    let source_spm = dir.join("source.spm");
    let target_spm = dir.join("target.spm");
    let vocab_json = dir.join("vocab.json");
    if source_spm.is_file() && vocab_json.is_file() {
        Some(MtModelFiles {
            onnx_dir: dir,
            encoder_onnx: enc,
            decoder_onnx: dec,
            source_spm,
            target_spm,
            vocab_json,
        })
    } else {
        None
    }
}

pub struct OpusMtTranslator {
    _env: Arc<ort::environment::Environment>,
    encoder: Session,
    decoder: Session,
    spm: SentencePieceModel,
    token_to_id: HashMap<String, i64>,
    id_to_token: Vec<String>,
    unk_id: i64,
    eos_id: i64,
    pad_id: i64,
}

impl OpusMtTranslator {
    pub fn load(models_dir: &Path, resources_dir: &Path) -> Result<Self> {
        let env = kotodama_ort::environment(resources_dir)?;

        let Some(files) = locate_onnx_mt(models_dir) else {
            bail!("ONNX-модель OPUS-MT не скачана. Нажмите «Скачать» на вкладке «Модели» или в блоке «Машинный перевод».");
        };

        let spm = SentencePieceModel::load(&files.source_spm)?;
        let raw_vocab = fs::read_to_string(&files.vocab_json)?;
        let token_to_id: HashMap<String, i64> =
            serde_json::from_str(&raw_vocab).context("Неверный формат vocab.json")?;
        let max_id = token_to_id.values().copied().max().unwrap_or(0).max(0) as usize;
        let mut id_to_token = vec![String::new(); max_id + 1];
        for (tok, &id) in &token_to_id {
            if let Ok(u) = usize::try_from(id)
                && u < id_to_token.len()
            {
                id_to_token[u] = tok.clone();
            }
        }

        let unk_id = *token_to_id.get("<unk>").unwrap_or(&1);
        let eos_id = *token_to_id.get("</s>").unwrap_or(&0);
        let pad_id = *token_to_id.get("<pad>").unwrap_or(&62517);

        let encoder = Session::builder(&env)?.commit_from_file(&files.encoder_onnx)?;
        let decoder = Session::builder(&env)?.commit_from_file(&files.decoder_onnx)?;

        Ok(Self {
            _env: env,
            encoder,
            decoder,
            spm,
            token_to_id,
            id_to_token,
            unk_id,
            eos_id,
            pad_id,
        })
    }

    pub fn translate_line(&mut self, text: &str) -> Result<String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(String::new());
        }
        let pieces = self.spm.encode_pieces(trimmed);
        let mut input_ids: Vec<i64> = pieces
            .iter()
            .take(511)
            .map(|p| *self.token_to_id.get(p).unwrap_or(&self.unk_id))
            .collect();
        input_ids.push(self.eos_id);
        let seq_len = input_ids.len();
        let attn_mask = vec![1_i64; seq_len];

        let enc_ids = Tensor::from_array(([1usize, seq_len], input_ids))?;
        let enc_mask = Tensor::from_array(([1usize, seq_len], attn_mask.clone()))?;

        let enc_outputs = self.encoder.run(ort::inputs![
            "input_ids" => enc_ids,
            "attention_mask" => enc_mask,
        ])?;
        let (enc_shape, enc_slice) = enc_outputs[0].try_extract_tensor::<f32>()?;
        let enc_dims: Vec<usize> = enc_shape.iter().map(|&d| d as usize).collect();
        let enc_hidden_vec = enc_slice.to_vec();
        drop(enc_outputs);

        let mut dec_ids: Vec<i64> = vec![self.pad_id];
        let mut out_pieces: Vec<String> = Vec::new();

        for _ in 0..128 {
            let dec_len = dec_ids.len();
            let d_ids_t = Tensor::from_array(([1usize, dec_len], dec_ids.clone()))?;
            let e_mask_t = Tensor::from_array(([1usize, seq_len], attn_mask.clone()))?;
            let e_hid_t = Tensor::from_array((enc_dims.clone(), enc_hidden_vec.clone()))?;

            let dec_out = self.decoder.run(ort::inputs![
                "input_ids" => d_ids_t,
                "encoder_attention_mask" => e_mask_t,
                "encoder_hidden_states" => e_hid_t,
            ])?;

            let (logits_shape, logits) = dec_out[0].try_extract_tensor::<f32>()?;
            let vocab_sz = *logits_shape.last().unwrap_or(&0) as usize;
            if vocab_sz == 0 || logits.len() < vocab_sz {
                break;
            }
            let last_step_offset = (dec_len - 1) * vocab_sz;
            let step_logits = &logits[last_step_offset..last_step_offset + vocab_sz];

            let mut best_id = 0usize;
            let mut best_val = f32::NEG_INFINITY;
            for (vid, &val) in step_logits.iter().enumerate() {
                if val > best_val {
                    best_val = val;
                    best_id = vid;
                }
            }

            let next_id = best_id as i64;
            if next_id == self.eos_id {
                break;
            }
            dec_ids.push(next_id);
            if let Some(tok) = self.id_to_token.get(best_id) {
                out_pieces.push(tok.clone());
            }
        }

        Ok(SentencePieceModel::decode_pieces(&out_pieces))
    }
}

#[cfg(test)]
mod tests {
    use super::opus_mt_onnx_specs;

    #[test]
    fn onnx_specs_pin_sha256_for_every_file() {
        let specs = opus_mt_onnx_specs();
        assert_eq!(specs.len(), 5);
        for (_, url, sha256) in specs {
            assert!(url.starts_with("https://"));
            assert_eq!(sha256.len(), 64, "missing SHA-256 for {url}");
            assert!(sha256.chars().all(|c| c.is_ascii_hexdigit()));
        }
    }
}
