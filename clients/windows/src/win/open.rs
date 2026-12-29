//! `open` lines in Drive mode: an app by name (`notepad`, `calculator`),
//! a folder or file that exists, or a web address, through the Windows
//! shell (ShellExecuteExW). Only the name is passed: never arguments.

use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, w};

use crate::winlist;

/// An `open` line: what every other line is checked for first.
pub fn open_line(name: &str) -> Result<String, String> {
    crate::desk::may_open(super::desk::away(), super::probe::front_outranked())?;
    open(name)
}

/// Open `name`; Ok says how, for the command result.
pub fn open(name: &str) -> Result<String, String> {
    let target = winlist::open_target(name)?;
    let wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("open"),
        lpFile: PCWSTR(wide.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `info` and the string it points to live across the call.
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| format!("open_failed: Windows could not open {name:?}: {e}"))?;
    Ok("shell-open".into())
}
