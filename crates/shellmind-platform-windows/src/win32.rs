#![allow(unsafe_code)]

use std::ffi::OsStr;
use std::mem::{size_of, zeroed};
use std::path::PathBuf;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use chrono::Utc;
use shellmind_core::{
    AppInfo, CaptureTransform, CapturedFrame, HeldKey, HeldMouseButton, IdSpace, InputGuard,
    InputReleaseCallback, LogicalPoint, LogicalRect, MonitorInfo, Result, VisionError, WindowInfo,
    sha256_hex,
};
use shellmind_platform::{
    CaptureTarget, ClickKind, ClipboardContent, KeyChord, Modifier, MouseButton,
};
use windows::Win32::Foundation::{
    BOOL, CloseHandle, ERROR_ACCESS_DENIED, HWND, LPARAM, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW,
    HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow,
    ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetDpiForWindow,
    MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetSystemMetrics, GetWindowPlacement, GetWindowRect,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_RESTORE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetWindowPos,
    ShowWindow, WINDOWPLACEMENT, WM_CLOSE,
};
use windows::core::PCSTR;
use windows::core::PWSTR;

use crate::mapping::{format_hwnd_id, key_name_to_vk, parse_hwnd_id, to_virtual_desktop_abs};

static DPI_INIT: Once = Once::new();

/// WinUser.h `PW_RENDERFULLCONTENT` (`0x00000002`) captures DWM-composited / occluded windows.
const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(0x0000_0002);

pub fn ensure_per_monitor_dpi_v2() {
    DPI_INIT.call_once(|| unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    });
}

pub fn list_monitors() -> Result<Vec<MonitorInfo>> {
    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _lprect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        unsafe {
            let list = &mut *(lparam.0 as *mut Vec<MonitorInfo>);
            let mut info: MONITORINFOEXW = zeroed();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(hmon, (&raw mut info.monitorInfo).cast()).as_bool() {
                let mut dpi_x = 96_u32;
                let mut dpi_y = 96_u32;
                let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &raw mut dpi_x, &raw mut dpi_y);
                let scale = (f64::from(dpi_x) / 96.0).max(0.5);
                let rc = info.monitorInfo.rcMonitor;
                let pw = (rc.right - rc.left).max(1) as u32;
                let ph = (rc.bottom - rc.top).max(1) as u32;
                let name = utf16_slice_to_string(&info.szDevice);
                let primary = (info.monitorInfo.dwFlags & 1) != 0;
                list.push(MonitorInfo {
                    id: name.clone(),
                    name,
                    primary,
                    logical_bounds: LogicalRect::new(
                        f64::from(rc.left),
                        f64::from(rc.top),
                        f64::from(pw),
                        f64::from(ph),
                    ),
                    physical_width: pw,
                    physical_height: ph,
                    dpi_scale: scale,
                });
            }
            BOOL(1)
        }
    }

    ensure_per_monitor_dpi_v2();
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    unsafe {
        let ptr = (&raw mut monitors) as isize;
        let _ = EnumDisplayMonitors(None, None, Some(enum_proc), LPARAM(ptr));
    }
    Ok(monitors)
}

pub fn list_windows() -> Result<Vec<WindowInfo>> {
    unsafe extern "system" fn enum_win_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let (list, fg_hwnd) = &mut *(lparam.0 as *mut (Vec<WindowInfo>, HWND));
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            let mut cloaked = 0_u32;
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            )
            .is_ok()
                && cloaked != 0
            {
                return BOOL(1);
            }
            let mut buf = [0_u16; 512];
            let len = GetWindowTextW(hwnd, &mut buf);
            if len <= 0 {
                return BOOL(1);
            }
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            let mut pid = 0_u32;
            GetWindowThreadProcessId(hwnd, Some(&raw mut pid));

            let minimized = IsIconic(hwnd).as_bool();
            let mut rect = RECT::default();
            if minimized {
                // Iconic windows report parked `(-32000, -32000)` via GetWindowRect; use normal placement instead.
                let mut wp: WINDOWPLACEMENT = zeroed();
                wp.length = size_of::<WINDOWPLACEMENT>() as u32;
                if GetWindowPlacement(hwnd, &raw mut wp).is_ok() {
                    rect = wp.rcNormalPosition;
                }
            } else {
                let dwm_ok = DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_EXTENDED_FRAME_BOUNDS,
                    (&raw mut rect).cast(),
                    size_of::<RECT>() as u32,
                )
                .is_ok();
                if !dwm_ok {
                    let _ = GetWindowRect(hwnd, &raw mut rect);
                }
            }
            let w = (rect.right - rect.left).max(0);
            let h = (rect.bottom - rect.top).max(0);
            if w == 0 || h == 0 {
                return BOOL(1);
            }

            let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let monitor_id = {
                let mut minfo: MONITORINFOEXW = zeroed();
                minfo.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
                GetMonitorInfoW(hmon, (&raw mut minfo.monitorInfo).cast())
                    .as_bool()
                    .then(|| utf16_slice_to_string(&minfo.szDevice))
            };

            let app_id = process_exe_name(pid).unwrap_or_else(|| format!("pid-{pid}"));
            list.push(WindowInfo {
                window_id: format_hwnd_id(hwnd.0 as isize),
                id_space: IdSpace::NativeWm,
                pid,
                app_id,
                title,
                focused: hwnd == *fg_hwnd,
                minimized,
                monitor_id,
                bounds: LogicalRect::new(
                    f64::from(rect.left),
                    f64::from(rect.top),
                    f64::from(w),
                    f64::from(h),
                ),
            });
            BOOL(1)
        }
    }

    ensure_per_monitor_dpi_v2();
    let fg = unsafe { GetForegroundWindow() };
    let windows: Vec<WindowInfo> = Vec::new();
    let mut ctx = (windows, fg);
    unsafe {
        let ptr = (&raw mut ctx) as isize;
        let _ = EnumWindows(Some(enum_win_proc), LPARAM(ptr));
    }
    Ok(ctx.0)
}

pub fn activate_window(window_id: &str) -> Result<()> {
    let hwnd = require_hwnd(window_id)?;
    check_uipi_for_hwnd(hwnd)?;
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
    Ok(())
}

pub fn move_window(window_id: &str, x: f64, y: f64) -> Result<()> {
    LogicalPoint::new(x, y).validate()?;
    let hwnd = require_hwnd(window_id)?;
    check_uipi_for_hwnd(hwnd)?;
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            x.round() as i32,
            y.round() as i32,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .map_err(|e| VisionError::Internal(format!("SetWindowPos move failed: {e}")))?;
    }
    Ok(())
}

pub fn resize_window(window_id: &str, width: f64, height: f64) -> Result<()> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(VisionError::InvalidCoordinates(
            "width and height must be positive finite numbers".into(),
        ));
    }
    let hwnd = require_hwnd(window_id)?;
    check_uipi_for_hwnd(hwnd)?;
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            width.round() as i32,
            height.round() as i32,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .map_err(|e| VisionError::Internal(format!("SetWindowPos resize failed: {e}")))?;
    }
    Ok(())
}

pub fn close_window(window_id: &str) -> Result<()> {
    let hwnd = require_hwnd(window_id)?;
    check_uipi_for_hwnd(hwnd)?;
    unsafe {
        PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0))
            .map_err(|e| VisionError::Internal(format!("PostMessageW(WM_CLOSE) failed: {e}")))?;
    }
    Ok(())
}

/// Captures a window (including occluded background windows via `PrintWindow(PW_RENDERFULLCONTENT)`)
/// or desktop/monitor/region via GDI `BitBlt` directly into a 100% RAM RGBA8 buffer.
pub fn capture_frame(target: &CaptureTarget) -> Result<CapturedFrame> {
    ensure_per_monitor_dpi_v2();

    match target {
        CaptureTarget::Window { window_id } => {
            let hwnd = require_hwnd(window_id)?;
            capture_hwnd_ram(hwnd)
        }
        CaptureTarget::Monitor { monitor_id } => {
            let mon = list_monitors()?
                .into_iter()
                .find(|m| m.id == *monitor_id)
                .ok_or_else(|| VisionError::NotFound(format!("monitor '{monitor_id}'")))?;
            capture_screen_rect(mon.logical_bounds, mon.dpi_scale)
        }
        CaptureTarget::Region { rect } => {
            rect.validate()?;
            capture_screen_rect(*rect, 1.0)
        }
        CaptureTarget::FullDesktop => {
            let (vx, vy, vw, vh) = virtual_screen_metrics();
            capture_screen_rect(
                LogicalRect::new(f64::from(vx), f64::from(vy), f64::from(vw), f64::from(vh)),
                1.0,
            )
        }
    }
}

/// Maximum RGBA buffer size allowed for a single GDI screen/window capture (256 MiB).
const MAX_GDI_CAPTURE_BYTES: u64 = 256 * 1024 * 1024;

struct ScreenDcGuard(HDC);
impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                let _ = ReleaseDC(None, self.0);
            }
        }
    }
}

struct CompatDcGuard(HDC);
impl Drop for CompatDcGuard {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct BitmapGuard(HBITMAP);
impl Drop for BitmapGuard {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0.0));
            }
        }
    }
}

struct SelectedObjectGuard {
    hdc: HDC,
    prev: HGDIOBJ,
}
impl Drop for SelectedObjectGuard {
    fn drop(&mut self) {
        if !self.hdc.0.is_null() && !self.prev.0.is_null() {
            unsafe {
                let _ = SelectObject(self.hdc, self.prev);
            }
        }
    }
}

fn validate_capture_dims(w: i32, h: i32) -> Result<(u32, u32)> {
    if w <= 0 || h <= 0 {
        return Err(VisionError::InvalidCoordinates(format!(
            "invalid capture dimensions {w}x{h}"
        )));
    }
    let bytes = (w as u64).saturating_mul(h as u64).saturating_mul(4);
    if bytes > MAX_GDI_CAPTURE_BYTES {
        return Err(VisionError::PayloadTooLarge(format!(
            "capture {w}x{h} ({bytes} bytes) exceeds {MAX_GDI_CAPTURE_BYTES} byte GDI safety cap"
        )));
    }
    Ok((w as u32, h as u32))
}

fn capture_hwnd_ram(hwnd: HWND) -> Result<CapturedFrame> {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            return Err(VisionError::InvalidInput(
                "cannot capture a minimized Windows HWND; restore/activate the window first".into(),
            ));
        }

        // Allocate the PrintWindow bitmap at full GetWindowRect dimensions (PrintWindow renders
        // from GetWindowRect origin including the ~7px invisible DWM resize border), then crop
        // precisely to DWMWA_EXTENDED_FRAME_BOUNDS so OCR/SoM coordinates have 0px border drift.
        let mut win_rect = RECT::default();
        GetWindowRect(hwnd, &raw mut win_rect)
            .map_err(|e| VisionError::WindowNotFound(format!("GetWindowRect failed: {e}")))?;
        let full_width = win_rect.right - win_rect.left;
        let full_height = win_rect.bottom - win_rect.top;
        let (uw, uh) = validate_capture_dims(full_width, full_height)?;

        let mut dwm_rect = win_rect;
        let has_dwm = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut dwm_rect).cast(),
            size_of::<RECT>() as u32,
        )
        .is_ok();

        let hdc_screen = ScreenDcGuard(GetDC(None));
        if hdc_screen.0.0.is_null() {
            return Err(VisionError::Internal(
                "GetDC(None) returned null HDC".into(),
            ));
        }
        let hdc_mem = CompatDcGuard(CreateCompatibleDC(hdc_screen.0));
        if hdc_mem.0.0.is_null() {
            return Err(VisionError::Internal(
                "CreateCompatibleDC returned null HDC".into(),
            ));
        }
        let hbmp = BitmapGuard(CreateCompatibleBitmap(
            hdc_screen.0,
            full_width,
            full_height,
        ));
        if hbmp.0.0.is_null() {
            return Err(VisionError::Internal(
                "CreateCompatibleBitmap returned null HBITMAP".into(),
            ));
        }

        // Scope SelectedObjectGuard so `hbmp` is cleanly deselected BEFORE `GetDIBits` (Win32 contract).
        {
            let prev = SelectObject(hdc_mem.0, HGDIOBJ(hbmp.0.0));
            if prev.0.is_null() {
                return Err(VisionError::Internal("SelectObject(hbmp) failed".into()));
            }
            let _sel = SelectedObjectGuard {
                hdc: hdc_mem.0,
                prev,
            };

            // PrintWindow with PW_RENDERFULLCONTENT captures occluded / DWM-composited windows in RAM.
            // Never silently fall back to screen BitBlt (which captures whatever occludes the window).
            if !PrintWindow(hwnd, hdc_mem.0, PW_RENDERFULLCONTENT).as_bool() {
                return Err(VisionError::Internal(
                    "PrintWindow(PW_RENDERFULLCONTENT) failed for target HWND".into(),
                ));
            }
        }

        let full_rgba = extract_dib_rgba(hdc_mem.0, hbmp.0, uw, uh)?;

        // Crop away invisible DWM shadow/resize borders when DWM bounds sit cleanly inside win_rect.
        let (rgba, out_width, out_height, final_rect) = if has_dwm
            && dwm_rect.left >= win_rect.left
            && dwm_rect.top >= win_rect.top
            && dwm_rect.right <= win_rect.right
            && dwm_rect.bottom <= win_rect.bottom
            && dwm_rect.right > dwm_rect.left
            && dwm_rect.bottom > dwm_rect.top
            && (dwm_rect.left != win_rect.left
                || dwm_rect.top != win_rect.top
                || dwm_rect.right != win_rect.right
                || dwm_rect.bottom != win_rect.bottom)
        {
            let ox = (dwm_rect.left - win_rect.left) as usize;
            let oy = (dwm_rect.top - win_rect.top) as usize;
            let cw = (dwm_rect.right - dwm_rect.left) as usize;
            let ch = (dwm_rect.bottom - dwm_rect.top) as usize;
            let mut cropped = Vec::with_capacity(cw * ch * 4);
            let stride = (uw as usize) * 4;
            for row in 0..ch {
                let start = (oy + row) * stride + ox * 4;
                let end = start + cw * 4;
                cropped.extend_from_slice(&full_rgba[start..end]);
            }
            (cropped, cw as u32, ch as u32, dwm_rect)
        } else {
            (full_rgba, uw, uh, win_rect)
        };

        let sha256 = sha256_hex(&rgba);
        let dpi = GetDpiForWindow(hwnd);
        let dpi_scale = if dpi > 0 {
            (f64::from(dpi) / 96.0).max(0.5)
        } else {
            1.0
        };
        let region = LogicalRect::new(
            f64::from(final_rect.left),
            f64::from(final_rect.top),
            f64::from(out_width),
            f64::from(out_height),
        );
        let transform = CaptureTransform::from_region(region, out_width, out_height, dpi_scale)?;
        Ok(CapturedFrame {
            width: out_width,
            height: out_height,
            rgba,
            transform,
            captured_at: Utc::now(),
            sha256,
        })
    }
}

fn capture_screen_rect(region: LogicalRect, dpi_scale: f64) -> Result<CapturedFrame> {
    let x = region.x.round() as i32;
    let y = region.y.round() as i32;
    let w = (region.width.round() as i32).max(1);
    let h = (region.height.round() as i32).max(1);
    let (uw, uh) = validate_capture_dims(w, h)?;

    unsafe {
        let hdc_screen = ScreenDcGuard(GetDC(None));
        if hdc_screen.0.0.is_null() {
            return Err(VisionError::Internal(
                "GetDC(None) returned null HDC".into(),
            ));
        }
        let hdc_mem = CompatDcGuard(CreateCompatibleDC(hdc_screen.0));
        if hdc_mem.0.0.is_null() {
            return Err(VisionError::Internal(
                "CreateCompatibleDC returned null HDC".into(),
            ));
        }
        let hbmp = BitmapGuard(CreateCompatibleBitmap(hdc_screen.0, w, h));
        if hbmp.0.0.is_null() {
            return Err(VisionError::Internal(
                "CreateCompatibleBitmap returned null HBITMAP".into(),
            ));
        }

        {
            let prev = SelectObject(hdc_mem.0, HGDIOBJ(hbmp.0.0));
            if prev.0.is_null() {
                return Err(VisionError::Internal("SelectObject(hbmp) failed".into()));
            }
            let _sel = SelectedObjectGuard {
                hdc: hdc_mem.0,
                prev,
            };
            BitBlt(hdc_mem.0, 0, 0, w, h, hdc_screen.0, x, y, SRCCOPY)
                .map_err(|e| VisionError::Internal(format!("BitBlt capture failed: {e}")))?;
        }

        let rgba = extract_dib_rgba(hdc_mem.0, hbmp.0, uw, uh)?;
        let sha256 = sha256_hex(&rgba);
        let transform = CaptureTransform::from_region(region, uw, uh, dpi_scale)?;
        Ok(CapturedFrame {
            width: uw,
            height: uh,
            rgba,
            transform,
            captured_at: Utc::now(),
            sha256,
        })
    }
}

unsafe fn extract_dib_rgba(
    hdc: HDC,
    hbmp: windows::Win32::Graphics::Gdi::HBITMAP,
    w: u32,
    h: u32,
) -> Result<Vec<u8>> {
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut buf = vec![0_u8; (w as usize) * (h as usize) * 4];
    let lines = unsafe {
        GetDIBits(
            hdc,
            hbmp,
            0,
            h,
            Some(buf.as_mut_ptr().cast()),
            &raw mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return Err(VisionError::Internal(
            "GetDIBits returned 0 scanlines".into(),
        ));
    }
    // Convert BGRA -> RGBA in place.
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }
    Ok(buf)
}

struct Win32ReleaseCallback;

impl InputReleaseCallback for Win32ReleaseCallback {
    fn release_mouse(&self, button: HeldMouseButton) {
        let up_flag = match button {
            HeldMouseButton::Left => MOUSEEVENTF_LEFTUP,
            HeldMouseButton::Right => MOUSEEVENTF_RIGHTUP,
            HeldMouseButton::Middle => MOUSEEVENTF_MIDDLEUP,
        };
        let _ = send_inputs(&[mouse_input(0, 0, 0, up_flag)]);
    }

    fn release_key(&self, key: &HeldKey) {
        if let Some(vk) = key_name_to_vk(&key.0) {
            let _ = send_inputs(&[vk_input(VIRTUAL_KEY(vk), true)]);
        }
    }
}

fn modifier_to_vk_and_name(m: Modifier) -> (VIRTUAL_KEY, &'static str) {
    match m {
        Modifier::Mod | Modifier::Ctrl => (VK_CONTROL, "ctrl"),
        Modifier::Shift => (VK_SHIFT, "shift"),
        Modifier::Alt => (VK_MENU, "alt"),
        Modifier::Super => (VK_LWIN, "super"),
    }
}

fn to_held_mouse_button(button: MouseButton) -> HeldMouseButton {
    match button {
        MouseButton::Left => HeldMouseButton::Left,
        MouseButton::Right => HeldMouseButton::Right,
        MouseButton::Middle => HeldMouseButton::Middle,
    }
}

pub fn click(
    point: LogicalPoint,
    button: MouseButton,
    kind: ClickKind,
    modifiers: &[Modifier],
) -> Result<()> {
    point.validate()?;
    check_uipi_for_foreground()?;
    let (vx, vy, vw, vh) = virtual_screen_metrics();
    let (nx, ny) = to_virtual_desktop_abs(point.x, point.y, vx, vy, vw, vh);
    let (down_flag, up_flag) = match button {
        MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    };
    let repeat = match kind {
        ClickKind::Single => 1,
        ClickKind::Double => 2,
        ClickKind::Triple => 3,
    };

    let guard = InputGuard::new(Arc::new(Win32ReleaseCallback));
    for &m in modifiers {
        let (vk, name) = modifier_to_vk_and_name(m);
        send_inputs(&[vk_input(vk, false)])?;
        guard.track_key_down(name);
    }

    send_inputs(&[mouse_input(
        nx,
        ny,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )])?;

    let held_btn = to_held_mouse_button(button);
    for _ in 0..repeat {
        send_inputs(&[mouse_input(0, 0, 0, down_flag)])?;
        guard.track_mouse_down(held_btn);
        send_inputs(&[mouse_input(0, 0, 0, up_flag)])?;
        guard.track_mouse_up(held_btn);
    }

    guard.release_all();
    Ok(())
}

pub fn drag(
    from: LogicalPoint,
    to: LogicalPoint,
    button: MouseButton,
    duration_ms: u64,
) -> Result<()> {
    from.validate()?;
    to.validate()?;
    check_uipi_for_foreground()?;
    let (vx, vy, vw, vh) = virtual_screen_metrics();
    let (down_flag, up_flag) = match button {
        MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    };
    let (sx, sy) = to_virtual_desktop_abs(from.x, from.y, vx, vy, vw, vh);
    let guard = InputGuard::new(Arc::new(Win32ReleaseCallback));
    let held_btn = to_held_mouse_button(button);

    send_inputs(&[
        mouse_input(
            sx,
            sy,
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        ),
        mouse_input(0, 0, 0, down_flag),
    ])?;
    guard.track_mouse_down(held_btn);

    let clamped_ms = duration_ms.min(10_000);
    let steps = (clamped_ms / 16).clamp(4, 60);
    let delay = Duration::from_millis((clamped_ms / steps).max(4));
    for i in 1..=steps {
        let t = (i as f64) / (steps as f64);
        let cx = from.x + (to.x - from.x) * t;
        let cy = from.y + (to.y - from.y) * t;
        let (nx, ny) = to_virtual_desktop_abs(cx, cy, vx, vy, vw, vh);
        send_inputs(&[mouse_input(
            nx,
            ny,
            0,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        )])?;
        std::thread::sleep(delay);
    }
    send_inputs(&[mouse_input(0, 0, 0, up_flag)])?;
    guard.track_mouse_up(held_btn);
    guard.release_all();
    Ok(())
}

pub fn move_cursor(point: LogicalPoint) -> Result<()> {
    point.validate()?;
    check_uipi_for_foreground()?;
    let (vx, vy, vw, vh) = virtual_screen_metrics();
    let (nx, ny) = to_virtual_desktop_abs(point.x, point.y, vx, vy, vw, vh);
    send_inputs(&[mouse_input(
        nx,
        ny,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )])
}

pub fn scroll(point: LogicalPoint, delta_x: f64, delta_y: f64) -> Result<()> {
    point.validate()?;
    check_uipi_for_foreground()?;
    let (vx, vy, vw, vh) = virtual_screen_metrics();
    let (nx, ny) = to_virtual_desktop_abs(point.x, point.y, vx, vy, vw, vh);
    let mut inputs = vec![mouse_input(
        nx,
        ny,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )];
    if delta_y.abs() > 0.0 {
        let wheel_delta = (-delta_y * 120.0).round() as i32;
        inputs.push(mouse_input(0, 0, wheel_delta as u32, MOUSEEVENTF_WHEEL));
    }
    if delta_x.abs() > 0.0 {
        let wheel_delta = (delta_x * 120.0).round() as i32;
        inputs.push(mouse_input(0, 0, wheel_delta as u32, MOUSEEVENTF_HWHEEL));
    }
    send_inputs(&inputs)
}

/// Lossless Unicode text typing via `SendInput` + `KEYEVENTF_UNICODE` (zero `SendKeys` bugs,
/// supports Bengali, CJK, Emoji, and surrogate pairs natively!).
pub fn type_text(text: &str) -> Result<()> {
    check_uipi_for_foreground()?;
    let mut inputs = Vec::with_capacity(text.len() * 2);
    for code_unit in text.encode_utf16() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: code_unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: code_unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    if inputs.is_empty() {
        return Ok(());
    }
    send_inputs(&inputs)
}

pub fn press_key(chord: &KeyChord) -> Result<()> {
    check_uipi_for_foreground()?;
    let vk = key_name_to_vk(&chord.key)
        .ok_or_else(|| VisionError::InvalidInput(format!("unsupported key '{}'", chord.key)))?;

    let guard = InputGuard::new(Arc::new(Win32ReleaseCallback));
    for &m in &chord.modifiers {
        let (mod_vk, name) = modifier_to_vk_and_name(m);
        send_inputs(&[vk_input(mod_vk, false)])?;
        guard.track_key_down(name);
    }
    send_inputs(&[vk_input(VIRTUAL_KEY(vk), false)])?;
    guard.track_key_down(&chord.key);
    send_inputs(&[vk_input(VIRTUAL_KEY(vk), true)])?;
    guard.track_key_up(&chord.key);
    guard.release_all();
    Ok(())
}

/// Checks if the foreground window runs elevated while this daemon does not, returning explicit
/// `ELEVATION_REQUIRED_UIPI` instead of silently dropping `SendInput` events.
fn check_uipi_for_foreground() -> Result<()> {
    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() {
        return Ok(());
    }
    check_uipi_for_hwnd(fg)
}

fn check_uipi_for_hwnd(hwnd: HWND) -> Result<()> {
    let mut target_pid = 0_u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&raw mut target_pid));
    }
    if target_pid == 0 {
        return Err(VisionError::WindowNotFound(
            "target HWND has no valid owning process (pid 0)".into(),
        ));
    }
    let self_elevated = is_current_process_elevated().unwrap_or(false);
    if self_elevated {
        return Ok(());
    }
    // Fail closed when target elevation cannot be queried (ERROR_ACCESS_DENIED on High-IL/SYSTEM/PPL).
    if is_pid_elevated(target_pid).unwrap_or(true) {
        return Err(VisionError::ElevationRequiredUipi {
            message: format!(
                "target window (pid {target_pid}) runs elevated or protected (UIPI) while daemon is non-elevated"
            ),
        });
    }
    Ok(())
}

fn is_current_process_elevated() -> Option<bool> {
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token).ok()?;
        let res = query_token_elevation(token);
        let _ = CloseHandle(token);
        res
    }
}

fn is_pid_elevated(pid: u32) -> Option<bool> {
    let access_denied = ERROR_ACCESS_DENIED.to_hresult();
    unsafe {
        let proc = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => h,
            Err(err) if err.code() == access_denied => return Some(true),
            Err(_) => return None,
        };
        let mut token = windows::Win32::Foundation::HANDLE::default();
        let res = match OpenProcessToken(proc, TOKEN_QUERY, &raw mut token) {
            Ok(()) => {
                let r = query_token_elevation(token);
                let _ = CloseHandle(token);
                r
            }
            Err(err) if err.code() == access_denied => Some(true),
            Err(_) => None,
        };
        let _ = CloseHandle(proc);
        res
    }
}

unsafe fn query_token_elevation(token: windows::Win32::Foundation::HANDLE) -> Option<bool> {
    let mut elev = TOKEN_ELEVATION::default();
    let mut ret_len = 0_u32;
    unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&raw mut elev).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &raw mut ret_len,
        )
        .ok()?;
    }
    Some(elev.TokenIsElevated != 0)
}

pub fn scan_start_menu_apps() -> Vec<AppInfo> {
    let mut dirs = Vec::new();
    if let Ok(pd) = std::env::var("ProgramData") {
        dirs.push(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        dirs.push(PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    let mut apps = Vec::new();
    for dir in dirs {
        collect_lnk_files(&dir, &mut apps);
    }
    apps.sort_by(|a, b| a.app_id.cmp(&b.app_id));
    apps.dedup_by(|a, b| a.app_id == b.app_id);

    // Enrich `running` and `pid` from currently open windows.
    if let Ok(windows) = list_windows() {
        for app in &mut apps {
            let app_lc = app.app_id.to_ascii_lowercase();
            if let Some(win) = windows.iter().find(|w| {
                let stem = w
                    .app_id
                    .strip_suffix(".exe")
                    .or_else(|| w.app_id.strip_suffix(".EXE"))
                    .unwrap_or(&w.app_id)
                    .to_ascii_lowercase();
                stem == app_lc || w.title.to_ascii_lowercase().contains(&app_lc)
            }) {
                app.running = true;
                if win.pid > 0 {
                    app.pid = Some(win.pid);
                }
            }
        }
    }
    apps
}

fn collect_lnk_files(dir: &PathBuf, out: &mut Vec<AppInfo>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_lnk_files(&p, out);
        } else if p
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
            && let Some(stem) = p.file_stem().and_then(OsStr::to_str)
        {
            out.push(AppInfo {
                app_id: stem.to_string(),
                name: stem.to_string(),
                running: false,
                pid: None,
                executable: Some(p.display().to_string()),
            });
        }
    }
}

pub async fn launch_allowlisted_app(app_id: &str, timeout_ms: u64) -> Result<WindowInfo> {
    let apps = tokio::task::spawn_blocking(scan_start_menu_apps)
        .await
        .map_err(|e| VisionError::Internal(format!("scan_start_menu_apps join: {e}")))?;
    let entry = apps
        .into_iter()
        .find(|a| a.app_id.eq_ignore_ascii_case(app_id))
        .ok_or_else(|| VisionError::LaunchRefusedNotAllowlisted(app_id.into()))?;
    let lnk = entry
        .executable
        .ok_or_else(|| VisionError::LaunchRefusedNotAllowlisted(app_id.into()))?;

    let existing: std::collections::HashSet<String> = tokio::task::spawn_blocking(list_windows)
        .await
        .ok()
        .and_then(std::result::Result::ok)
        .unwrap_or_default()
        .into_iter()
        .map(|w| w.window_id)
        .collect();

    let mut child = tokio::process::Command::new("explorer.exe")
        .arg(&lnk)
        .spawn()
        .map_err(|e| VisionError::Internal(format!("failed launching '{}': {e}", entry.app_id)))?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });

    let start = Instant::now();
    let deadline = Duration::from_millis(timeout_ms.clamp(500, 60_000));
    let app_lc = entry.app_id.to_ascii_lowercase();
    while start.elapsed() < deadline {
        if let Ok(Ok(wins)) = tokio::task::spawn_blocking(list_windows).await {
            if let Some(new_win) = wins
                .iter()
                .find(|w| !existing.contains(&w.window_id))
                .cloned()
            {
                return Ok(new_win);
            }
            if start.elapsed() >= Duration::from_millis(600)
                && let Some(focused_match) = wins.into_iter().find(|w| {
                    w.focused
                        && (w.app_id.to_ascii_lowercase().contains(&app_lc)
                            || w.title.to_ascii_lowercase().contains(&app_lc))
                })
            {
                return Ok(focused_match);
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    Err(VisionError::LaunchTimeout(format!(
        "launched '{}' but no new window appeared within {}ms",
        entry.app_id, timeout_ms
    )))
}

/// Returns true when the clipboard carries a password-manager concealment marker registered
/// via `RegisterClipboardFormatA`:
/// - `ExcludeClipboardContentFromMonitorProcessing`: presence always marks content concealed.
/// - `CanIncludeInClipboardHistory`: per Microsoft's Cloud Clipboard spec this is a `DWORD`
///   where `0` disallows history (concealed) and `1` allows history (not concealed).
///
/// Only the marker format/flag is inspected; clipboard text/image bytes are never copied.
pub fn clipboard_has_concealed_marker() -> bool {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
        RegisterClipboardFormatA,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    unsafe {
        let exclude_fmt = RegisterClipboardFormatA(PCSTR(
            c"ExcludeClipboardContentFromMonitorProcessing"
                .as_ptr()
                .cast(),
        ));
        let history_fmt =
            RegisterClipboardFormatA(PCSTR(c"CanIncludeInClipboardHistory".as_ptr().cast()));
        if exclude_fmt == 0 && history_fmt == 0 {
            return false;
        }
        if OpenClipboard(None).is_err() {
            return false;
        }

        let mut concealed = false;
        if exclude_fmt != 0 && IsClipboardFormatAvailable(exclude_fmt).is_ok() {
            concealed = true;
        } else if history_fmt != 0 && IsClipboardFormatAvailable(history_fmt).is_ok() {
            if let Ok(handle) = GetClipboardData(history_fmt) {
                let hmem = HGLOBAL(handle.0);
                let size = GlobalSize(hmem);
                if size >= std::mem::size_of::<u32>() {
                    let ptr = GlobalLock(hmem);
                    if ptr.is_null() {
                        concealed = true;
                    } else {
                        let dword = std::ptr::read_unaligned(ptr.cast::<u32>());
                        let _ = GlobalUnlock(hmem);
                        concealed = dword == 0;
                    }
                } else {
                    concealed = true;
                }
            } else {
                concealed = true;
            }
        }

        let _ = CloseClipboard();
        concealed
    }
}

pub fn read_clipboard(max_bytes: usize) -> Result<ClipboardContent> {
    let mut cb = arboard::Clipboard::new()
        .map_err(|e| VisionError::UnsupportedCapability(format!("clipboard unavailable: {e}")))?;
    match cb.get_text() {
        Ok(text) => {
            if text.is_empty() {
                Ok(ClipboardContent::Empty)
            } else if text.len() > max_bytes {
                Err(VisionError::PayloadTooLarge(format!(
                    "clipboard {} bytes exceeds max {}",
                    text.len(),
                    max_bytes
                )))
            } else {
                Ok(ClipboardContent::Text { text })
            }
        }
        Err(arboard::Error::ContentNotAvailable) => Ok(ClipboardContent::Empty),
        Err(e) => Err(VisionError::Internal(format!("clipboard read failed: {e}"))),
    }
}

pub fn write_clipboard(text: &str) -> Result<()> {
    let mut cb = arboard::Clipboard::new()
        .map_err(|e| VisionError::UnsupportedCapability(format!("clipboard unavailable: {e}")))?;
    cb.set_text(text.to_string())
        .map_err(|e| VisionError::Internal(format!("clipboard write failed: {e}")))
}

fn require_hwnd(window_id: &str) -> Result<HWND> {
    let raw = parse_hwnd_id(window_id)
        .ok_or_else(|| VisionError::WindowNotFound(format!("invalid HWND '{window_id}'")))?;
    Ok(HWND(raw as *mut core::ffi::c_void))
}

fn virtual_screen_metrics() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    }
}

fn mouse_input(
    dx: i32,
    dy: i32,
    mouse_data: u32,
    flags: windows::Win32::UI::Input::KeyboardAndMouse::MOUSE_EVENT_FLAGS,
) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn vk_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS::default()
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_inputs(inputs: &[INPUT]) -> Result<()> {
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(VisionError::Internal(format!(
            "SendInput dispatched {sent}/{} events (blocked by UIPI or desktop lock)",
            inputs.len()
        )));
    }
    Ok(())
}

fn process_exe_name(pid: u32) -> Option<String> {
    unsafe {
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0_u16; 260];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            proc,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &raw mut len,
        )
        .is_ok();
        let _ = CloseHandle(proc);
        if !ok {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        PathBuf::from(full)
            .file_name()
            .and_then(OsStr::to_str)
            .map(String::from)
    }
}

fn utf16_slice_to_string(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..end])
}
