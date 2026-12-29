//! A window's own pixels without a capture item. Windows refuses one for some
//! menus, drop-down lists and dialogs. `PrintWindow` has the window drawn into
//! a bitmap of its own, so nothing beside, under or over it is ever in the
//! picture. Used only for such a window next to the app's captured main
//! window, whose yellow border shows that the app is being shared.

use std::ffi::c_void;
use std::sync::{Mutex, PoisonError, mpsc};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    GdiFlush, HBITMAP, HDC, MONITOR_DEFAULTTONEAREST, MonitorFromWindow, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowDisplayAffinity, GetWindowRect, PW_RENDERFULLCONTENT, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WDA_NONE,
    WM_NULL,
};

use super::probe;
use crate::frame::{self, Bgra, Drawing};

/// How long a window may take to answer before it is asked to draw itself.
const ANSWER_MS: u32 = 500;
/// How long it may take to draw. `PrintWindow` has no limit of its own, so it
/// runs on a thread of its own, one for a window (`frame::Drawing`).
const DRAW: Duration = Duration::from_secs(1);
static DRAWING: Mutex<Drawing> = Mutex::new(Drawing::new());

fn drawing<T>(with: impl FnOnce(&mut Drawing) -> T) -> T {
    with(&mut DRAWING.lock().unwrap_or_else(PoisonError::into_inner))
}

struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: both are ours. The context goes first, so the bitmap is no
        // longer selected when it is deleted.
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

/// The app lets this window be captured (`SetWindowDisplayAffinity`). Windows
/// keeps such a window out of screen captures, not out of `PrintWindow`, so it
/// is asked first. No answer is a no.
fn may_be_shown(h: HWND) -> bool {
    let mut affinity = u32::MAX;
    // SAFETY: a plain query on a window handle with an out parameter.
    unsafe { GetWindowDisplayAffinity(h, &mut affinity) }.is_ok() && affinity == WDA_NONE.0
}

/// Windows shows the window at the size it draws itself. An app that knows
/// nothing of display scaling is enlarged on screen but draws small, and then
/// the picture and the screen do not match.
fn drawn_as_shown(h: HWND) -> bool {
    let (mut x, mut y) = (0u32, 0u32);
    // SAFETY: plain queries on a window handle with out parameters.
    unsafe {
        let monitor = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_ok() && GetDpiForWindow(h) == x
    }
}

/// The window's pixels inside `rect` (its visible bounds, global pixels), or
/// why there are none; it stays black then, as before.
pub fn window(hwnd: isize, rect: [f64; 4]) -> Result<Bgra, String> {
    let h = probe::hwnd(hwnd);
    if !may_be_shown(h) {
        return Err("its app keeps it out of pictures".into());
    }
    if !drawn_as_shown(h) {
        return Err("it is drawn at another scale than it is shown".into());
    }
    drawing(|d| d.begin(hwnd))?;
    let (tx, rx) = mpsc::channel();
    let started = std::thread::Builder::new().spawn(move || {
        let img = draw(probe::hwnd(hwnd), rect);
        drawing(|d| d.end(hwnd));
        let _ = tx.send(img);
    });
    if started.is_err() {
        drawing(|d| d.end(hwnd));
        return Err("no thread to draw it on".into());
    }
    let img = rx
        .recv_timeout(DRAW)
        .unwrap_or_else(|_| Err("it took too long to draw itself".into()))?;
    if img.is_black() {
        return Err("it drew nothing".into());
    }
    Ok(img)
}

fn draw(h: HWND, rect: [f64; 4]) -> Result<Bgra, String> {
    // SAFETY: plain calls on a window handle, which fail when it is stale; the
    // bitmap is only read while `canvas` keeps it alive.
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).map_err(|e| format!("window bounds: {}", e.message()))?;
        let (width, height) = (r.right - r.left, r.bottom - r.top);
        if !frame::has_pixels(width, height) {
            return Err("it has no size".into());
        }
        if SendMessageTimeoutW(h, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, ANSWER_MS, None).0 == 0 {
            return Err("it does not answer".into());
        }
        let mut canvas = Canvas {
            dc: CreateCompatibleDC(None),
            bitmap: HBITMAP::default(),
        };
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top row first
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        canvas.bitmap = CreateDIBSection(Some(canvas.dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            .map_err(|e| format!("bitmap: {}", e.message()))?;
        if bits.is_null() {
            return Err("bitmap: no memory".into());
        }
        SelectObject(canvas.dc, canvas.bitmap.into());
        if !PrintWindow(h, canvas.dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() {
            return Err("it did not draw itself".into());
        }
        let _ = GdiFlush();
        let row = width as usize * 4;
        let pixels = std::slice::from_raw_parts(bits as *const u8, row * height as usize);
        let img = Bgra::from_rows(width as u32, height as u32, row, pixels)?;
        // The outer bounds include an invisible resize border.
        frame::crop(&img, [r.left as f64, r.top as f64], rect)
    }
}
