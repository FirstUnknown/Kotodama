pub mod capture;
pub mod overlay;
pub mod paddle_ocr;
pub mod win_ocr;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrStatus {
    pub running: bool,
    pub ocr_ready: bool,
    pub models_present: bool,
}

pub fn check_ocr_assets(resources_dir: &Path) -> OcrStatus {
    let ocr_dir = resources_dir.join("ocr");
    let models_present = ocr_dir.join("det_ppocrv5_mobile.onnx").is_file()
        && ocr_dir.join("rec_en_ppocrv5_mobile.onnx").is_file()
        && ocr_dir.join("rec_eslav_ppocrv5_mobile.onnx").is_file();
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
            st.ocr_ok = check_english_ocr_available();
            st.ocr_code = if st.ocr_ok { None } else { Some("no_language".into()) };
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

        tokio::spawn(async move {
            let mut prev_bytes: Vec<u8> = Vec::new();
            let mut last_ocr_text = String::new();
            let mut pending_text: Option<String> = None;
            let mut pending_since = Instant::now();
            let mut watch_until: Option<Instant> = None;
            let mut recent_q: VecDeque<LivePhrase> = VecDeque::with_capacity(16);

            while !stop.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(poll_ms)).await;
                if stop.load(Ordering::SeqCst) {
                    break;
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
                    if let Ok(mut s) = snapshot.lock() {
                        s.game = None;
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

                {
                    if let Ok(mut s) = snapshot.lock() {
                        let info = LiveGameInfo {
                            title: fg.title.clone(),
                            exe: fg.exe_name.clone(),
                            reason: "окно на переднем плане".into(),
                            region,
                            rect: [fg.rect.0, fg.rect.1, fg.rect.2, fg.rect.3],
                        };
                        s.game = Some(info.clone());
                        s.last_game = Some(info);
                    }
                }

                let geometry_changed = if let Ok(mut vis) = visual.lock() {
                    let changed = vis.target_rect != fg.rect || vis.region != region;
                    if changed {
                        vis.target_rect = fg.rect;
                        vis.region = region;
                    }
                    changed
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
                if stop.load(Ordering::SeqCst) {
                    break;
                }

                let forced = force_now.swap(false, Ordering::SeqCst);
                let now = Instant::now();
                let watching = pending_text.is_some()
                    || watch_until.is_some_and(|until| now < until);
                let pending_ready = pending_text.is_some()
                    && now.duration_since(pending_since) >= OCR_TEXT_SETTLE;
                let diff = frame_diff_ratio(&prev_bytes, &frame.bytes);
                if !frame_change_requires_ocr(diff, watching, forced, pending_ready) {
                    continue;
                }
                let candidate_bytes = frame.bytes.clone();

                let frame_start = Instant::now();
                let ocr_res = {
                    let resources_dir = resources_dir.clone();
                    tokio::task::spawn_blocking(move || {
                        if use_paddle {
                            paddle_ocr::recognize(&frame, &resources_dir)
                                .or_else(|_| recognize_bgra_frame(&frame))
                        } else {
                            recognize_bgra_frame(&frame)
                        }
                    })
                    .await
                    .ok()
                };
                let Some(Ok(ocr_out)) = ocr_res else {
                    continue;
                };
                if stop.load(Ordering::SeqCst) {
                    break;
                }

                let ocr_text = ocr_out.text.trim().to_string();
                let stable_elapsed = now.duration_since(pending_since);
                match decide_ocr_text(
                    &last_ocr_text,
                    pending_text.as_deref(),
                    &ocr_text,
                    stable_elapsed,
                    forced,
                ) {
                    OcrTextDecision::Ignore => {
                        pending_text = None;
                        prev_bytes = candidate_bytes;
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

                let tr_start = Instant::now();
                let tr_res = {
                    let translator = translator.clone();
                    let src_text = ocr_text.clone();
                    tokio::task::spawn_blocking(move || translator(&src_text))
                        .await
                        .ok()
                };
                if stop.load(Ordering::SeqCst) {
                    break;
                }

                if let Some(Ok(tr)) = tr_res
                    && !tr.trim().is_empty()
                {
                    prev_bytes = candidate_bytes;
                    last_ocr_text = ocr_text.clone();
                    pending_text = None;
                    watch_until = Some(Instant::now() + OCR_WATCH_AFTER_TRANSLATION);

                    let tr_ms = tr_start.elapsed().as_millis() as u64;
                    let shown_ms = frame_start.elapsed().as_millis() as u64;

                    recent_q.push_front(LivePhrase {
                        src: ocr_text.clone(),
                        tr: tr.clone(),
                    });
                    while recent_q.len() > 12 {
                        recent_q.pop_back();
                    }

                    if let Ok(mut vis) = visual.lock() {
                        vis.text = tr.clone();
                        vis.visible = true;
                        vis.target_rect = fg.rect;
                        vis.region = region;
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

                    if let Ok(mut st) = snapshot.lock() {
                        st.count += 1;
                        st.speed = LiveSpeedStats {
                            ocr_ms: ocr_out.ocr_ms,
                            translate_ms: tr_ms,
                            shown_ms,
                        };
                        st.recent = recent_q.iter().cloned().collect();
                    }
                }
            }
        });
    }

    pub fn stop(&self) {
        if let Ok(guard) = self.stop_flag.lock() {
            guard.store(true, Ordering::SeqCst);
        }
        cancel_region_picker();
        self.region_picking.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = self.overlay_handle.lock()
            && let Some(h) = guard.take()
        {
            h.close();
        }
        if let Ok(mut vis) = self.visual.lock() {
            vis.visible = false;
            vis.text.clear();
            vis.region = None;
        }
        if let Ok(mut st) = self.snapshot.lock() {
            st.running = false;
            st.game = None;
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
}
