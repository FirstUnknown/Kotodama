use std::sync::{Arc, Mutex};
use std::thread;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_WORDBREAK, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MoveWindow,
    PostMessageW, PostQuitMessage, RegisterClassW, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, ShowWindow, TranslateMessage, HWND_TOPMOST, LWA_ALPHA, MSG,
    SW_HIDE, SW_SHOWNOACTIVATE, WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_DESTROY, WM_HOTKEY, WM_PAINT,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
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

#[derive(Debug, Clone)]
pub struct OverlayVisualState {
    pub text: String,
    pub visible: bool,
    pub opacity: f64,
    pub font_scale: f64,
    pub target_rect: (i32, i32, i32, i32),
}

impl Default for OverlayVisualState {
    fn default() -> Self {
        Self {
            text: String::new(),
            visible: false,
            opacity: 0.86,
            font_scale: 1.0,
            target_rect: (100, 100, 1100, 700),
        }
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
                && let Ok(vis) = ctx.visual.lock()
            {
                let alpha = (vis.opacity.clamp(0.25, 1.0) * 255.0).round() as u8;
                let _ = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA) };
                if vis.visible && !vis.text.trim().is_empty() {
                    let (left, top, right, bottom) = vis.target_rect;
                    let target_w = (right - left).max(400);
                    let w = (target_w as f64 * 0.82) as i32;
                    let x = left + (target_w - w) / 2;
                    let h = (110.0 * vis.font_scale.clamp(0.7, 2.0)) as i32;
                    let y = (bottom - h - 28).max(top + 20);
                    let _ = unsafe {
                        windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            x,
                            y,
                            w,
                            h,
                            windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                        )
                    };
                    let _ = unsafe { MoveWindow(hwnd, x, y, w, h, true) };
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
                let font_px = (-24.0 * vis.font_scale.clamp(0.7, 2.0)) as i32;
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
                unsafe { SetTextColor(hdc, COLORREF(0x00ffffff)) };
                let mut text_rc = RECT {
                    left: rc.left + 16,
                    top: rc.top + 12,
                    right: rc.right - 16,
                    bottom: rc.bottom - 12,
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
}
