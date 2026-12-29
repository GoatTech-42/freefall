//! The connected monitors and their names. Numbers are given in
//! [`crate::displays`].

use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW,
};
use windows::Win32::UI::WindowsAndMessaging::{EDD_GET_DEVICE_INTERFACE_NAME, MONITORINFOF_PRIMARY};
use windows::core::{BOOL, PCWSTR};

use crate::displays::{Display, Displays, Found};

unsafe extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the &mut Vec<Found> passed below.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<Found>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: a monitor handle from the enumeration and a sized struct, which
    // starts with the plain one.
    if !unsafe { GetMonitorInfoW(m, (&raw mut info).cast::<MONITORINFO>()) }.as_bool() {
        return BOOL(0); // the screens are changing: the whole list fails
    }
    let r = info.monitorInfo.rcMonitor;
    out.push(Found {
        handle: m.0 as isize,
        device: text(&info.szDevice),
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        rect: [r.left, r.top, r.right, r.bottom],
    });
    BOOL(1)
}

fn text(buf: &[u16]) -> String {
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// Every connected monitor; None when Windows could not tell about each.
pub fn found() -> Option<Vec<Found>> {
    let mut out: Vec<Found> = Vec::new();
    // SAFETY: the callback only pushes into `out`, which outlives the call.
    let all = unsafe { EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut out as *mut _ as isize)) };
    all.as_bool().then_some(out)
}

/// The screen on an adapter output: its device path, which names the monitor
/// and the port it is on.
pub fn screen(device: &str) -> Option<String> {
    let wide: Vec<u16> = device.encode_utf16().chain([0]).collect();
    let mut d = DISPLAY_DEVICEW {
        cb: size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    // SAFETY: a NUL-terminated name and a sized out struct.
    let ok = unsafe { EnumDisplayDevicesW(PCWSTR(wide.as_ptr()), 0, &mut d, EDD_GET_DEVICE_INTERFACE_NAME) };
    ok.as_bool().then(|| text(&d.DeviceID)).filter(|id| !id.is_empty())
}

/// The names on the monitors' labels, by adapter output.
fn names() -> Vec<(String, String)> {
    let (mut paths, mut modes) = (0u32, 0u32);
    // SAFETY: out pointers and buffers of the sizes Windows just asked for;
    // each request packet says its own size and type.
    unsafe {
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut path = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut paths,
            path.as_mut_ptr(),
            &mut modes,
            mode.as_mut_ptr(),
            None,
        ) != ERROR_SUCCESS
        {
            return Vec::new();
        }
        path.truncate(paths as usize);
        path.iter()
            .filter_map(|p| {
                let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                        size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                        adapterId: p.sourceInfo.adapterId,
                        id: p.sourceInfo.id,
                    },
                    ..Default::default()
                };
                let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                    header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                        size: size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                        adapterId: p.targetInfo.adapterId,
                        id: p.targetInfo.id,
                    },
                    ..Default::default()
                };
                let told = DisplayConfigGetDeviceInfo((&raw mut source).cast()) == 0
                    && DisplayConfigGetDeviceInfo((&raw mut target).cast()) == 0;
                told.then(|| (text(&source.viewGdiDeviceName), text(&target.monitorFriendlyDeviceName)))
            })
            .collect()
    }
}

/// The displays to choose from, numbered as a run started now would number
/// them. The process must be per-monitor DPI aware by now ([`super::init`]
/// or a window library): a scaled screen reports a smaller size otherwise.
pub fn list() -> Result<Vec<Display>, String> {
    let mut displays = Displays::default();
    displays.update(found(), &screen);
    let names = names();
    let list: Vec<Display> = displays
        .connected()
        .map(|(id, f)| {
            // A built-in screen often has no name; two screens that show the
            // same picture share one output, and the first one's name stands.
            let name = names.iter().find(|(d, _)| *d == f.device).map(|(_, n)| n.clone());
            Display::new(id, f, name, displays.screen(id))
        })
        .collect();
    if list.is_empty() {
        return Err("Windows listed no display. Connect or turn on a screen, then try again".into());
    }
    Ok(list)
}
