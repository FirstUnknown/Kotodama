use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use ort::session::Session;
use ort::value::Tensor;

use crate::capture::BgraFrame;
use crate::win_ocr::WinOcrOutput;

const DETECTION_MAX_SIDE: f32 = 960.0;
const DETECTION_THRESHOLD: f32 = 0.30;
const BOX_MEAN_THRESHOLD: f32 = 0.50;
const UNCLIP_RATIO: f32 = 1.5;
const REC_HEIGHT: i32 = 48;
const REC_MAX_WIDTH: i32 = 4096;
const MODEL_LOAD_RETRY_BASE: Duration = Duration::from_secs(5);
const MODEL_LOAD_RETRY_MAX: Duration = Duration::from_secs(300);

static ENGINE: OnceLock<Mutex<PaddleState>> = OnceLock::new();

#[derive(Default)]
struct PaddleState {
    engine: Option<PaddleEngine>,
    load_failure: Option<PaddleLoadFailure>,
}

struct PaddleLoadFailure {
    message: String,
    attempts: u32,
    retry_at: Instant,
}

struct PaddleEngine {
    _env: Arc<ort::environment::Environment>,
    det: Session,
    rec: Session,
    chars: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
struct BoxRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl BoxRect {
    fn width(self) -> i32 {
        self.right - self.left
    }
    fn height(self) -> i32 {
        self.bottom - self.top
    }
    fn center_y(self) -> i32 {
        (self.top + self.bottom) / 2
    }
    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

pub fn models_present(resources_dir: &Path) -> bool {
    let dir = resources_dir.join("ocr");
    dir.join("det_ppocrv5_mobile.onnx").is_file()
        && dir.join("rec_en_ppocrv5_mobile.onnx").is_file()
        && dir.join("rec_en_ppocrv5_mobile.json").is_file()
}

fn load_engine(resources_dir: &Path) -> Result<PaddleEngine> {
    let dir = resources_dir.join("ocr");
    let env = kotodama_ort::environment(resources_dir)?;
    let det = Session::builder(&env)?
        .commit_from_file(dir.join("det_ppocrv5_mobile.onnx"))
        .context("Не удалось загрузить PaddleOCR detection-модель")?;
    let rec = Session::builder(&env)?
        .commit_from_file(dir.join("rec_en_ppocrv5_mobile.onnx"))
        .context("Не удалось загрузить PaddleOCR recognition-модель")?;
    let raw = fs::read_to_string(dir.join("rec_en_ppocrv5_mobile.json"))
        .context("Не найден словарь PaddleOCR")?;
    let characters: Vec<String> =
        serde_json::from_str(&raw).context("Не удалось прочитать словарь PaddleOCR")?;
    let mut chars = Vec::with_capacity(characters.len() + 2);
    // PaddleOCR uses class 0 as the CTC blank and appends a dedicated space class.
    chars.push(String::new());
    chars.extend(characters);
    chars.push(" ".to_string());
    Ok(PaddleEngine { _env: env, det, rec, chars })
}

fn model_load_retry_delay(attempt: u32) -> Duration {
    let exponent = attempt.saturating_sub(1).min(16);
    MODEL_LOAD_RETRY_BASE
        .saturating_mul(1u32 << exponent)
        .min(MODEL_LOAD_RETRY_MAX)
}

/// Load the PaddleOCR sessions once, or reuse a cached load failure until its
/// backoff deadline. Without this, a bad/missing model made every OCR poll
/// reload both ONNX sessions.
fn ensure_engine(state: &mut PaddleState, resources_dir: &Path, now: Instant) -> Result<()> {
    if state.engine.is_some() {
        return Ok(());
    }
    if let Some(failure) = state.load_failure.as_ref()
        && now < failure.retry_at
    {
        bail!(
            "PaddleOCR недоступен после {} неудачных попыток загрузки: {} (следующая попытка через {} с)",
            failure.attempts,
            failure.message,
            failure.retry_at.saturating_duration_since(now).as_secs()
        );
    }
    let attempts = state
        .load_failure
        .as_ref()
        .map_or(0, |failure| failure.attempts)
        .saturating_add(1);
    match load_engine(resources_dir) {
        Ok(engine) => {
            state.engine = Some(engine);
            state.load_failure = None;
            Ok(())
        }
        Err(error) => {
            let message = format!("{error:#}");
            let delay = model_load_retry_delay(attempts);
            state.load_failure = Some(PaddleLoadFailure {
                message: message.clone(),
                attempts,
                retry_at: now + delay,
            });
            eprintln!(
                "[kotodama-ocr] Не удалось загрузить PaddleOCR (попытка {attempts}, повтор через {} с): {message}",
                delay.as_secs()
            );
            Err(anyhow!(
                "Ошибка загрузки PaddleOCR (попытка {attempts}, повтор через {} с): {message}",
                delay.as_secs()
            ))
        }
    }
}

pub fn recognize(frame: &BgraFrame, resources_dir: &Path) -> Result<WinOcrOutput> {
    recognize_cancellable(frame, resources_dir, &|| false)
}

/// Like [`recognize`], but checks `cancelled` before locking, before loading
/// and between recognition boxes. A stopped live session therefore releases
/// the shared PaddleOCR mutex much sooner when it is already running.
pub fn recognize_cancellable(
    frame: &BgraFrame,
    resources_dir: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<WinOcrOutput> {
    if cancelled() {
        bail!("PaddleOCR: распознавание отменено");
    }
    let started = Instant::now();
    let cell = ENGINE.get_or_init(|| Mutex::new(PaddleState::default()));
    let mut guard = cell
        .lock()
        .map_err(|_| anyhow!("Не удалось получить доступ к PaddleOCR"))?;
    if cancelled() {
        bail!("PaddleOCR: распознавание отменено");
    }
    ensure_engine(&mut guard, resources_dir, Instant::now())?;
    if cancelled() {
        bail!("PaddleOCR: распознавание отменено");
    }
    let engine = guard
        .engine
        .as_mut()
        .expect("PaddleOCR engine was just loaded");
    let lines = engine.recognize_lines_cancellable(frame, cancelled)?;
    if lines.is_empty() {
        bail!("PaddleOCR не нашёл текст на кадре");
    }
    Ok(WinOcrOutput {
        text: lines.join(" "),
        lines,
        ocr_ms: started.elapsed().as_millis() as u64,
    })
}

impl PaddleEngine {
    fn recognize_lines_cancellable(
        &mut self,
        frame: &BgraFrame,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<String>> {
        if cancelled() {
            bail!("PaddleOCR: распознавание отменено");
        }
        let mut boxes = self.detect(frame)?;
        if cancelled() {
            bail!("PaddleOCR: распознавание отменено");
        }
        boxes.sort_by_key(|b| (b.top, b.left));
        let mut lines = Vec::new();
        for rect in boxes {
            if cancelled() {
                bail!("PaddleOCR: распознавание отменено");
            }
            // A failed box must fail the whole frame: returning partial text
            // here would hide the error and prevent the Windows OCR fallback.
            let text = self
                .recognize_line(frame, rect)
                .with_context(|| format!("PaddleOCR: не удалось распознать строку {rect:?}"))?;
            let text = text.trim();
            if !text.is_empty() {
                lines.push(text.to_string());
            }
        }
        Ok(lines)
    }

    fn detect(&mut self, frame: &BgraFrame) -> Result<Vec<BoxRect>> {
        let (width, height) = (frame.width, frame.height);
        if width < 16 || height < 8 || frame.bytes.len() < (width as usize * height as usize * 4) {
            bail!("Некорректный кадр для OCR");
        }
        let scale = DETECTION_MAX_SIDE / width.max(height) as f32;
        let input_w = (((width as f32 * scale) / 32.0).round() as i32 * 32).max(32);
        let input_h = (((height as f32 * scale) / 32.0).round() as i32 * 32).max(32);
        let input = detection_input(frame, input_w, input_h);
        let tensor = Tensor::<f32>::from_array((
            [1usize, 3, input_h as usize, input_w as usize],
            input,
        ))?;
        let outputs = self.det.run(ort::inputs!["x" => tensor])?;
        let (shape, data) = outputs[0].try_extract_tensor::<f32>()?;
        let dims: Vec<usize> = shape.iter().map(|&d| d as usize).collect();
        if dims.len() != 4 || dims[2] < input_h as usize || dims[3] < input_w as usize {
            bail!("Неожиданная форма выхода PaddleOCR detection: {dims:?}");
        }
        let map_w = dims[3];
        let map_h = dims[2];
        let stride = dims[1];
        // The model has one channel, but respect stride if a model revision changes it.
        let map = &data[..map_w * map_h * stride];
        let components = connected_components(map, map_w, map_h, stride);
        drop(outputs);

        let sx = width as f32 / map_w as f32;
        let sy = height as f32 / map_h as f32;
        let mut rects: Vec<BoxRect> = components
            .into_iter()
            .filter(|c| c.area >= 4 && c.mean >= BOX_MEAN_THRESHOLD)
            .map(|c| BoxRect {
                left: (c.min_x as f32 * sx).floor() as i32,
                top: (c.min_y as f32 * sy).floor() as i32,
                right: ((c.max_x + 1) as f32 * sx).ceil() as i32,
                bottom: ((c.max_y + 1) as f32 * sy).ceil() as i32,
            })
            .filter(|b| b.width() >= 8 && b.height() >= 4)
            .collect();
        rects = merge_same_line(rects);
        rects.retain(|b| b.width() >= 10 && b.height() >= 4);
        rects.sort_by_key(|b| (b.top, b.left));
        Ok(rects)
    }

    fn recognize_line(&mut self, frame: &BgraFrame, rect: BoxRect) -> Result<String> {
        let height = rect.height().max(1);
        let width = rect.width().max(1);
        let area = (width as f32) * (height as f32);
        let perimeter = 2.0 * (width as f32 + height as f32);
        let distance = (area * UNCLIP_RATIO / perimeter.max(1.0)).max(2.0).ceil() as i32;
        let left = (rect.left - distance).max(0);
        let top = (rect.top - distance).max(0);
        let right = (rect.right + distance).min(frame.width);
        let bottom = (rect.bottom + distance).min(frame.height);
        if right - left < 4 || bottom - top < 4 {
            return Ok(String::new());
        }
        let new_w = (((right - left) as f32 * REC_HEIGHT as f32) / (bottom - top) as f32)
            .round() as i32;
        let new_w = new_w.clamp(16, REC_MAX_WIDTH);
        let input = recognition_input(frame, left, top, right, bottom, new_w, REC_HEIGHT);
        let tensor = Tensor::<f32>::from_array((
            [1usize, 3, REC_HEIGHT as usize, new_w as usize],
            input,
        ))?;
        let outputs = self.rec.run(ort::inputs!["x" => tensor])?;
        let (shape, data) = outputs[0].try_extract_tensor::<f32>()?;
        let dims: Vec<usize> = shape.iter().map(|&d| d as usize).collect();
        if dims.len() != 3 || dims[1] == 0 || dims[2] == 0 {
            bail!("Неожиданная форма выхода PaddleOCR recognition: {dims:?}");
        }
        let steps = dims[1];
        let classes = dims[2];
        if !dictionary_matches_classes(self.chars.len(), classes) {
            bail!(
                "Размер словаря PaddleOCR ({}) не совпадает с числом классов recognition-модели ({classes})",
                self.chars.len()
            );
        }
        let probabilities = data.to_vec();
        drop(outputs);
        if probabilities.len() < steps * classes {
            bail!("Короткий выход PaddleOCR recognition");
        }

        let mut text = String::new();
        let mut previous = 0usize;
        for step in 0..steps {
            let row = &probabilities[step * classes..(step + 1) * classes];
            let mut index = 0usize;
            let mut best = f32::NEG_INFINITY;
            for (class_index, &value) in row.iter().enumerate() {
                if value > best {
                    best = value;
                    index = class_index;
                }
            }
            if index != 0 && index != previous {
                if let Some(character) = self.chars.get(index) {
                    text.push_str(character);
                }
            }
            previous = index;
        }
        Ok(text)
    }
}

fn dictionary_matches_classes(dictionary_size: usize, model_classes: usize) -> bool {
    dictionary_size == model_classes
}

struct Component {
    min_x: usize,
    min_y: usize,
    max_x: usize,
    max_y: usize,
    area: usize,
    mean: f32,
}

fn connected_components(
    probabilities: &[f32],
    width: usize,
    height: usize,
    stride: usize,
) -> Vec<Component> {
    let mut visited = vec![false; width * height];
    let mut components = Vec::new();
    let mut queue = VecDeque::new();
    for y in 0..height {
        for x in 0..width {
            let index = y * width + x;
            if visited[index] || probabilities[index * stride] <= DETECTION_THRESHOLD {
                continue;
            }
            visited[index] = true;
            queue.push_back(index);
            let mut min_x = x;
            let mut max_x = x;
            let mut min_y = y;
            let mut max_y = y;
            let mut area = 0usize;
            let mut probability_sum = 0f32;
            while let Some(current) = queue.pop_front() {
                let cx = current % width;
                let cy = current / width;
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);
                area += 1;
                probability_sum += probabilities[current * stride];
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = cx as i32 + dx;
                        let ny = cy as i32 + dy;
                        if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 {
                            continue;
                        }
                        let neighbor = ny as usize * width + nx as usize;
                        if !visited[neighbor]
                            && probabilities[neighbor * stride] > DETECTION_THRESHOLD
                        {
                            visited[neighbor] = true;
                            queue.push_back(neighbor);
                        }
                    }
                }
            }
            components.push(Component {
                min_x,
                min_y,
                max_x,
                max_y,
                area,
                mean: probability_sum / area as f32,
            });
        }
    }
    components
}

fn same_text_line(a: BoxRect, b: BoxRect) -> bool {
    let min_height = a.height().min(b.height());
    let max_height = a.height().max(b.height());
    if min_height <= 0 {
        return false;
    }
    let overlap = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0);
    if (overlap as f32) < min_height as f32 * 0.40 {
        return false;
    }
    if (a.center_y() - b.center_y()).abs() as f32 > max_height as f32 * 0.70 {
        return false;
    }
    let gap = if a.right < b.left {
        b.left - a.right
    } else if b.right < a.left {
        a.left - b.right
    } else {
        0
    };
    gap as f32 <= max_height as f32 * 1.8
}

fn merge_same_line(mut boxes: Vec<BoxRect>) -> Vec<BoxRect> {
    loop {
        let mut merged = false;
        'outer: for i in 0..boxes.len() {
            for j in (i + 1)..boxes.len() {
                if same_text_line(boxes[i], boxes[j]) {
                    boxes[i] = boxes[i].union(boxes[j]);
                    boxes.remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            break;
        }
    }
    boxes
}

fn sample_bgr(frame: &BgraFrame, x: i32, y: i32) -> [f32; 3] {
    let x = x.clamp(0, frame.width - 1) as usize;
    let y = y.clamp(0, frame.height - 1) as usize;
    let index = (y * frame.width as usize + x) * 4;
    [
        frame.bytes[index] as f32,
        frame.bytes[index + 1] as f32,
        frame.bytes[index + 2] as f32,
    ]
}

fn bilinear_bgr(frame: &BgraFrame, sx: f32, sy: f32) -> [f32; 3] {
    let x0 = sx.floor() as i32;
    let y0 = sy.floor() as i32;
    let fx = sx - x0 as f32;
    let fy = sy - y0 as f32;
    let a = sample_bgr(frame, x0, y0);
    let b = sample_bgr(frame, x0 + 1, y0);
    let c = sample_bgr(frame, x0, y0 + 1);
    let d = sample_bgr(frame, x0 + 1, y0 + 1);
    [
        (a[0] * (1.0 - fx) + b[0] * fx) * (1.0 - fy) + (c[0] * (1.0 - fx) + d[0] * fx) * fy,
        (a[1] * (1.0 - fx) + b[1] * fx) * (1.0 - fy) + (c[1] * (1.0 - fx) + d[1] * fx) * fy,
        (a[2] * (1.0 - fx) + b[2] * fx) * (1.0 - fy) + (c[2] * (1.0 - fx) + d[2] * fx) * fy,
    ]
}

fn detection_input(frame: &BgraFrame, width: i32, height: i32) -> Vec<f32> {
    let mut input = vec![0f32; 3 * width as usize * height as usize];
    let plane = width as usize * height as usize;
    let x_scale = frame.width as f32 / width as f32;
    let y_scale = frame.height as f32 / height as f32;
    let mean = [0.485f32, 0.456, 0.406];
    let std = [0.229f32, 0.224, 0.225];
    for y in 0..height {
        for x in 0..width {
            let rgb = bilinear_bgr(frame, (x as f32 + 0.5) * x_scale - 0.5, (y as f32 + 0.5) * y_scale - 0.5);
            let index = y as usize * width as usize + x as usize;
            // PaddleOCR is trained on RGB channels for these models.
            input[index] = (rgb[2] / 255.0 - mean[0]) / std[0];
            input[plane + index] = (rgb[1] / 255.0 - mean[1]) / std[1];
            input[2 * plane + index] = (rgb[0] / 255.0 - mean[2]) / std[2];
        }
    }
    input
}

fn recognition_input(
    frame: &BgraFrame,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    width: i32,
    height: i32,
) -> Vec<f32> {
    let mut input = vec![0f32; 3 * width as usize * height as usize];
    let plane = width as usize * height as usize;
    let x_scale = (right - left) as f32 / width as f32;
    let y_scale = (bottom - top) as f32 / height as f32;
    let mean = [0.485f32, 0.456, 0.406];
    let std = [0.229f32, 0.224, 0.225];
    for y in 0..height {
        for x in 0..width {
            let sx = left as f32 + (x as f32 + 0.5) * x_scale - 0.5;
            let sy = top as f32 + (y as f32 + 0.5) * y_scale - 0.5;
            let rgb = bilinear_bgr(frame, sx, sy);
            let index = y as usize * width as usize + x as usize;
            input[index] = (rgb[2] / 255.0 - mean[0]) / std[0];
            input[plane + index] = (rgb[1] / 255.0 - mean[1]) / std[1];
            input[2 * plane + index] = (rgb[0] / 255.0 - mean[2]) / std[2];
        }
    }
    input
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_words_from_one_text_line() {
        let first = BoxRect { left: 10, top: 100, right: 150, bottom: 122 };
        let second = BoxRect { left: 170, top: 102, right: 310, bottom: 124 };
        assert!(same_text_line(first, second));
        let merged = merge_same_line(vec![first, second]);
        assert_eq!(merged.len(), 1);
        assert_eq!((merged[0].left, merged[0].top, merged[0].right, merged[0].bottom), (10, 100, 310, 124));
    }

    #[test]
    fn keeps_separate_text_lines_separate() {
        let first = BoxRect { left: 10, top: 100, right: 150, bottom: 122 };
        let second = BoxRect { left: 10, top: 150, right: 150, bottom: 172 };
        assert!(!same_text_line(first, second));
        let merged = merge_same_line(vec![first, second]);
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn model_load_retry_delay_is_exponential_and_capped() {
        assert_eq!(model_load_retry_delay(1), Duration::from_secs(5));
        assert_eq!(model_load_retry_delay(2), Duration::from_secs(10));
        assert_eq!(model_load_retry_delay(3), Duration::from_secs(20));
        assert_eq!(model_load_retry_delay(4), Duration::from_secs(40));
        assert_eq!(model_load_retry_delay(5), Duration::from_secs(80));
        assert_eq!(model_load_retry_delay(6), Duration::from_secs(160));
        assert_eq!(model_load_retry_delay(7), Duration::from_secs(300));
        assert_eq!(model_load_retry_delay(100), Duration::from_secs(300));
    }

    #[test]
    fn dictionary_size_must_match_recognition_class_count() {
        assert!(dictionary_matches_classes(438, 438));
        assert!(!dictionary_matches_classes(438, 437));
        assert!(!dictionary_matches_classes(438, 439));
        assert!(!dictionary_matches_classes(0, 1));
    }

    #[test]
    fn failed_model_load_is_cached_until_backoff_expires() {
        let missing = std::env::temp_dir().join("kotodama-ocr-missing-models-backoff-test");
        let mut state = PaddleState::default();
        let first = Instant::now();

        assert!(ensure_engine(&mut state, &missing, first).is_err());
        assert!(state.engine.is_none());
        let failure = state.load_failure.as_ref().expect("load failure recorded");
        assert_eq!(failure.attempts, 1);
        assert_eq!(failure.retry_at, first + Duration::from_secs(5));

        // While the delay has not elapsed, no second load is attempted.
        assert!(ensure_engine(&mut state, &missing, first + Duration::from_millis(100)).is_err());
        let failure = state.load_failure.as_ref().expect("load failure cached");
        assert_eq!(failure.attempts, 1);
        assert_eq!(failure.retry_at, first + Duration::from_secs(5));

        // At the deadline the load is retried and the failure count grows.
        let second_attempt = first + Duration::from_secs(5) + Duration::from_millis(1);
        assert!(ensure_engine(&mut state, &missing, second_attempt).is_err());
        let failure = state.load_failure.as_ref().expect("second failure recorded");
        assert_eq!(failure.attempts, 2);
        assert_eq!(failure.retry_at, second_attempt + Duration::from_secs(10));
        assert!(state.engine.is_none());
    }

    #[test]
    fn already_cancelled_recognition_returns_before_touching_the_engine() {
        let frame = BgraFrame {
            width: 0,
            height: 0,
            bytes: Vec::new(),
        };
        let result = recognize_cancellable(
            &frame,
            Path::new("kotodama-ocr-cancelled-test-missing-resources"),
            &|| true,
        );
        let error = result.expect_err("cancelled recognition must not run");
        assert!(format!("{error:#}").contains("отменено"));
    }
}
