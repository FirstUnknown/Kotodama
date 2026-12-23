use std::time::Instant;

use anyhow::{bail, Result};
use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;

use crate::capture::BgraFrame;

#[derive(Debug, Clone)]
pub struct WinOcrOutput {
    pub text: String,
    pub lines: Vec<String>,
    pub ocr_ms: u64,
}

pub fn check_english_ocr_available() -> bool {
    let Ok(lang) = Language::CreateLanguage(&HSTRING::from("en-US")) else {
        return false;
    };
    OcrEngine::IsLanguageSupported(&lang).unwrap_or(false)
        || OcrEngine::TryCreateFromUserProfileLanguages().is_ok()
}

pub fn recognize_bgra_frame(frame: &BgraFrame) -> Result<WinOcrOutput> {
    let start = Instant::now();
    let engine = if let Ok(lang) = Language::CreateLanguage(&HSTRING::from("en-US"))
        && let Ok(eng) = OcrEngine::TryCreateFromLanguage(&lang)
    {
        eng
    } else {
        OcrEngine::TryCreateFromUserProfileLanguages()
            .map_err(|e| anyhow::anyhow!("Windows OCR недоступен: {e}"))?
    };

    let ibuf = CryptographicBuffer::CreateFromByteArray(&frame.bytes)
        .map_err(|e| anyhow::anyhow!("CryptographicBuffer error: {e}"))?;
    let bmp = SoftwareBitmap::CreateCopyFromBuffer(
        &ibuf,
        BitmapPixelFormat::Bgra8,
        frame.width,
        frame.height,
    )
    .map_err(|e| anyhow::anyhow!("SoftwareBitmap error: {e}"))?;

    let result = engine
        .RecognizeAsync(&bmp)?
        .get()
        .map_err(|e| anyhow::anyhow!("OcrEngine RecognizeAsync error: {e}"))?;

    let lines_iv = result.Lines()?;
    let mut lines = Vec::with_capacity(lines_iv.Size()? as usize);
    for line in lines_iv {
        let s = line.Text()?.to_string();
        let trimmed = s.trim().to_string();
        if !trimmed.is_empty() {
            lines.push(trimmed);
        }
    }

    if lines.is_empty() {
        bail!("Текст на кадре не обнаружен");
    }

    let text = lines.join(" ");
    Ok(WinOcrOutput {
        text,
        lines,
        ocr_ms: start.elapsed().as_millis() as u64,
    })
}
