use anyhow::{bail, Result};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId,
};

#[derive(Debug, Clone)]
pub struct ForegroundWindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub exe_name: String,
    pub rect: (i32, i32, i32, i32),
}

#[derive(Debug, Clone)]
pub struct BgraFrame {
    pub width: i32,
    pub height: i32,
    pub bytes: Vec<u8>,
}

pub fn get_foreground_window_info() -> Option<ForegroundWindowInfo> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let len = GetWindowTextLengthW(hwnd);
        let mut title_buf = vec![0u16; (len as usize).saturating_add(2)];
        let actual = GetWindowTextW(hwnd, &mut title_buf);
        let title = String::from_utf16_lossy(&title_buf[..actual as usize]);

        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));

        let mut exe_name = String::new();
        if pid != 0
            && let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
        {
            let mut path_buf = vec![0u16; 512];
            let mut size = path_buf.len() as u32;
            if QueryFullProcessImageNameW(
                proc_h,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(path_buf.as_mut_ptr()),
                &mut size,
            )
            .is_ok()
            {
                let full = String::from_utf16_lossy(&path_buf[..size as usize]);
                if let Some(name) = std::path::Path::new(&full).file_name().and_then(|s| s.to_str()) {
                    exe_name = name.to_string();
                }
            }
            let _ = windows::Win32::Foundation::CloseHandle(proc_h);
        }

        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return None;
        }
        let w = (rc.right - rc.left).max(0);
        let h = (rc.bottom - rc.top).max(0);
        if w < 120 || h < 80 {
            return None;
        }

        Some(ForegroundWindowInfo {
            hwnd: hwnd.0 as isize,
            pid,
            title,
            exe_name,
            rect: (rc.left, rc.top, rc.right, rc.bottom),
        })
    }
}

pub fn capture_window_bgra(hwnd_val: isize, region: Option<[f64; 4]>) -> Result<BgraFrame> {
    unsafe {
        let hwnd = HWND(hwnd_val as *mut _);
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            bail!("Не удалось получить размеры окна игры");
        }
        let full_w = (rc.right - rc.left).max(1);
        let full_h = (rc.bottom - rc.top).max(1);

        let (crop_x, crop_y, crop_w, crop_h) = if let Some([nx, ny, nw, nh]) = region {
            let x = (nx.clamp(0.0, 0.95) * full_w as f64) as i32;
            let y = (ny.clamp(0.0, 0.95) * full_h as f64) as i32;
            let w = ((nw.clamp(0.05, 1.0) * full_w as f64) as i32).min(full_w - x).max(16);
            let h = ((nh.clamp(0.05, 1.0) * full_h as f64) as i32).min(full_h - y).max(16);
            (x, y, w, h)
        } else {
            // Focus on bottom 45% dialogue area by default when no custom region is selected
            let y = (full_h as f64 * 0.52) as i32;
            (0, y, full_w, (full_h - y).max(16))
        };

        let screen_dc = GetDC(HWND::default());
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmp = CreateCompatibleBitmap(screen_dc, full_w, full_h);
        if bmp.0.is_null() {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(HWND::default(), screen_dc);
            bail!("CreateCompatibleBitmap failed");
        }
        let old = SelectObject(mem_dc, bmp);

        // PW_RENDERFULLCONTENT = 2
        let pw_ok = PrintWindow(hwnd, mem_dc, PRINT_WINDOW_FLAGS(2)).as_bool();
        if !pw_ok {
            let _ = BitBlt(
                mem_dc,
                0,
                0,
                full_w,
                full_h,
                screen_dc,
                rc.left,
                rc.top,
                SRCCOPY,
            );
        }

        // Crop into final BGRA bitmap
        let crop_dc = CreateCompatibleDC(screen_dc);
        let crop_bmp = CreateCompatibleBitmap(screen_dc, crop_w, crop_h);
        let old_crop = SelectObject(crop_dc, crop_bmp);
        let _ = BitBlt(
            crop_dc,
            0,
            0,
            crop_w,
            crop_h,
            mem_dc,
            crop_x,
            crop_y,
            SRCCOPY,
        );

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: crop_w,
                biHeight: -crop_h, // top-down BGRA
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bytes = vec![0u8; (crop_w * crop_h * 4) as usize];
        let lines = GetDIBits(
            crop_dc,
            crop_bmp,
            0,
            crop_h as u32,
            Some(bytes.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );

        SelectObject(crop_dc, old_crop);
        let _ = DeleteObject(crop_bmp);
        let _ = DeleteDC(crop_dc);
        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(HWND::default(), screen_dc);

        if lines == 0 {
            bail!("GetDIBits failed");
        }

        Ok(BgraFrame {
            width: crop_w,
            height: crop_h,
            bytes,
        })
    }
}

/// Fast sampled luma difference ratio [0.0..1.0] to skip OCR on identical static frames.
pub fn frame_diff_ratio(prev: &[u8], cur: &[u8]) -> f64 {
    if prev.len() != cur.len() || prev.is_empty() {
        return 1.0;
    }
    let step = 64usize; // sample every 16th pixel (16 * 4 bytes)
    let mut changed = 0usize;
    let mut total = 0usize;
    let mut i = 0usize;
    while i + 3 < cur.len() {
        let d0 = (prev[i] as i32 - cur[i] as i32).abs();
        let d1 = (prev[i + 1] as i32 - cur[i + 1] as i32).abs();
        let d2 = (prev[i + 2] as i32 - cur[i + 2] as i32).abs();
        if d0 + d1 + d2 > 28 {
            changed += 1;
        }
        total += 1;
        i += step;
    }
    if total == 0 {
        1.0
    } else {
        changed as f64 / total as f64
    }
}
