pub mod capture;
pub mod overlay;
pub mod paddle_ocr;
pub mod win_ocr;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::capture::{capture_window_bgra, frame_diff_ratio, get_foreground_window_info};
use crate::overlay::{
    cancel_region_picker, spawn_region_picker, Hotkey, OverlayVisualState, Win32OverlayHandle,
};
use crate::win_ocr::{check_english_ocr_available, recognize_bgra_frame};

const OCR_IDLE_DIFF: f64 = 0.015;
const OCR_WATCH_DIFF: f64 = 0.0015;
const OCR_TEXT_SETTLE: Duration = Duration::from_millis(550);
const OCR_WATCH_AFTER_TRANSLATION: Duration = Duration::from_secs(4);
const LIVE_RECENT_LIMIT: usize = 12;
const TRANSLATE_RETRY_BASE: Duration = Duration::from_secs(2);
const TRANSLATE_RETRY_MAX: Duration = Duration::from_secs(30);
const OCR_RETRY_BASE: Duration = Duration::from_secs(1);
const OCR_RETRY_MAX: Duration = Duration::from_secs(30);

fn frame_change_requires_ocr(diff: f64, watching: bool, forced: bool, confirm: bool) -> bool {
    forced
        || confirm
        || diff >= if watching { OCR_WATCH_DIFF } else { OCR_IDLE_DIFF }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OcrTextDecision {
    Ignore,
    Wait,
    Translate,
}

fn decide_ocr_text(
    last_translated: &str,
    pending: Option<&str>,
    ocr_text: &str,
    stable_for: Duration,
    forced: bool,
) -> OcrTextDecision {
    if ocr_text.is_empty() || (!forced && ocr_text == last_translated) {
        return OcrTextDecision::Ignore;
    }
    if forced {
        return OcrTextDecision::Translate;
    }
    if pending != Some(ocr_text) || stable_for < OCR_TEXT_SETTLE {
        return OcrTextDecision::Wait;
    }
    OcrTextDecision::Translate
}

/// A translation is only useful for the text that is still on screen. If OCR
/// moved on while the LLM was busy, dropping the old result is cheaper than
/// showing a translation for dialogue that has already vanished.
fn translation_result_is_stale(latest_observed: &str, source: &str) -> bool {
    latest_observed != source
}

struct InFlightTranslation {
    seq: u64,
}

struct TranslationDone {
    seq: u64,
    text: String,
    result: Result<String, String>,
    tr_start: Instant,
    frame_start: Instant,
    ocr_ms: u64,
    rect: (i32, i32, i32, i32),
    region: Option<[f64; 4]>,
    candidate_bytes: Vec<u8>,
}

/// Exponential delay after a failed translation. Attempt 1 waits `BASE`,
/// every further attempt doubles it, and the delay is capped at `MAX`.
fn translate_retry_delay(attempt: u32) -> Duration {
    let exponent = attempt.saturating_sub(1).min(16);
    TRANSLATE_RETRY_BASE
        .saturating_mul(1u32 << exponent)
        .min(TRANSLATE_RETRY_MAX)
}

/// The text whose translation failed together with its retry deadline.
#[derive(Debug, Clone)]
struct TranslateFailure {
    text: String,
    attempts: u32,
    retry_at: Instant,
}

impl TranslateFailure {
    fn new(text: &str, now: Instant) -> Self {
        Self {
            text: text.to_string(),
            attempts: 1,
            retry_at: now + translate_retry_delay(1),
        }
    }

    /// Record another failed attempt. A different text starts a fresh backoff.
    fn next_after(&self, text: &str, now: Instant) -> Self {
        let attempts = if self.text == text {
            self.attempts.saturating_add(1)
        } else {
            1
        };
        Self {
            text: text.to_string(),
            attempts,
            retry_at: now + translate_retry_delay(attempts),
        }
    }

    /// Do not let a pending translation retry become due before a newer OCR
    /// backoff deadline. Attempts and the failed text are preserved.
    fn defer_until(&mut self, retry_at: Instant) {
        if retry_at > self.retry_at {
            self.retry_at = retry_at;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TranslateAttemptDecision {
    /// No failure for this text: translate immediately.
    Fresh,
    /// The backoff for this text has elapsed: retry now.
    RetryDue,
    /// This text is quarantined until its retry deadline.
    Backoff,
}

fn decide_translate_attempt(
    failure: Option<&TranslateFailure>,
    ocr_text: &str,
    now: Instant,
) -> TranslateAttemptDecision {
    match failure {
        Some(failure) if failure.text == ocr_text => {
            if now >= failure.retry_at {
                TranslateAttemptDecision::RetryDue
            } else {
                TranslateAttemptDecision::Backoff
            }
        }
        _ => TranslateAttemptDecision::Fresh,
    }
}

/// Exponential delay after a failed OCR call.
fn ocr_retry_delay(attempt: u32) -> Duration {
    let exponent = attempt.saturating_sub(1).min(16);
    OCR_RETRY_BASE
        .saturating_mul(1u32 << exponent)
        .min(OCR_RETRY_MAX)
}

/// OCR failures get their own deadline so an unchanged frame is retried, and
/// so a due translation retry cannot turn into an OCR call on every poll.
#[derive(Debug, Clone)]
struct OcrFailure {
    attempts: u32,
    retry_at: Instant,
}

impl OcrFailure {
    fn new(now: Instant) -> Self {
        Self {
            attempts: 1,
            retry_at: now + ocr_retry_delay(1),
        }
    }

    fn next_after(&self, now: Instant) -> Self {
        let attempts = self.attempts.saturating_add(1);
        Self {
            attempts,
            retry_at: now + ocr_retry_delay(attempts),
        }
    }
}

/// Whether the failure state should force an OCR attempt even on an unchanged
/// frame. While an OCR backoff is active it owns the schedule: a due
/// translation failure must wait for the OCR deadline instead of bypassing it.
fn ocr_failure_forces_retry(
    ocr_failure: Option<&OcrFailure>,
    translate_due: bool,
    now: Instant,
) -> bool {
    match ocr_failure {
        Some(failure) => now >= failure.retry_at,
        None => translate_due,
    }
}

/// Record an OCR error and move any pending translation retry to at least the
/// new OCR deadline. This keeps the old translation failure from staying due
/// forever while still preserving its attempt count/text.
fn record_ocr_failure(
    previous_ocr: Option<&OcrFailure>,
    translate_failure: &mut Option<TranslateFailure>,
    now: Instant,
) -> OcrFailure {
    let failure = match previous_ocr {
        Some(previous) => previous.next_after(now),
        None => OcrFailure::new(now),
    };
    if let Some(translate) = translate_failure.as_mut() {
        translate.defer_until(failure.retry_at);
    }
    failure
}

fn seed_recent_history(history: &[LivePhrase]) -> VecDeque<LivePhrase> {
    history.iter().take(LIVE_RECENT_LIMIT).cloned().collect()
}

fn push_recent_history(recent_q: &mut VecDeque<LivePhrase>, phrase: LivePhrase) {
    recent_q.push_front(phrase);
    recent_q.truncate(LIVE_RECENT_LIMIT);
}

fn generation_matches(generation: &AtomicU64, expected: u64) -> bool {
    generation.load(Ordering::SeqCst) == expected
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrStatus {
    pub running: bool,
    pub ocr_ready: bool,
    pub models_present: bool,
}

pub fn check_ocr_assets(resources_dir: &Path) -> OcrStatus {
    let models_present = paddle_ocr::models_present(resources_dir);
    OcrStatus {
        running: false,
        ocr_ready: models_present || check_english_ocr_available(),
        models_present,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LivePhrase {
    pub src: String,
    pub tr: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LiveGameInfo {
    pub title: String,
    pub exe: String,
    pub reason: String,
    pub region: Option<[f64; 4]>,
    #[serde(default)]
    pub rect: [i32; 4],
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LiveSpeedStats {
    pub ocr_ms: u64,
    pub translate_ms: u64,
    pub shown_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveRuntimeSnapshot {
    pub windows: bool,
    pub running: bool,
    pub paused: bool,
    pub count: usize,
    pub capture: String,
    pub capture_excluded: bool,
    pub verify_ru: bool,
    pub game: Option<LiveGameInfo>,
    pub last_game: Option<LiveGameInfo>,
    pub busy_hotkeys: Vec<String>,
    pub speed: LiveSpeedStats,
    pub recent: Vec<LivePhrase>,
    pub ocr_ok: bool,
    pub ocr_name: String,
    pub ocr_code: Option<String>,
    /// Last OCR/translation failure. The bridge must forward this field to make
    /// it visible in the UI; it is intentionally separate from `ocr_code`,
    /// which describes OCR engine availability.
    #[serde(default)]
    pub last_error: Option<String>,
}

impl Default for LiveRuntimeSnapshot {
    fn default() -> Self {
        let ocr_ok = check_english_ocr_available();
        Self {
            windows: cfg!(target_os = "windows"),
            running: false,
            paused: false,
            count: 0,
            capture: "window".into(),
            capture_excluded: true,
            verify_ru: false,
            game: None,
            last_game: None,
            busy_hotkeys: Vec::new(),
            speed: LiveSpeedStats::default(),
            recent: Vec::new(),
            ocr_ok,
            ocr_name: "windows_ocr".into(),
            ocr_code: if ocr_ok { None } else { Some("no_language".into()) },
            last_error: None,
        }
    }
}

pub type LiveTranslateFn = Arc<dyn Fn(&str) -> Result<String, String> + Send + Sync>;

fn begin_region_pick(
    snapshot: Arc<Mutex<LiveRuntimeSnapshot>>,
    regions_by_exe: Arc<Mutex<HashMap<String, [f64; 4]>>>,
    region_picking: Arc<AtomicBool>,
) -> Result<(), String> {
    let (rect, exe) = snapshot
        .lock()
        .ok()
        .and_then(|s| s.game.as_ref().map(|g| (g.rect, g.exe.clone())))
        .ok_or_else(|| "Окно игры не найдено".to_string())?;
    if region_picking.swap(true, Ordering::SeqCst) {
        return Err("Выделение области уже открыто".into());
    }
    let snap_cb = snapshot.clone();
    let regions_cb = regions_by_exe.clone();
    let picking_cb = region_picking.clone();
    let result = spawn_region_picker(
        rect,
        Arc::new(move |region| {
            picking_cb.store(false, Ordering::SeqCst);
            let Some(region) = region else { return };
            if let Ok(mut map) = regions_cb.lock() {
                map.insert(exe.clone(), region);
            }
            if let Ok(mut st) = snap_cb.lock()
                && let Some(game) = st.game.as_mut()
                && game.exe.eq_ignore_ascii_case(&exe)
            {
                game.region = Some(region);
            }
        }),
    );
    if result.is_err() {
        region_picking.store(false, Ordering::SeqCst);
    }
    result
}

pub struct LiveOverlayController {
    pub snapshot: Arc<Mutex<LiveRuntimeSnapshot>>,
    pub visual: Arc<Mutex<OverlayVisualState>>,
    stop_flag: Mutex<Arc<AtomicBool>>,
    force_now_flag: Arc<AtomicBool>,
    overlay_handle: Mutex<Option<Win32OverlayHandle>>,
    panel_ready: AtomicBool,
    panel_collapsed: AtomicBool,
    regions_by_exe: Arc<Mutex<HashMap<String, [f64; 4]>>>,
    region_picking: Arc<AtomicBool>,
    /// Monotonic session generation. `stop()` and `start()` bump it so an
    /// in-flight OCR task can never commit into a newer session.
    generation: Arc<AtomicU64>,
    /// Handle of the current OCR task, aborted by `stop()`.
    task_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Default for LiveOverlayController {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveOverlayController {
    pub fn new() -> Self {
        Self {
            snapshot: Arc::new(Mutex::new(LiveRuntimeSnapshot::default())),
            visual: Arc::new(Mutex::new(OverlayVisualState::default())),
            stop_flag: Mutex::new(Arc::new(AtomicBool::new(true))),
            force_now_flag: Arc::new(AtomicBool::new(false)),
            overlay_handle: Mutex::new(None),
            panel_ready: AtomicBool::new(false),
            panel_collapsed: AtomicBool::new(false),
            regions_by_exe: Arc::new(Mutex::new(HashMap::new())),
            region_picking: Arc::new(AtomicBool::new(false)),
            generation: Arc::new(AtomicU64::new(0)),
            task_handle: Mutex::new(None),
        }
    }

    pub fn update_visual_prefs(&self, opacity: f64, font_scale: f64) {
        if let Ok(mut vis) = self.visual.lock() {
            vis.opacity = opacity;
            vis.font_scale = font_scale;
        }
        if let Ok(guard) = self.overlay_handle.lock()
            && let Some(ref h) = *guard
        {
            h.notify_update();
        }
    }

    pub fn panel_ready(&self) -> bool {
        self.panel_ready.load(Ordering::SeqCst)
    }

    pub fn set_panel_ready(&self) {
        self.panel_ready.store(true, Ordering::SeqCst);
    }

    pub fn panel_collapsed(&self) -> bool {
        self.panel_collapsed.load(Ordering::SeqCst)
    }

    pub fn set_panel_collapsed(&self, collapsed: bool) {
        self.panel_collapsed.store(collapsed, Ordering::SeqCst);
    }

    pub fn begin_region_pick(&self) -> Result<(), String> {
        begin_region_pick(
            self.snapshot.clone(),
            self.regions_by_exe.clone(),
            self.region_picking.clone(),
        )
    }

    pub fn start(
        &self,
        interval_sec: f64,
        opacity: f64,
        font_scale: f64,
        translator: LiveTranslateFn,
        hotkeys: [Hotkey; 3],
        resources_dir: PathBuf,
    ) {
        self.stop();
        let use_paddle = paddle_ocr::models_present(&resources_dir);
        let stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut guard) = self.stop_flag.lock() {
            *guard = stop.clone();
        }

        {
            let mut vis = self.visual.lock().expect("visual lock");
            vis.opacity = opacity;
            vis.font_scale = font_scale;
            vis.visible = false;
            vis.text.clear();
            vis.region = None;
        }

        let snap_ref = self.snapshot.clone();
        let vis_ref = self.visual.clone();
        let force_now_hk = self.force_now_flag.clone();
        let region_snap_hk = self.snapshot.clone();
        let region_map_hk = self.regions_by_exe.clone();
        let region_picking_hk = self.region_picking.clone();
        let hwnd_cell = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hwnd_cb = hwnd_cell.clone();
        let handle = Win32OverlayHandle::spawn(
            self.visual.clone(),
            Arc::new(move |hk_id| match hk_id {
                1 => {
                    if let Ok(mut st) = snap_ref.lock() {
                        st.paused = !st.paused;
                        if let Ok(mut vis) = vis_ref.lock() {
                            vis.visible = !st.paused && !vis.text.is_empty();
                        }
                    }
                    let raw = hwnd_cb.load(Ordering::SeqCst);
                    if raw != 0 {
                        unsafe {
                            let hwnd = windows::Win32::Foundation::HWND(raw as *mut _);
                            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                                hwnd,
                                windows::Win32::UI::WindowsAndMessaging::WM_APP + 1,
                                windows::Win32::Foundation::WPARAM(0),
                                windows::Win32::Foundation::LPARAM(0),
                            );
                        }
                    }
                }
                2 => {
                    force_now_hk.store(true, Ordering::SeqCst);
                }
                3 => {
                    let _ = begin_region_pick(
                        region_snap_hk.clone(),
                        region_map_hk.clone(),
                        region_picking_hk.clone(),
                    );
                }
                _ => {}
            }),
            hotkeys,
        );
        hwnd_cell.store(handle.hwnd_raw, Ordering::SeqCst);

        {
            let mut st = self.snapshot.lock().expect("snap lock");
            st.running = true;
            st.paused = false;
            st.capture_excluded = handle.capture_excluded;
            st.busy_hotkeys = handle.busy_hotkeys.clone();
            st.ocr_name = if use_paddle { "paddle".into() } else { "windows_ocr".into() };
            st.ocr_ok = use_paddle || check_english_ocr_available();
            st.ocr_code = if st.ocr_ok { None } else { Some("no_language".into()) };
            st.last_error = None;
        }

        let self_hwnd = handle.hwnd_raw;
        *self.overlay_handle.lock().expect("overlay handle lock") = Some(handle);

        let force_now = self.force_now_flag.clone();
        let snapshot = self.snapshot.clone();
        let visual = self.visual.clone();
        let regions_by_exe = self.regions_by_exe.clone();
        let region_picking = self.region_picking.clone();
        let resources_dir = resources_dir.clone();
        let poll_ms = (interval_sec.clamp(0.25, 3.0) * 1000.0) as u64;
        let generation = self.generation.clone();
        let task_generation = generation.fetch_add(1, Ordering::SeqCst) + 1;

        let task = tokio::spawn(async move {
            let mut prev_bytes: Vec<u8> = Vec::new();
            let mut last_ocr_text = String::new();
            let mut pending_text: Option<String> = None;
            let mut pending_since = Instant::now();
            let mut watch_until: Option<Instant> = None;
            let mut translate_failure: Option<TranslateFailure> = None;
            let mut ocr_failure: Option<OcrFailure> = None;
            let mut latest_observed_text = String::new();
            let (translation_tx, mut translation_rx) =
                tokio::sync::mpsc::unbounded_channel::<TranslationDone>();
            let mut in_flight: Option<InFlightTranslation> = None;
            let mut next_translation_seq: u64 = 0;
            // The saved history is loaded by the app before `start()`. Seed the
            // queue from it so the first new phrase extends it instead of
            // replacing `snapshot.recent` with a one-item list.
            let seeded_history = snapshot
                .lock()
                .map(|s| s.recent.clone())
                .unwrap_or_default();
            let mut recent_q = seed_recent_history(&seeded_history);
            recent_q.reserve(16usize.saturating_sub(recent_q.len()));

            'live: while !stop.load(Ordering::SeqCst)
                && generation_matches(&generation, task_generation)
            {
                tokio::time::sleep(Duration::from_millis(poll_ms)).await;
                if stop.load(Ordering::SeqCst)
                    || !generation_matches(&generation, task_generation)
                {
                    break;
                }
                while let Ok(done) = translation_rx.try_recv() {
                    if in_flight.as_ref().is_none_or(|active| active.seq != done.seq) {
                        continue;
                    }
                    in_flight = None;
                    if translation_result_is_stale(&latest_observed_text, &done.text) {
                        if !latest_observed_text.is_empty() {
                            pending_text = Some(latest_observed_text.clone());
                            pending_since = Instant::now();
                        }
                        continue;
                    }
                    match done.result {
                        Ok(tr) if !tr.trim().is_empty() => {
                            prev_bytes = done.candidate_bytes;
                            last_ocr_text = done.text.clone();
                            pending_text = None;
                            translate_failure = None;
                            watch_until = Some(Instant::now() + OCR_WATCH_AFTER_TRANSLATION);
                            let tr_ms = done.tr_start.elapsed().as_millis() as u64;
                            let shown_ms = done.frame_start.elapsed().as_millis() as u64;
                            let Ok(mut state) = snapshot.lock() else {
                                break 'live;
                            };
                            if !generation_matches(&generation, task_generation) {
                                break 'live;
                            }
                            push_recent_history(
                                &mut recent_q,
                                LivePhrase {
                                    src: done.text.clone(),
                                    tr: tr.clone(),
                                },
                            );
                            if let Ok(mut vis) = visual.lock() {
                                vis.text = tr;
                                vis.visible = true;
                                vis.target_rect = done.rect;
                                vis.region = done.region;
                            }
                            if self_hwnd != 0 {
                                unsafe {
                                    let hwnd = windows::Win32::Foundation::HWND(self_hwnd as *mut _);
                                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                                        hwnd,
                                        windows::Win32::UI::WindowsAndMessaging::WM_APP + 1,
                                        windows::Win32::Foundation::WPARAM(0),
                                        windows::Win32::Foundation::LPARAM(0),
                                    );
                                }
                            }
                            state.count += 1;
                            state.speed = LiveSpeedStats {
                                ocr_ms: done.ocr_ms,
                                translate_ms: tr_ms,
                                shown_ms,
                            };
                            state.recent = recent_q.iter().cloned().collect();
                            state.last_error = None;
                        }
                        other => {
                            let error = match other {
                                Ok(_) => "переводчик вернул пустой перевод".to_string(),
                                Err(error) => error,
                            };
                            let failed_at = Instant::now();
                            translate_failure = Some(match translate_failure.take() {
                                Some(previous) => previous.next_after(&done.text, failed_at),
                                None => TranslateFailure::new(&done.text, failed_at),
                            });
                            pending_text = None;
                            watch_until = None;
                            prev_bytes = done.candidate_bytes;
                            let (attempts, retry_seconds) = {
                                let failure = translate_failure
                                    .as_ref()
                                    .expect("translation failure was just recorded");
                                (
                                    failure.attempts,
                                    failure.retry_at.saturating_duration_since(failed_at).as_secs(),
                                )
                            };
                            let changed = {
                                let Ok(mut state) = snapshot.lock() else {
                                    break 'live;
                                };
                                if !generation_matches(&generation, task_generation) {
                                    break 'live;
                                }
                                let message = format!("Перевод: {error}");
                                let changed = state.last_error.as_deref() != Some(message.as_str());
                                state.last_error = Some(message);
                                changed
                            };
                            if changed {
                                eprintln!(
                                    "[kotodama-ocr] Ошибка перевода (попытка {attempts}, повтор через {retry_seconds} с): {error}"
                                );
                            }
                        }
                    }
                }
                if region_picking.load(Ordering::SeqCst) {
                    continue;
                }

                let paused = snapshot.lock().map(|s| s.paused).unwrap_or(false);
                if paused {
                    continue;
                }

                let Some(fg) = get_foreground_window_info() else {
                    continue;
                };
                if fg.title.contains("Kotodama")
                    || fg.exe_name.eq_ignore_ascii_case("kotodama-app.exe")
                    || fg.exe_name.eq_ignore_ascii_case("kotodama.exe")
                {
                    let current = snapshot
                        .lock()
                        .map(|mut s| {
                            if !generation_matches(&generation, task_generation) {
                                return false;
                            }
                            s.game = None;
                            true
                        })
                        .unwrap_or(false);
                    if !current {
                        break;
                    }
                    continue;
                }

                let region = snapshot
                    .lock()
                    .ok()
                    .and_then(|s| s.game.as_ref().and_then(|g| g.region))
                    .or_else(|| {
                        regions_by_exe
                            .lock()
                            .ok()
                            .and_then(|map| map.get(&fg.exe_name).copied())
                    });

                let current = snapshot
                    .lock()
                    .map(|mut s| {
                        if !generation_matches(&generation, task_generation) {
                            return false;
                        }
                        let info = LiveGameInfo {
                            title: fg.title.clone(),
                            exe: fg.exe_name.clone(),
                            reason: "окно на переднем плане".into(),
                            region,
                            rect: [fg.rect.0, fg.rect.1, fg.rect.2, fg.rect.3],
                        };
                        s.game = Some(info.clone());
                        s.last_game = Some(info);
                        true
                    })
                    .unwrap_or(false);
                if !current {
                    break;
                }

                // Keep the generation check under the snapshot lock (same lock
                // order as the commit path) so `stop()` cannot interleave
                // between the check and the visual update.
                let geometry_changed = if let Ok(_state) = snapshot.lock() {
                    if !generation_matches(&generation, task_generation) {
                        break;
                    }
                    if let Ok(mut vis) = visual.lock() {
                        let changed = vis.target_rect != fg.rect || vis.region != region;
                        if changed {
                            vis.target_rect = fg.rect;
                            vis.region = region;
                        }
                        changed
                    } else {
                        false
                    }
                } else {
                    false
                };
                if geometry_changed && self_hwnd != 0 {
                    unsafe {
                        let hwnd = windows::Win32::Foundation::HWND(self_hwnd as *mut _);
                        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                            hwnd,
                            windows::Win32::UI::WindowsAndMessaging::WM_APP + 1,
                            windows::Win32::Foundation::WPARAM(0),
                            windows::Win32::Foundation::LPARAM(0),
                        );
                    }
                }

                let hwnd_val = fg.hwnd;
                let cap_res = tokio::task::spawn_blocking(move || {
                    capture_window_bgra(hwnd_val, region)
                })
                .await
                .ok();
                let Some(Ok(frame)) = cap_res else {
                    continue;
                };
                if stop.load(Ordering::SeqCst)
                    || !generation_matches(&generation, task_generation)
                {
                    break;
                }

                let forced = force_now.swap(false, Ordering::SeqCst);
                let now = Instant::now();
                let watching = pending_text.is_some()
                    || watch_until.is_some_and(|until| now < until);
                let pending_ready = pending_text.is_some()
                    && now.duration_since(pending_since) >= OCR_TEXT_SETTLE;
                let retry_due = translate_failure
                    .as_ref()
                    .is_some_and(|failure| now >= failure.retry_at);
                let failure_forces_ocr =
                    ocr_failure_forces_retry(ocr_failure.as_ref(), retry_due, now);
                let diff = frame_diff_ratio(&prev_bytes, &frame.bytes);
                if !frame_change_requires_ocr(
                    diff,
                    watching,
                    forced || failure_forces_ocr,
                    pending_ready,
                ) {
                    continue;
                }
                let candidate_bytes = frame.bytes.clone();

                let frame_start = Instant::now();
                let ocr_res = {
                    let resources_dir = resources_dir.clone();
                    let cancel_stop = stop.clone();
                    let cancel_generation = generation.clone();
                    tokio::task::spawn_blocking(move || {
                        let cancelled = || {
                            cancel_stop.load(Ordering::SeqCst)
                                || !generation_matches(&cancel_generation, task_generation)
                        };
                        if cancelled() {
                            return Err(anyhow::anyhow!("OCR отменён"));
                        }
                        if use_paddle {
                            match paddle_ocr::recognize_cancellable(
                                &frame,
                                &resources_dir,
                                &cancelled,
                            ) {
                                Ok(output) => Ok(output),
                                Err(paddle_error) => {
                                    if cancelled() {
                                        return Err(anyhow::anyhow!("OCR отменён"));
                                    }
                                    recognize_bgra_frame(&frame).map_err(|win_error| {
                                        anyhow::anyhow!(
                                            "PaddleOCR: {paddle_error:#}; Windows OCR: {win_error:#}"
                                        )
                                    })
                                }
                            }
                        } else {
                            recognize_bgra_frame(&frame)
                        }
                    })
                    .await
                    .ok()
                };
                let Some(ocr_res) = ocr_res else {
                    continue;
                };
                if stop.load(Ordering::SeqCst)
                    || !generation_matches(&generation, task_generation)
                {
                    break;
                }
                let ocr_out = match ocr_res {
                    Ok(output) => output,
                    Err(error) => {
                        let message = format!("OCR: {error:#}");
                        let failed_at = Instant::now();
                        let failure = record_ocr_failure(
                            ocr_failure.as_ref(),
                            &mut translate_failure,
                            failed_at,
                        );
                        let attempts = failure.attempts;
                        let retry_seconds = failure
                            .retry_at
                            .saturating_duration_since(failed_at)
                            .as_secs();
                        ocr_failure = Some(failure);
                        let changed = {
                            let Ok(mut state) = snapshot.lock() else {
                                break;
                            };
                            if !generation_matches(&generation, task_generation) {
                                break;
                            }
                            let changed = state.last_error.as_deref() != Some(message.as_str());
                            state.last_error = Some(message.clone());
                            changed
                        };
                        if changed {
                            eprintln!(
                                "[kotodama-ocr] {message} (попытка {attempts}, повтор через {retry_seconds} с)"
                            );
                        }
                        pending_text = None;
                        watch_until = None;
                        prev_bytes = candidate_bytes;
                        continue;
                    }
                };
                // A successful OCR call ends any OCR failure backoff.
                ocr_failure = None;

                let ocr_text = ocr_out.text.trim().to_string();
                latest_observed_text = ocr_text.clone();
                let decision_now = Instant::now();
                let retry_due_for_text = translate_failure.as_ref().is_some_and(|failure| {
                    failure.text == ocr_text && decision_now >= failure.retry_at
                });
                let stable_elapsed = now.duration_since(pending_since);
                match decide_ocr_text(
                    &last_ocr_text,
                    pending_text.as_deref(),
                    &ocr_text,
                    stable_elapsed,
                    // A due retry of already-translated text must not be
                    // dropped by the equality check in `decide_ocr_text`.
                    forced || retry_due_for_text,
                ) {
                    OcrTextDecision::Ignore => {
                        pending_text = None;
                        // The quarantined text is no longer on screen (or
                        // there is no text). Clearing the failure also clears
                        // the due flag, so an empty frame cannot force an OCR
                        // call on every poll forever.
                        translate_failure = None;
                        prev_bytes = candidate_bytes;
                        // The failed text was discarded (empty or already
                        // translated), so the error message is stale.
                        let Ok(mut state) = snapshot.lock() else {
                            break;
                        };
                        if !generation_matches(&generation, task_generation) {
                            break;
                        }
                        state.last_error = None;
                        continue;
                    }
                    OcrTextDecision::Wait => {
                        if pending_text.as_deref() != Some(ocr_text.as_str()) {
                            pending_text = Some(ocr_text.clone());
                            pending_since = now;
                        }
                        prev_bytes = candidate_bytes;
                        continue;
                    }
                    OcrTextDecision::Translate => {}
                }

                // After a failed translation the same text is quarantined
                // until its exponential backoff deadline. A different text is
                // fresh and is attempted immediately; the "now" hotkey is an
                // explicit user retry and bypasses the wait.
                if !forced
                    && decide_translate_attempt(
                        translate_failure.as_ref(),
                        &ocr_text,
                        decision_now,
                    ) == TranslateAttemptDecision::Backoff
                {
                    pending_text = None;
                    prev_bytes = candidate_bytes;
                    continue;
                }

                if in_flight.is_some() {
                    pending_text = None;
                    prev_bytes = candidate_bytes;
                    continue;
                }

                let seq = next_translation_seq;
                next_translation_seq = next_translation_seq.wrapping_add(1);
                let tr_start = Instant::now();
                let frame_start_copy = frame_start;
                let ocr_ms = ocr_out.ocr_ms;
                let task_text = ocr_text.clone();
                let task_translator = translator.clone();
                let task_tx = translation_tx.clone();
                let task_rect = fg.rect;
                let task_region = region;
                let task_candidate = candidate_bytes.clone();
                in_flight = Some(InFlightTranslation {
                    seq,
                });
                pending_text = None;
                prev_bytes = candidate_bytes;
                tokio::spawn(async move {
                    let result = match tokio::task::spawn_blocking(move || task_translator(&task_text)).await
                    {
                        Ok(result) => result,
                        Err(error) => Err(format!("задача перевода не завершилась: {error}")),
                    };
                    let _ = task_tx.send(TranslationDone {
                        seq,
                        text: ocr_text,
                        result,
                        tr_start,
                        frame_start: frame_start_copy,
                        ocr_ms,
                        rect: task_rect,
                        region: task_region,
                        candidate_bytes: task_candidate,
                    });
                });
                continue;
            }
        });
        if let Ok(mut guard) = self.task_handle.lock() {
            *guard = Some(task);
        }
    }

    pub fn stop(&self) {
        if let Ok(guard) = self.stop_flag.lock() {
            guard.store(true, Ordering::SeqCst);
        }
        if let Ok(mut guard) = self.task_handle.lock()
            && let Some(task) = guard.take()
        {
            task.abort();
        }
        // Bump the generation and clear the visual state while holding the
        // snapshot lock (the same lock order as the task's commit path), so an
        // in-flight task either committed before `stop()` returns or will see
        // a stale generation and drop its result.
        if let Ok(mut st) = self.snapshot.lock() {
            self.generation.fetch_add(1, Ordering::SeqCst);
            st.running = false;
            st.game = None;
            st.last_error = None;
            if let Ok(mut vis) = self.visual.lock() {
                vis.visible = false;
                vis.text.clear();
                vis.region = None;
            }
        }
        // Wait briefly for the picker thread; it owns clearing `region_picking`
        // from its generation-checked callback before it releases the token.
        // Clearing the gate here would race a newer picker that already took
        // ownership after the old generation was released.
        let _ = cancel_region_picker();
        if let Ok(mut guard) = self.overlay_handle.lock()
            && let Some(h) = guard.take()
        {
            h.close();
        }
    }

    pub fn command(&self, cmd: &str) -> Result<(), String> {
        let is_running = self.snapshot.lock().map(|s| s.running).unwrap_or(false);
        if !is_running {
            return Err("Живой перевод не запущен".into());
        }
        match cmd {
            "toggle" => {
                if let Ok(mut st) = self.snapshot.lock() {
                    st.paused = !st.paused;
                    if let Ok(mut vis) = self.visual.lock() {
                        vis.visible = !st.paused && !vis.text.is_empty();
                    }
                }
                if let Ok(guard) = self.overlay_handle.lock()
                    && let Some(ref h) = *guard
                {
                    h.notify_update();
                }
            }
            "now" => {
                self.force_now_flag.store(true, Ordering::SeqCst);
            }
            "region" => {
                self.begin_region_pick()?;
            }
            "region_clear" => {
                let exe = self
                    .snapshot
                    .lock()
                    .ok()
                    .and_then(|st| st.game.as_ref().map(|g| g.exe.clone()));
                if let Ok(mut st) = self.snapshot.lock() {
                    if let Some(ref mut g) = st.game {
                        g.region = None;
                    }
                }
                if let Some(exe) = exe
                    && let Ok(mut map) = self.regions_by_exe.lock()
                {
                    map.remove(&exe);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_frame_change_is_retried_while_text_is_unsettled() {
        assert!(!frame_change_requires_ocr(0.005, false, false, false));
        assert!(frame_change_requires_ocr(0.005, true, false, false));
        assert!(frame_change_requires_ocr(0.005, false, false, true));
        assert!(frame_change_requires_ocr(0.005, false, true, false));
        assert!(frame_change_requires_ocr(0.02, false, false, false));
    }

    #[test]
    fn waits_for_typewriter_text_to_settle_before_translating() {
        let short = Duration::from_millis(200);
        assert_eq!(
            decide_ocr_text("", None, "Привет", short, false),
            OcrTextDecision::Wait
        );
        assert_eq!(
            decide_ocr_text("", Some("Привет"), "Привет", short, false),
            OcrTextDecision::Wait
        );
        assert_eq!(
            decide_ocr_text("", Some("Привет"), "Привет", OCR_TEXT_SETTLE, false),
            OcrTextDecision::Translate
        );
        assert_eq!(
            decide_ocr_text("", Some("Привет"), "Привет, мир", OCR_TEXT_SETTLE, false),
            OcrTextDecision::Wait
        );
        assert_eq!(
            decide_ocr_text(
                "",
                Some("Привет, мир"),
                "Привет, мир",
                OCR_TEXT_SETTLE,
                false
            ),
            OcrTextDecision::Translate
        );
    }

    #[test]
    fn ignores_unchanged_text_unless_the_user_forced_a_retry() {
        assert_eq!(
            decide_ocr_text("Привет", None, "Привет", OCR_TEXT_SETTLE, false),
            OcrTextDecision::Ignore
        );
        assert_eq!(
            decide_ocr_text("Привет", None, "Привет", OCR_TEXT_SETTLE, true),
            OcrTextDecision::Translate
        );
        assert_eq!(
            decide_ocr_text("Привет", None, "", OCR_TEXT_SETTLE, true),
            OcrTextDecision::Ignore
        );
        assert_eq!(
            decide_ocr_text("", None, "Привет", Duration::from_millis(100), true),
            OcrTextDecision::Translate
        );
    }

    #[test]
    fn translation_retry_delay_is_exponential_and_capped() {
        assert_eq!(translate_retry_delay(0), Duration::from_secs(2));
        assert_eq!(translate_retry_delay(1), Duration::from_secs(2));
        assert_eq!(translate_retry_delay(2), Duration::from_secs(4));
        assert_eq!(translate_retry_delay(3), Duration::from_secs(8));
        assert_eq!(translate_retry_delay(4), Duration::from_secs(16));
        assert_eq!(translate_retry_delay(5), Duration::from_secs(30));
        assert_eq!(translate_retry_delay(50), Duration::from_secs(30));
    }

    #[test]
    fn failed_translation_is_quarantined_until_due_or_text_changes() {
        let now = Instant::now();
        let failure = TranslateFailure::new("Привет", now);
        assert_eq!(failure.attempts, 1);
        assert_eq!(failure.retry_at, now + Duration::from_secs(2));

        assert_eq!(
            decide_translate_attempt(Some(&failure), "Привет", now),
            TranslateAttemptDecision::Backoff
        );
        assert_eq!(
            decide_translate_attempt(
                Some(&failure),
                "Привет",
                now + Duration::from_secs(2) - Duration::from_millis(1)
            ),
            TranslateAttemptDecision::Backoff
        );
        assert_eq!(
            decide_translate_attempt(Some(&failure), "Привет", now + Duration::from_secs(2)),
            TranslateAttemptDecision::RetryDue
        );
        // A different text is not quarantined by the previous failure.
        assert_eq!(
            decide_translate_attempt(Some(&failure), "Другой текст", now),
            TranslateAttemptDecision::Fresh
        );
        assert_eq!(
            decide_translate_attempt(None, "Привет", now),
            TranslateAttemptDecision::Fresh
        );

        let second_attempt = failure.next_after("Привет", now);
        assert_eq!(second_attempt.attempts, 2);
        assert_eq!(second_attempt.retry_at, now + Duration::from_secs(4));
        assert_eq!(
            decide_translate_attempt(Some(&second_attempt), "Привет", now + Duration::from_secs(2)),
            TranslateAttemptDecision::Backoff
        );

        let new_text_attempt = failure.next_after("Другой текст", now);
        assert_eq!(new_text_attempt.attempts, 1);
        assert_eq!(new_text_attempt.retry_at, now + Duration::from_secs(2));
    }

    #[test]
    fn ocr_retry_delay_is_exponential_and_capped() {
        assert_eq!(ocr_retry_delay(0), Duration::from_secs(1));
        assert_eq!(ocr_retry_delay(1), Duration::from_secs(1));
        assert_eq!(ocr_retry_delay(2), Duration::from_secs(2));
        assert_eq!(ocr_retry_delay(3), Duration::from_secs(4));
        assert_eq!(ocr_retry_delay(4), Duration::from_secs(8));
        assert_eq!(ocr_retry_delay(5), Duration::from_secs(16));
        assert_eq!(ocr_retry_delay(6), Duration::from_secs(30));
        assert_eq!(ocr_retry_delay(100), Duration::from_secs(30));
    }

    #[test]
    fn unchanged_frame_retries_only_when_ocr_backoff_is_due() {
        let now = Instant::now();
        let failure = OcrFailure::new(now);
        assert_eq!(failure.attempts, 1);
        assert_eq!(failure.retry_at, now + Duration::from_secs(1));

        // Unchanged frame: no OCR retry while the OCR deadline is pending.
        assert!(!ocr_failure_forces_retry(Some(&failure), false, now));
        assert!(!frame_change_requires_ocr(
            0.0,
            false,
            ocr_failure_forces_retry(Some(&failure), false, now),
            false
        ));

        // A due translation retry must not bypass an active OCR backoff.
        assert!(!ocr_failure_forces_retry(Some(&failure), true, now));
        assert!(!frame_change_requires_ocr(
            0.0,
            false,
            ocr_failure_forces_retry(Some(&failure), true, now),
            false
        ));

        // Once the OCR deadline arrives, the unchanged frame is retried.
        let due = now + Duration::from_secs(1);
        assert!(ocr_failure_forces_retry(Some(&failure), false, due));
        assert!(frame_change_requires_ocr(
            0.0,
            false,
            ocr_failure_forces_retry(Some(&failure), true, due),
            false
        ));

        // Another failure backs off for longer.
        let second = failure.next_after(due);
        assert_eq!(second.attempts, 2);
        assert_eq!(second.retry_at, due + Duration::from_secs(2));
        assert!(!ocr_failure_forces_retry(
            Some(&second),
            true,
            due + Duration::from_secs(1)
        ));
        assert!(ocr_failure_forces_retry(Some(&second), true, due + Duration::from_secs(2)));
    }

    #[test]
    fn ocr_error_defers_a_due_translation_retry_without_resetting_attempts() {
        let now = Instant::now();
        let translate_due = now + Duration::from_secs(2);
        let mut translate_failure = Some(TranslateFailure::new("Привет", now));
        assert_eq!(
            decide_translate_attempt(translate_failure.as_ref(), "Привет", translate_due),
            TranslateAttemptDecision::RetryDue
        );

        let ocr_failure =
            record_ocr_failure(None, &mut translate_failure, translate_due);
        assert_eq!(ocr_failure.attempts, 1);
        assert_eq!(ocr_failure.retry_at, translate_due + Duration::from_secs(1));

        let translate = translate_failure.as_ref().expect("translation failure kept");
        assert_eq!(translate.text, "Привет");
        assert_eq!(translate.attempts, 1);
        assert_eq!(translate.retry_at, ocr_failure.retry_at);
        assert_eq!(
            decide_translate_attempt(Some(translate), "Привет", translate_due),
            TranslateAttemptDecision::Backoff
        );
        assert!(!ocr_failure_forces_retry(Some(&ocr_failure), true, translate_due));

        // At the OCR deadline both the OCR retry and the deferred translation
        // retry become due.
        let ocr_due = ocr_failure.retry_at;
        assert!(ocr_failure_forces_retry(Some(&ocr_failure), true, ocr_due));
        assert_eq!(
            decide_translate_attempt(translate_failure.as_ref(), "Привет", ocr_due),
            TranslateAttemptDecision::RetryDue
        );

        let second =
            record_ocr_failure(Some(&ocr_failure), &mut translate_failure, ocr_due);
        assert_eq!(second.attempts, 2);
        assert_eq!(second.retry_at, ocr_due + Duration::from_secs(2));
        assert_eq!(
            translate_failure.as_ref().unwrap().retry_at,
            second.retry_at
        );
        assert!(!ocr_failure_forces_retry(Some(&second), true, ocr_due));
    }

    #[test]
    fn seeds_saved_history_and_keeps_new_phrases_in_front() {
        fn phrase(src: &str) -> LivePhrase {
            LivePhrase {
                src: src.to_string(),
                tr: format!("tr-{src}"),
            }
        }

        let loaded = vec![phrase("first"), phrase("second"), phrase("third")];
        let mut recent_q = seed_recent_history(&loaded);
        assert_eq!(
            recent_q.iter().map(|p| p.src.as_str()).collect::<Vec<_>>(),
            ["first", "second", "third"]
        );

        push_recent_history(&mut recent_q, phrase("new"));
        assert_eq!(
            recent_q.iter().map(|p| p.src.as_str()).collect::<Vec<_>>(),
            ["new", "first", "second", "third"]
        );
        assert_eq!(recent_q.front().unwrap().tr, "tr-new");

        for index in 0..20 {
            push_recent_history(&mut recent_q, phrase(&format!("extra-{index}")));
        }
        assert_eq!(recent_q.len(), LIVE_RECENT_LIMIT);
        assert_eq!(recent_q.front().unwrap().src, "extra-19");
        assert_eq!(recent_q.back().unwrap().src, "extra-8");

        let oversized: Vec<LivePhrase> =
            (0..20).map(|index| phrase(&format!("saved-{index}"))).collect();
        assert_eq!(seed_recent_history(&oversized).len(), LIVE_RECENT_LIMIT);
    }

    #[test]
    fn generation_changes_invalidate_previous_task_tokens() {
        let generation = AtomicU64::new(7);
        assert!(generation_matches(&generation, 7));
        generation.fetch_add(1, Ordering::SeqCst);
        assert!(!generation_matches(&generation, 7));
        assert!(generation_matches(&generation, 8));
    }

    #[test]
    fn latest_observed_text_invalidates_old_translation() {
        assert!(!translation_result_is_stale("Новый текст", "Новый текст"));
        assert!(translation_result_is_stale("Новый текст", "Старый текст"));
        assert!(translation_result_is_stale("", "Старый текст"));
    }
}
