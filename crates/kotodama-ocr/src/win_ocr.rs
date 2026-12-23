use std::time::Instant;

use anyhow::{bail, Result};
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;

use crate::capture::BgraFrame;

const OCR_MAX_DIMENSION: i32 = 2600;

#[derive(Debug, Clone)]
pub struct WinOcrOutput {
    pub text: String,
    pub lines: Vec<String>,
    pub ocr_ms: u64,
}

pub fn check_english_ocr_available() -> bool {
    let Ok(languages) = OcrEngine::AvailableRecognizerLanguages() else {
        return false;
    };
    languages.into_iter().any(|language| {
        language
            .LanguageTag()
            .map(|tag| {
                let tag = tag.to_string().to_ascii_lowercase();
                tag == "en" || tag.starts_with("en-")
            })
            .unwrap_or(false)
    })
}

fn create_ocr_engine() -> Result<OcrEngine> {
    let languages = OcrEngine::AvailableRecognizerLanguages()
        .map_err(|e| anyhow::anyhow!("Windows OCR недоступен: {e}"))?;
    for language in languages {
        let is_english = language
            .LanguageTag()
            .map(|tag| {
                let tag = tag.to_string().to_ascii_lowercase();
                tag == "en" || tag.starts_with("en-")
            })
            .unwrap_or(false);
        if is_english && let Ok(engine) = OcrEngine::TryCreateFromLanguage(&language) {
            return Ok(engine);
        }
    }
    bail!("Windows OCR: не установлен английский язык распознавания")
}

fn luminance_histogram(frame: &BgraFrame) -> Option<(Vec<u8>, [u32; 256])> {
    let width = frame.width.max(0) as usize;
    let height = frame.height.max(0) as usize;
    let pixels = width.checked_mul(height)?;
    if width < 8 || height < 8 || frame.bytes.len() < pixels.checked_mul(4)? {
        return None;
    }
    let mut gray = vec![0u8; pixels];
    let mut histogram = [0u32; 256];
    for (i, out) in gray.iter_mut().enumerate() {
        let p = i * 4;
        let b = frame.bytes[p] as u32;
        let g = frame.bytes[p + 1] as u32;
        let r = frame.bytes[p + 2] as u32;
        let value = ((r * 299 + g * 587 + b * 114) / 1000) as u8;
        *out = value;
        histogram[value as usize] += 1;
    }
    Some((gray, histogram))
}

fn percentile(histogram: &[u32; 256], total: usize, percentile: f64) -> u8 {
    let target = (total as f64 * percentile) as u32;
    let mut accumulated = 0u32;
    for (value, count) in histogram.iter().enumerate() {
        accumulated += count;
        if accumulated >= target {
            return value as u8;
        }
    }
    255
}

fn stretch_contrast(gray: &mut [u8]) {
    let mut histogram = [0u32; 256];
    for value in gray.iter() {
        histogram[*value as usize] += 1;
    }
    let low = percentile(&histogram, gray.len(), 0.02) as i32;
    let high = percentile(&histogram, gray.len(), 0.98) as i32;
    if high <= low + 4 {
        return;
    }
    let span = high - low;
    for value in gray.iter_mut() {
        let stretched = ((*value as i32 - low).clamp(0, span) * 255 / span) as u8;
        *value = stretched;
    }
}

fn invert_if_dark_background(gray: &mut [u8]) {
    let mean = gray.iter().map(|v| *v as u64).sum::<u64>() / gray.len().max(1) as u64;
    if mean < 128 {
        for value in gray.iter_mut() {
            *value = 255 - *value;
        }
    }
}

fn resize_gray_bilinear(src: &[u8], width: i32, height: i32, new_width: i32, new_height: i32) -> Vec<u8> {
    let mut out = vec![0u8; new_width as usize * new_height as usize];
    if new_width <= 0 || new_height <= 0 {
        return out;
    }
    let x_scale = if new_width > 1 {
        (width - 1) as f32 / (new_width - 1) as f32
    } else {
        0.0
    };
    let y_scale = if new_height > 1 {
        (height - 1) as f32 / (new_height - 1) as f32
    } else {
        0.0
    };
    for y in 0..new_height {
        let sy = y as f32 * y_scale;
        let y0 = sy.floor() as i32;
        let y1 = (y0 + 1).min(height - 1);
        let fy = sy - y0 as f32;
        for x in 0..new_width {
            let sx = x as f32 * x_scale;
            let x0 = sx.floor() as i32;
            let x1 = (x0 + 1).min(width - 1);
            let fx = sx - x0 as f32;
            let top = src[(y0 * width + x0) as usize] as f32 * (1.0 - fx)
                + src[(y0 * width + x1) as usize] as f32 * fx;
            let bottom = src[(y1 * width + x0) as usize] as f32 * (1.0 - fx)
                + src[(y1 * width + x1) as usize] as f32 * fx;
            out[(y * new_width + x) as usize] = (top * (1.0 - fy) + bottom * fy).round() as u8;
        }
    }
    out
}

/// Windows OCR is noticeably weaker on small, low-contrast and light-on-dark text.
/// Feed it a neutral, contrast-stretched, dark-on-light image in range of its max size.
pub fn preprocess_for_ocr(frame: &BgraFrame) -> Option<BgraFrame> {
    let (mut gray, _) = luminance_histogram(frame)?;
    stretch_contrast(&mut gray);
    invert_if_dark_background(&mut gray);

    let max_dimension = frame.width.max(frame.height) as f64;
    let scale = if max_dimension > OCR_MAX_DIMENSION as f64 {
        OCR_MAX_DIMENSION as f64 / max_dimension
    } else if max_dimension < 2000.0 {
        (OCR_MAX_DIMENSION as f64 / max_dimension).min(2.0)
    } else {
        1.0
    };
    let new_width = ((frame.width as f64 * scale).round() as i32).clamp(1, OCR_MAX_DIMENSION);
    let new_height = ((frame.height as f64 * scale).round() as i32).clamp(1, OCR_MAX_DIMENSION);
    let gray = if new_width != frame.width || new_height != frame.height {
        resize_gray_bilinear(&gray, frame.width, frame.height, new_width, new_height)
    } else {
        gray
    };

    let mut bytes = vec![0u8; gray.len() * 4];
    for (i, value) in gray.iter().enumerate() {
        let p = i * 4;
        bytes[p] = *value;
        bytes[p + 1] = *value;
        bytes[p + 2] = *value;
        bytes[p + 3] = 255;
    }
    Some(BgraFrame { width: new_width, height: new_height, bytes })
}

fn recognize_with_engine(
    engine: &OcrEngine,
    frame: &BgraFrame,
    started: Instant,
) -> Result<WinOcrOutput> {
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
    Ok(WinOcrOutput { text, lines, ocr_ms: started.elapsed().as_millis() as u64 })
}

pub fn recognize_bgra_frame(frame: &BgraFrame) -> Result<WinOcrOutput> {
    let started = Instant::now();
    let engine = create_ocr_engine()?;

    if let Some(prepared) = preprocess_for_ocr(frame)
        && let Ok(output) = recognize_with_engine(&engine, &prepared, started)
    {
        return Ok(output);
    }

    recognize_with_engine(&engine, frame, started)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dark_frame(width: i32, height: i32) -> BgraFrame {
        let mut bytes = vec![0u8; (width * height * 4) as usize];
        for pixel in bytes.chunks_exact_mut(4) {
            pixel[0] = 20;
            pixel[1] = 25;
            pixel[2] = 30;
            pixel[3] = 255;
        }
        BgraFrame { width, height, bytes }
    }

    #[test]
    fn preprocess_upscales_and_inverts_dark_frames() {
        let frame = dark_frame(100, 50);
        let prepared = preprocess_for_ocr(&frame).unwrap();
        assert_eq!((prepared.width, prepared.height), (200, 100));
        let center = ((50 * prepared.width + 100) * 4) as usize;
        assert!(prepared.bytes[center] > 200);
        assert_eq!(prepared.bytes[center + 3], 255);
    }

    #[test]
    fn preprocess_stays_within_windows_ocr_dimension_limit() {
        let frame = dark_frame(3200, 200);
        let prepared = preprocess_for_ocr(&frame).unwrap();
        assert_eq!(prepared.width, OCR_MAX_DIMENSION);
        assert!(prepared.height <= OCR_MAX_DIMENSION);
    }

    #[test]
    fn preprocess_rejects_invalid_frame() {
        let frame = BgraFrame { width: 100, height: 50, bytes: vec![0; 10] };
        assert!(preprocess_for_ocr(&frame).is_none());
    }
}
