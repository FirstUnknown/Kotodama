pub mod spm;
pub mod translator;

use std::path::Path;

use serde::{Deserialize, Serialize};
pub use kotodama_ort::find_onnxruntime_dll;
pub use translator::{locate_onnx_mt, opus_mt_onnx_specs, OpusMtTranslator};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachineModelStatus {
    pub installed: bool,
    pub size_mb: u64,
    pub download_mb: u64,
    pub model_dir: String,
    pub onnx_ready: bool,
}

pub fn check_opus_mt_status(models_dir: &Path) -> MachineModelStatus {
    if let Some(onnx) = locate_onnx_mt(models_dir) {
        let enc_b = std::fs::metadata(&onnx.encoder_onnx).map(|m| m.len()).unwrap_or(0);
        let dec_b = std::fs::metadata(&onnx.decoder_onnx).map(|m| m.len()).unwrap_or(0);
        let size_mb = (enc_b + dec_b) / 1_048_576;
        return MachineModelStatus {
            installed: true,
            size_mb,
            download_mb: 165,
            model_dir: onnx.onnx_dir.display().to_string(),
            onnx_ready: true,
        };
    }

    let ct2_dir = models_dir.join("opus-mt-tc-big-en-ru");
    let model_bin = ct2_dir.join("model.bin");
    let ct2_mb = std::fs::metadata(&model_bin)
        .map(|m| m.len() / 1_048_576)
        .unwrap_or(0);

    MachineModelStatus {
        installed: false,
        size_mb: ct2_mb,
        download_mb: 165,
        model_dir: models_dir.join("opus-mt-en-ru-onnx").display().to_string(),
        onnx_ready: false,
    }
}
