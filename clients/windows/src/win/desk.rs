//! What `crate::desk` decides from: the desktop that gets the input and
//! whether the session is locked. Plain queries, so there is no window or
//! message loop to keep for a notification.

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTS_SESSIONSTATE_UNLOCK, WTSFreeMemory, WTSINFOEXW,
    WTSQuerySessionInformationW, WTSSessionInfoEx,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetThreadDesktop, GetUserObjectInformationW, HDESK,
    OpenInputDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::core::PWSTR;

fn name(desk: HDESK) -> Option<String> {
    let mut buf = [0u16; 128];
    let mut len = 0u32;
    // SAFETY: a live desktop handle and a buffer of the size passed.
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr().cast()),
            size_of_val(&buf) as u32,
            Some(&mut len),
        )
    }
    .ok()?;
    let n = buf.iter().position(|c| *c == 0)?;
    Some(String::from_utf16_lossy(&buf[..n]))
}

fn front() -> Option<String> {
    // SAFETY: opened to read its name only, and closed again.
    unsafe {
        let desk = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS).ok()?;
        let name = name(desk);
        let _ = CloseDesktop(desk);
        name
    }
}

/// The desktop of this program, `Default` in any ordinary session.
fn ours() -> String {
    // SAFETY: this thread's own desktop; the handle is not ours to close.
    unsafe { GetThreadDesktop(GetCurrentThreadId()) }
        .ok()
        .and_then(name)
        .unwrap_or_else(|| "Default".into())
}

fn locked() -> Option<bool> {
    let mut buf = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: Windows allocates the answer; it is read only when it is large
    // enough and of the level asked for, and freed once.
    unsafe {
        WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut buf, &mut bytes).ok()?;
        if buf.is_null() {
            return None;
        }
        let info = buf.0 as *const WTSINFOEXW;
        let flags = (bytes as usize >= size_of::<WTSINFOEXW>() && (*info).Level == 1)
            .then(|| (*info).Data.WTSInfoExLevel1.SessionFlags as u32);
        WTSFreeMemory(buf.0.cast());
        match flags? {
            WTS_SESSIONSTATE_LOCK => Some(true),
            WTS_SESSIONSTATE_UNLOCK => Some(false),
            _ => None,
        }
    }
}

/// Why the screen is not the user's desktop now (`crate::desk::away`).
pub fn away() -> Option<&'static str> {
    crate::desk::away(locked(), &ours(), front().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_program_can_read_its_own_desktop() {
        assert!(!ours().is_empty());
    }
}
