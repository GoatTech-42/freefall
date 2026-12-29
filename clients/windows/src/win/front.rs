//! Which window has the keyboard, and handing it to another program's window
//! (`crate::front` picks which).

use std::time::{Duration, Instant};

use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, IsWindow, SetForegroundWindow};

use super::probe;
use crate::front;

/// How long Windows gets to change the window in front.
const CHANGE: Duration = Duration::from_millis(500);

/// The window in front, unless it is one of this process.
pub fn other() -> Option<isize> {
    // SAFETY: a plain query; null when no window is in front.
    let h = unsafe { GetForegroundWindow() };
    (!h.0.is_null() && !ours()).then_some(h.0 as isize)
}

/// A window of this process has the keyboard.
pub fn ours() -> bool {
    // SAFETY: a plain query; null gives pid 0.
    probe::pid_of(unsafe { GetForegroundWindow() }) == std::process::id()
}

/// When a window of this process is in front: put `window` there (while it
/// still exists), else the one right behind. False: ours stayed.
pub fn give_back(window: Option<isize>) -> bool {
    if !ours() {
        return true;
    }
    // SAFETY: a plain query on a handle that may be stale.
    let kept = window.filter(|h| unsafe { IsWindow(Some(probe::hwnd(*h))) }.as_bool());
    let Some(next) = kept.or_else(|| front::behind(&probe::raw_windows(), std::process::id())) else {
        return false;
    };
    // SAFETY: allowed for the process in front, which this is.
    let _ = unsafe { SetForegroundWindow(probe::hwnd(next)) };
    let end = Instant::now() + CHANGE;
    while ours() {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}
