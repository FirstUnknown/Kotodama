use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DeleteObject,
    DrawTextW, EndPaint, FillRect, FrameRect, GetDC, GetStockObject, InvalidateRect, ReleaseDC,
    RoundRect, SelectObject, SetBkMode, SetTextColor, SetWindowRgn, DT_CALCRECT, DT_CENTER,
    DT_SINGLELINE, DT_WORDBREAK, NULL_BRUSH, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, ReleaseCapture, SetCapture, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    MoveWindow, PostMessageW, PostQuitMessage, RegisterClassW, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, ShowWindow, TranslateMessage, HWND_TOPMOST, LWA_ALPHA, MSG, SW_HIDE,
    SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_HOTKEY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const WM_KOTO_UPDATE: u32 = WM_APP + 1;
const WM_KOTO_CLOSE: u32 = WM_APP + 2;

const HK_TOGGLE: i32 = 1;
const HK_NOW: i32 = 2;
const HK_REGION: i32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub key: u32,
}

impl Hotkey {
    pub fn parse(text: &str) -> Result<Self, String> {
        let parts: Vec<&str> = text.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
        let Some((&key_part, modifier_parts)) = parts.split_last() else {
            return Err("Введите сочетание клавиш, например Alt+T".into());
        };
        let key = key_virtual_code(key_part)
            .ok_or_else(|| format!("Клавиша «{key_part}» не поддерживается. Используйте A–Z, 0–9 или F1–F24."))?;
        let mut modifiers = 0u32;
        for part in modifier_parts {
            let bit = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => 0x0002,
                "alt" => 0x0001,
                "shift" => 0x0004,
                "win" | "windows" | "super" => 0x0008,
                _ => return Err(format!("Неизвестный модификатор «{part}». Используйте Ctrl, Alt, Shift или Win.")),
            };
            modifiers |= bit;
        }
        if modifiers == 0 {
            return Err("Добавьте модификатор Ctrl, Alt, Shift или Win — одиночные клавиши перехватывать нельзя.".into());
        }
        Ok(Self { modifiers, key })
    }

    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        for (bit, name) in [(0x0002, "Ctrl"), (0x0001, "Alt"), (0x0004, "Shift"), (0x0008, "Win")] {
            if self.modifiers & bit != 0 {
                parts.push(name.to_string());
            }
        }
        parts.push(key_label(self.key));
        parts.join("+")
    }

    pub fn register_modifiers(&self) -> HOT_KEY_MODIFIERS {
        HOT_KEY_MODIFIERS(self.modifiers | MOD_NOREPEAT.0)
    }
}

pub const DEFAULT_HOTKEYS: [Hotkey; 3] = [
    Hotkey { modifiers: 0x0001, key: b'T' as u32 },
    Hotkey { modifiers: 0x0001, key: b'Y' as u32 },
    Hotkey { modifiers: 0x0001, key: b'R' as u32 },
];

fn key_virtual_code(text: &str) -> Option<u32> {
    let upper = text.trim().to_ascii_uppercase();
    if upper.len() == 1 {
        let byte = upper.as_bytes()[0];
        if byte.is_ascii_alphabetic() || byte.is_ascii_digit() {
            return Some(byte as u32);
        }
    }
    if let Some(number) = upper.strip_prefix('F')
        && let Ok(n) = number.parse::<u32>()
        && (1..=24).contains(&n)
    {
        return Some(0x70 + n - 1);
    }
    Some(match upper.as_str() {
        "SPACE" => 0x20,
        "TAB" => 0x09,
        "ENTER" | "RETURN" => 0x0D,
        "ESC" | "ESCAPE" => 0x1B,
        "BACKSPACE" => 0x08,
        "INSERT" => 0x2D,
        "DELETE" => 0x2E,
        "HOME" => 0x24,
        "END" => 0x23,
        "PAGEUP" | "PGUP" => 0x21,
        "PAGEDOWN" | "PGDN" => 0x22,
        "UP" => 0x26,
        "DOWN" => 0x28,
        "LEFT" => 0x25,
        "RIGHT" => 0x27,
        _ => return None,
    })
}

fn key_label(key: u32) -> String {
    match key {
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(key).map(|c| c.to_string()).unwrap_or_default(),
        0x70..=0x87 => format!("F{}", key - 0x70 + 1),
        0x20 => "Space".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x1B => "Esc".into(),
        0x08 => "Backspace".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x26 => "Up".into(),
        0x28 => "Down".into(),
        0x25 => "Left".into(),
        0x27 => "Right".into(),
        _ => format!("VK_{key:02X}"),
    }
}

pub type RegionCallback = Arc<dyn Fn(Option<[f64; 4]>) + Send + Sync>;

struct RegionPickState {
    dragging: bool,
    start: (i32, i32),
    current: (i32, i32),
    callback: Option<RegionCallback>,
}

static REGION_PICK: Mutex<Option<RegionPickState>> = Mutex::new(None);
static REGION_PICK_BUSY: AtomicBool = AtomicBool::new(false);
static REGION_PICK_HWND: AtomicIsize = AtomicIsize::new(0);

fn normalized_region(
    start: (i32, i32),
    end: (i32, i32),
    width: i32,
    height: i32,
) -> Option<[f64; 4]> {
    let width = width.max(1);
    let height = height.max(1);
    let left = start.0.min(end.0).clamp(0, width);
    let right = start.0.max(end.0).clamp(0, width);
    let top = start.1.min(end.1).clamp(0, height);
    let bottom = start.1.max(end.1).clamp(0, height);
    if right - left < 8 || bottom - top < 8 {
        return None;
    }
    Some([
        left as f64 / width as f64,
        top as f64 / height as f64,
        (right - left) as f64 / width as f64,
        (bottom - top) as f64 / height as f64,
    ])
}

fn finish_region_pick(region: Option<[f64; 4]>) {
    let callback = REGION_PICK
        .lock()
        .ok()
        .and_then(|mut guard| guard.take())
        .and_then(|state| state.callback);
    if let Some(callback) = callback {
        callback(region);
    }
}

pub fn spawn_region_picker(target: [i32; 4], on_done: RegionCallback) -> Result<(), String> {
    let (left, top, right, bottom) = (target[0], target[1], target[2], target[3]);
    let width = right - left;
    let height = bottom - top;
    if width < 120 || height < 80 {
        return Err("Окно для выбора области не найдено".into());
    }
    if REGION_PICK_BUSY
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("Выделение области уже открыто".into());
    }
    if let Ok(mut guard) = REGION_PICK.lock() {
        *guard = Some(RegionPickState {
            dragging: false,
            start: (0, 0),
            current: (0, 0),
            callback: Some(on_done),
        });
    } else {
        REGION_PICK_BUSY.store(false, Ordering::SeqCst);
        return Err("Не удалось открыть выбор области".into());
    }

    let _ = thread::spawn(move || unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls_name = w!("KotodamaRegionPickerWnd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(region_picker_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: cls_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls_name,
            w!("Kotodama region picker"),
            WS_POPUP,
            left,
            top,
            width,
            height,
            None,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();

        if hwnd.0.is_null() {
            finish_region_pick(None);
            REGION_PICK_BUSY.store(false, Ordering::SeqCst);
            return;
        }
        REGION_PICK_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 115, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mut msg = MSG::default();
        loop {
            let ret = GetMessageW(&mut msg, None, 0, 0).0;
            if ret <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        REGION_PICK_HWND.store(0, Ordering::SeqCst);
        REGION_PICK_BUSY.store(false, Ordering::SeqCst);
        finish_region_pick(None);
    });
    Ok(())
}

pub fn cancel_region_picker() {
    let raw = REGION_PICK_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let hwnd = HWND(raw as *mut _);
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn region_picker_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let cursor = || {
        let x = (lparam.0 & 0xffff) as i16 as i32;
        let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
        (x, y)
    };

    match msg {
        WM_LBUTTONDOWN => {
            let (x, y) = cursor();
            if let Ok(mut guard) = REGION_PICK.lock()
                && let Some(state) = guard.as_mut()
            {
                state.start = (x, y);
                state.current = (x, y);
                state.dragging = true;
                let _ = unsafe { SetCapture(hwnd) };
                let _ = unsafe { InvalidateRect(hwnd, None, false) };
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = cursor();
            if let Ok(mut guard) = REGION_PICK.lock()
                && let Some(state) = guard.as_mut()
                && state.dragging
            {
                state.current = (x, y);
                let _ = unsafe { InvalidateRect(hwnd, None, false) };
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = cursor();
            let mut region = None;
            if let Ok(mut guard) = REGION_PICK.lock()
                && let Some(state) = guard.as_mut()
                && state.dragging
            {
                state.dragging = false;
                state.current = (x, y);
                let mut rc = RECT::default();
                if unsafe { GetClientRect(hwnd, &mut rc) }.is_ok() {
                    region = normalized_region(state.start, state.current, rc.right, rc.bottom);
                }
            }
            let _ = unsafe { ReleaseCapture() };
            if let Some(region) = region {
                finish_region_pick(Some(region));
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN | WM_CLOSE => {
            finish_region_pick(None);
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut rc = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut rc) };
            let brush = unsafe { CreateSolidBrush(COLORREF(0x00181310)) };
            unsafe { FillRect(hdc, &rc, brush) };
            let _ = unsafe { DeleteObject(brush) };

            if let Ok(guard) = REGION_PICK.lock()
                && let Some(state) = guard.as_ref()
            {
                let font = unsafe {
                    CreateFontW(-18, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 4, 0, w!("Segoe UI"))
                };
                let old_font = unsafe { SelectObject(hdc, font) };
                let _ = unsafe { SetBkMode(hdc, TRANSPARENT) };
                let _ = unsafe { SetTextColor(hdc, COLORREF(0x00F6F2EE)) };
                let mut hint: Vec<u16> =
                    "Выделите область с текстом  ·  правый клик — отмена".encode_utf16().collect();
                let mut hint_rc = RECT {
                    left: 0,
                    top: 24,
                    right: rc.right,
                    bottom: 64,
                };
                let _ = unsafe { DrawTextW(hdc, &mut hint, &mut hint_rc, DT_CENTER | DT_SINGLELINE) };
                let _ = unsafe { SelectObject(hdc, old_font) };
                let _ = unsafe { DeleteObject(font) };

                if state.dragging {
                    let left = state.start.0.min(state.current.0).clamp(0, rc.right);
                    let right = state.start.0.max(state.current.0).clamp(0, rc.right);
                    let top = state.start.1.min(state.current.1).clamp(0, rc.bottom);
                    let bottom = state.start.1.max(state.current.1).clamp(0, rc.bottom);
                    let select_brush = unsafe { CreateSolidBrush(COLORREF(0x006CA3DD)) };
                    for inset in 0..2 {
                        let sel = RECT {
                            left: left + inset,
                            top: top + inset,
                            right: right - inset,
                            bottom: bottom - inset,
                        };
                        if sel.right > sel.left && sel.bottom > sel.top {
                            let _ = unsafe { FrameRect(hdc, &sel, select_brush) };
                        }
                    }
                    let _ = unsafe { DeleteObject(select_brush) };
                }
            }
            let _ = unsafe { EndPaint(hwnd, &ps) };
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[derive(Debug, Clone)]
pub struct OverlayVisualState {
    pub text: String,
    pub visible: bool,
    pub opacity: f64,
    pub font_scale: f64,
    pub target_rect: (i32, i32, i32, i32),
    pub region: Option<[f64; 4]>,
}

impl Default for OverlayVisualState {
    fn default() -> Self {
        Self {
            text: String::new(),
            visible: false,
            opacity: 0.86,
            font_scale: 1.0,
            target_rect: (100, 100, 1100, 700),
            region: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OverlayLayout {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

fn overlay_width(target: [i32; 4], region: Option<[f64; 4]>, font_scale: f64) -> i32 {
    let [left, _top, right, _bottom] = target;
    let target_w = (right - left).max(400);
    let scale = font_scale.clamp(0.7, 2.0);
    if let Some([_nx, _ny, nw, _nh]) = region {
        let region_w = (target_w as f64 * nw.clamp(0.05, 1.0)).round() as i32;
        region_w
            .max((260.0 * scale).round() as i32)
            .min((target_w - 8).max(1))
    } else {
        (target_w as f64 * 0.82).round() as i32
    }
}

fn overlay_layout(
    target: [i32; 4],
    region: Option<[f64; 4]>,
    font_scale: f64,
    text_height: i32,
) -> OverlayLayout {
    let scale = font_scale.clamp(0.7, 2.0);
    let [left, top, right, bottom] = target;
    let target_w = (right - left).max(400);
    let target_h = (bottom - top).max(120);
    let width = overlay_width(target, region, scale);
    let pad_y = (16.0 * scale).round() as i32;
    let desired_height = (text_height.max(1) + 2 * pad_y).max((76.0 * scale).round() as i32);
    let max_height = (target_h - 8).max(1);
    let height = desired_height.min(max_height);

    if let Some([nx, ny, nw, nh]) = region {
        let region_left = left + (nx.clamp(0.0, 0.95) * target_w as f64).round() as i32;
        let region_top = top + (ny.clamp(0.0, 0.95) * target_h as f64).round() as i32;
        let region_w = (nw.clamp(0.05, 1.0) * target_w as f64).round() as i32;
        let region_h = (nh.clamp(0.05, 1.0) * target_h as f64).round() as i32;
        let height = desired_height.max(region_h).min(max_height);
        let x = (region_left + (region_w - width) / 2)
            .clamp(left + 4, (right - width - 4).max(left + 4));
        let y = (region_top + region_h - height)
            .clamp(top + 4, (bottom - height - 4).max(top + 4));
        OverlayLayout { x, y, width, height }
    } else {
        let x = left + (target_w - width) / 2;
        let y = (bottom - height - (28.0 * scale).round() as i32)
            .clamp(top + 4, (bottom - height - 4).max(top + 4));
        OverlayLayout { x, y, width, height }
    }
}

fn measure_overlay_text(text: &str, font_scale: f64, max_width: i32) -> i32 {
    unsafe {
        let hdc = GetDC(HWND::default());
        if hdc.0.is_null() {
            return 0;
        }
        let font_px = (-24.0 * font_scale.clamp(0.7, 2.0)) as i32;
        let font = CreateFontW(
            font_px,
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            4, // ANTIALIASED_QUALITY
            0,
            w!("Segoe UI"),
        );
        let old_font = SelectObject(hdc, font);
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: max_width.max(20),
            bottom: 0,
        };
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let _ = DrawTextW(
            hdc,
            &mut wide,
            &mut rc,
            DT_CENTER | DT_WORDBREAK | DT_CALCRECT,
        );
        let _ = SelectObject(hdc, old_font);
        let _ = DeleteObject(font);
        let _ = ReleaseDC(HWND::default(), hdc);
        (rc.bottom - rc.top).max(1)
    }
}

pub type HotkeyCallback = Arc<dyn Fn(i32) + Send + Sync>;

struct OverlayThreadCtx {
    visual: Arc<Mutex<OverlayVisualState>>,
    on_hotkey: HotkeyCallback,
}

static OVERLAY_CTX: Mutex<Option<Arc<OverlayThreadCtx>>> = Mutex::new(None);

pub struct Win32OverlayHandle {
    pub hwnd_raw: usize,
    pub capture_excluded: bool,
    pub busy_hotkeys: Vec<String>,
    thread_join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Win32OverlayHandle {
    pub fn spawn(
        visual: Arc<Mutex<OverlayVisualState>>,
        on_hotkey: HotkeyCallback,
        hotkeys: [Hotkey; 3],
    ) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<(usize, bool, Vec<String>)>();
        let ctx = Arc::new(OverlayThreadCtx { visual, on_hotkey });
        *OVERLAY_CTX.lock().expect("overlay ctx lock") = Some(ctx);

        let jh = thread::spawn(move || unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls_name = w!("KotodamaLiveOverlayWnd");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(overlay_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: cls_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                cls_name,
                w!("Kotodama Overlay"),
                WS_POPUP,
                100,
                600,
                900,
                140,
                None,
                None,
                hinst,
                None,
            )
            .unwrap_or_default();

            if hwnd.0.is_null() {
                let _ = tx.send((0, false, vec![]));
                return;
            }

            let capture_excluded = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_ok();
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 220, LWA_ALPHA);

            let mut busy = Vec::new();
            if RegisterHotKey(hwnd, HK_TOGGLE, hotkeys[0].register_modifiers(), hotkeys[0].key).is_err() {
                busy.push("toggle".to_string());
            }
            if RegisterHotKey(hwnd, HK_NOW, hotkeys[1].register_modifiers(), hotkeys[1].key).is_err() {
                busy.push("now".to_string());
            }
            if RegisterHotKey(hwnd, HK_REGION, hotkeys[2].register_modifiers(), hotkeys[2].key).is_err() {
                busy.push("region".to_string());
            }

            let _ = tx.send((hwnd.0 as usize, capture_excluded, busy));

            let mut msg = MSG::default();
            loop {
                let ret = GetMessageW(&mut msg, None, 0, 0).0;
                if ret <= 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let _ = UnregisterHotKey(hwnd, HK_TOGGLE);
            let _ = UnregisterHotKey(hwnd, HK_NOW);
            let _ = UnregisterHotKey(hwnd, HK_REGION);
        });

        let (hwnd_raw, capture_excluded, busy_hotkeys) = rx
            .recv()
            .unwrap_or((0, false, vec![]));

        Self {
            hwnd_raw,
            capture_excluded,
            busy_hotkeys,
            thread_join: Mutex::new(Some(jh)),
        }
    }

    pub fn notify_update(&self) {
        if self.hwnd_raw != 0 {
            unsafe {
                let hwnd = HWND(self.hwnd_raw as *mut _);
                let _ = PostMessageW(hwnd, WM_KOTO_UPDATE, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn close(&self) {
        if self.hwnd_raw != 0 {
            unsafe {
                let hwnd = HWND(self.hwnd_raw as *mut _);
                let _ = PostMessageW(hwnd, WM_KOTO_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Ok(mut guard) = self.thread_join.lock()
            && let Some(jh) = guard.take()
        {
            let _ = jh.join();
        }
        // Remove the global callback context only after the window thread has exited,
        // so a later spawn starts clean and a destroyed window cannot keep old data.
        if let Ok(mut ctx) = OVERLAY_CTX.lock() {
            *ctx = None;
        }
    }
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_KOTO_UPDATE => {
            if let Some(ctx) = OVERLAY_CTX.lock().ok().and_then(|g| g.clone())
                && let Some(vis) = ctx.visual.lock().ok().map(|v| v.clone())
            {
                let alpha = (vis.opacity.clamp(0.25, 1.0) * 255.0).round() as u8;
                let _ = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA) };
                if vis.visible && !vis.text.trim().is_empty() {
                    let scale = vis.font_scale.clamp(0.7, 2.0);
                    let target = [
                        vis.target_rect.0,
                        vis.target_rect.1,
                        vis.target_rect.2,
                        vis.target_rect.3,
                    ];
                    let width = overlay_width(target, vis.region, scale);
                    let pad_x = (18.0 * scale).round() as i32;
                    let text_h =
                        measure_overlay_text(&vis.text, scale, (width - 2 * pad_x).max(20));
                    let layout = overlay_layout(target, vis.region, scale, text_h);
                    let _ = unsafe {
                        windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            layout.x,
                            layout.y,
                            layout.width,
                            layout.height,
                            windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                        )
                    };
                    let _ = unsafe {
                        MoveWindow(hwnd, layout.x, layout.y, layout.width, layout.height, true)
                    };
                    let radius = ((10.0 * scale).round() as i32)
                        .min(layout.height / 2)
                        .max(1);
                    let region = unsafe {
                        CreateRoundRectRgn(
                            0,
                            0,
                            layout.width + 1,
                            layout.height + 1,
                            radius * 2,
                            radius * 2,
                        )
                    };
                    if !region.0.is_null() {
                        let _ = unsafe { SetWindowRgn(hwnd, region, true) };
                    }
                    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
                    let _ = unsafe { windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, true) };
                } else {
                    let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
                }
            }
            LRESULT(0)
        }
        WM_KOTO_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_HOTKEY => {
            if let Some(ctx) = OVERLAY_CTX.lock().ok().and_then(|g| g.clone()) {
                (ctx.on_hotkey)(wparam.0 as i32);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut rc = RECT::default();
            let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc) };
            let brush = unsafe { CreateSolidBrush(COLORREF(0x0016110e)) };
            unsafe { FillRect(hdc, &rc, brush) };
            let _ = unsafe { DeleteObject(brush) };

            if let Some(ctx) = OVERLAY_CTX.lock().ok().and_then(|g| g.clone())
                && let Ok(vis) = ctx.visual.lock()
                && !vis.text.is_empty()
            {
                let scale = vis.font_scale.clamp(0.7, 2.0);
                let radius = ((10.0 * scale).round() as i32)
                    .min((rc.bottom - rc.top).max(1) / 2)
                    .max(1);
                let border_pen = unsafe { CreatePen(PS_SOLID, 1, COLORREF(0x003D322B)) };
                let old_pen = unsafe { SelectObject(hdc, border_pen) };
                let null_brush = unsafe { GetStockObject(NULL_BRUSH) };
                let old_brush = unsafe { SelectObject(hdc, null_brush) };
                let _ = unsafe {
                    RoundRect(
                        hdc,
                        rc.left,
                        rc.top,
                        rc.right,
                        rc.bottom,
                        radius * 2,
                        radius * 2,
                    )
                };
                let _ = unsafe { SelectObject(hdc, old_pen) };
                let _ = unsafe { SelectObject(hdc, old_brush) };
                let _ = unsafe { DeleteObject(border_pen) };

                let font_px = (-24.0 * scale) as i32;
                let font = unsafe {
                    CreateFontW(
                        font_px,
                        0,
                        0,
                        0,
                        600,
                        0,
                        0,
                        0,
                        1, // DEFAULT_CHARSET
                        0,
                        0,
                        4, // ANTIALIASED_QUALITY
                        0,
                        w!("Segoe UI"),
                    )
                };
                let old_font = unsafe { SelectObject(hdc, font) };
                unsafe { SetBkMode(hdc, TRANSPARENT) };
                unsafe { SetTextColor(hdc, COLORREF(0x00F6F2EE)) };
                let pad_x = (18.0 * scale).round() as i32;
                let text_width = (rc.right - rc.left - 2 * pad_x).max(20);
                let text_h = measure_overlay_text(&vis.text, scale, text_width);
                let text_top = rc.top + ((rc.bottom - rc.top).max(1) - text_h).max(0) / 2;
                let mut text_rc = RECT {
                    left: rc.left + pad_x,
                    top: text_top,
                    right: rc.right - pad_x,
                    bottom: text_top + text_h,
                };
                let mut wide: Vec<u16> = vis.text.encode_utf16().collect();
                unsafe {
                    DrawTextW(
                        hdc,
                        &mut wide,
                        &mut text_rc,
                        DT_CENTER | DT_WORDBREAK,
                    );
                    SelectObject(hdc, old_font);
                    let _ = DeleteObject(font);
                }
            }
            let _ = unsafe { EndPaint(hwnd, &ps) };
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_parser_normalizes_modifiers_and_keys() {
        let h = Hotkey::parse(" ctrl + shift + f8 ").unwrap();
        assert_eq!(h.label(), "Ctrl+Shift+F8");
        assert_eq!(Hotkey::parse("Alt+T").unwrap().label(), "Alt+T");
        assert_eq!(Hotkey::parse("win+space").unwrap().label(), "Win+Space");
        assert_eq!(DEFAULT_HOTKEYS.map(|h| h.label()), ["Alt+T", "Alt+Y", "Alt+R"]);
    }

    #[test]
    fn hotkey_parser_rejects_bare_or_unknown_keys() {
        assert!(Hotkey::parse("T").is_err());
        assert!(Hotkey::parse("Alt+Foo").is_err());
        assert!(Hotkey::parse("Alt+Ctrl").is_err());
    }

    #[test]
    fn region_selection_normalizes_and_clamps() {
        let r = normalized_region((800, 600), (400, 300), 1600, 1200).unwrap();
        assert_eq!(r, [0.25, 0.25, 0.25, 0.25]);
        assert_eq!(
            normalized_region((-100, -50), (2000, 3000), 1600, 1200).unwrap(),
            [0.0, 0.0, 1.0, 1.0]
        );
        assert!(normalized_region((10, 10), (12, 12), 1600, 1200).is_none());
    }

    #[test]
    fn overlay_uses_the_selected_region_for_position_and_growth() {
        let target = [0, 0, 1600, 1000];
        let region = Some([0.1, 0.7, 0.5, 0.2]);
        assert_eq!(
            overlay_layout(target, region, 1.0, 40),
            OverlayLayout { x: 160, y: 700, width: 800, height: 200 }
        );
        assert_eq!(
            overlay_layout(target, region, 1.0, 300),
            OverlayLayout { x: 160, y: 568, width: 800, height: 332 }
        );
        assert_eq!(
            overlay_layout(target, None, 1.0, 40),
            OverlayLayout { x: 144, y: 896, width: 1312, height: 76 }
        );
    }
}
