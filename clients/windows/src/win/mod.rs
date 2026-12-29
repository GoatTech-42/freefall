//! The real Windows backends. Compiled on Windows only; every decision they
//! make lives in the OS-neutral modules next to this one, tested on any OS.

pub mod at_point;
pub mod audio;
pub mod ax;
pub mod capture;
pub mod desk;
pub mod displays;
pub mod front;
pub mod input;
pub mod jpeg;
pub mod monitor;
pub mod open;
pub mod paint;
pub mod probe;
pub mod secrets;
use freefall_client_core::backend::Backends;
use freefall_client_core::privacy::TargetBinding;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoIncrementMTAUsage, CoInitializeEx};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

use crate::frame::{self, ConsentDenial, Hive};
use crate::winlist;

/// Once per process, on the thread that runs the session: per-monitor DPI
/// awareness (every coordinate is a physical pixel) and a COM apartment.
pub fn init() -> Result<(), String> {
    // SAFETY: process-wide settings, called before any window or COM object.
    unsafe {
        // Fails when already set (by a manifest): fine either way.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() {
            return Err(format!("COM: {}", windows::core::Error::from(hr)));
        }
        // The apartment must outlive this thread. windows-rs keeps the WinRT
        // factories it has used for the whole process, and the apartment
        // ends with the last thread that initialized it: the next thread to
        // call through one of them then crashes (an access violation in the
        // second end-to-end test, each on a thread of its own). A usage count
        // that is never given back keeps the apartment for the process.
        let _ = CoIncrementMTAUsage();
    }
    Ok(())
}

/// The string `Value` of `root\key` (a ConsentStore entry), or None when
/// it is missing, not a string or unreadable.
fn read_reg_sz(root: HKEY, key: &str) -> Option<String> {
    let key: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = [0u16; 64];
    let mut len = (buf.len() * 2) as u32;
    // SAFETY: a NUL-terminated key name and a stack buffer of `len` bytes.
    unsafe {
        RegGetValueW(
            root,
            windows::core::PCWSTR(key.as_ptr()),
            windows::core::w!("Value"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    }
    .ok()
    .ok()?;
    let n = (len as usize / 2).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').to_string())
}

/// The DWORD `value_name` of `root\key` (an AppPrivacy policy), or None
/// when it is missing, not a DWORD or unreadable.
fn read_reg_dword(root: HKEY, key: &str, value_name: &str) -> Option<u32> {
    let key: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
    let val: Vec<u16> = value_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut data = 0u32;
    let mut len = std::mem::size_of::<u32>() as u32;
    // SAFETY: NUL-terminated key/value names and a local u32 destination.
    unsafe {
        RegGetValueW(
            root,
            windows::core::PCWSTR(key.as_ptr()),
            windows::core::PCWSTR(val.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut len),
        )
    }
    .ok()
    .ok()?;
    Some(data)
}

/// Why Windows denies `capability` for this process, if it does: see
/// `frame::consent_status` for every place that is read. A missing or
/// unreadable value is Windows' default, which allows.
pub fn consent_status(capability: &str) -> Result<(), ConsentDenial> {
    let root = |hive: Hive| match hive {
        Hive::Machine => HKEY_LOCAL_MACHINE,
        Hive::User => HKEY_CURRENT_USER,
    };
    let exe = std::env::current_exe().ok().map(|p| p.to_string_lossy().into_owned());
    frame::consent_status(
        capability,
        exe.as_deref(),
        |hive, key| read_reg_sz(root(hive), key),
        |hive, key, name| read_reg_dword(root(hive), key, name),
    )
}

/// The app instance for `--private NAME`: the process of the topmost visible
/// window whose executable is NAME.exe (a Store app's through its frame).
/// When none matches, the error lists the windows that were considered.
pub fn find_target(name: &str) -> Result<TargetBinding, String> {
    winlist::find_target_in(
        &probe::raw_windows(),
        name,
        &probe::memo_start_time(),
        &probe::image_path,
        &probe::title,
    )
}

/// File Explorer for `--private explorer` in Background and Drive: the
/// explorer.exe process that owns the topmost folder window, which is not the
/// shell's process when folder windows run in a separate process.
pub fn find_folder_target() -> Option<TargetBinding> {
    let pid = crate::launch::folder_owner(&probe::raw_windows(), &probe::image_path)?;
    Some(TargetBinding {
        pid,
        start_time: probe::start_time(pid)?,
    })
}

/// Spawn `cmd` without handing it this process's own standard handles.
/// Rust's `Command` lets the child inherit every inheritable handle, so an
/// app Background opened (Notepad) held the pipe a script reads this client's
/// output from, and the script waited until the user closed Notepad (real-set
/// run, e2e host backend). They are made non-inheritable for the spawn only.
pub fn spawn_alone(cmd: &mut std::process::Command) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{
        GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation,
    };
    let raws = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    let mut cleared = Vec::new();
    for raw in raws {
        let h = HANDLE(raw);
        if raw.is_null() || h.is_invalid() {
            continue;
        }
        let mut flags = 0u32;
        // SAFETY: this process's own standard handles; only their inherit
        // flag changes, and it is put back below.
        let inherits = unsafe { GetHandleInformation(h, &mut flags) }.is_ok() && flags & HANDLE_FLAG_INHERIT.0 != 0;
        if inherits && unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)) }.is_ok() {
            cleared.push(h);
        }
    }
    let spawned = cmd.spawn().map(drop);
    for h in cleared {
        // SAFETY: as above.
        let _ = unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) };
    }
    spawned
}

/// Capture, UI Automation, input and the process probe. `target` is the
/// bound instance in Private mode; None for full screen.
pub fn backends(target: Option<TargetBinding>, background: bool) -> Result<Backends, String> {
    let task = input::SharedTask::default();
    Ok(Backends {
        capture: Box::new(capture::WinCapture::new(target)?),
        ax: Box::new(ax::WinAx::new(background, task.clone())?),
        input: Box::new(input::WinInput::new(task)),
        probe: Box::new(probe::WinProbe),
    })
}
