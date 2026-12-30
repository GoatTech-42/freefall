//! Captured pixels to the frame that is sent, pure: D3D11 readback rows to a
//! packed BGRA image, the full-screen crop, the Private-mode composite (only
//! the target's own window captures on black, nothing else), downscaling,
//! and the 24-bit BGR rows the JPEG encoder takes.

use std::time::Duration;

/// Packed 8-bit BGRA, `width * 4` bytes per row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bgra {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Limit the longer edge before encoding. A second resize by the model
/// can put its pixel coordinates in a different space than the sent frame
/// (and the brain refuses frames over 16 MP).
pub const MAX_EDGE: u32 = 1920;

/// Scale down until neither edge is over `max_edge` (box filter, aspect kept).
pub fn fit(src: Bgra, max_edge: u32) -> Bgra {
    let edge = max_edge.max(1);
    if src.height <= src.width.max(edge) || src.width == 0 {
        return downscale(src, edge);
    }
    // Fix the height directly. A narrow crop may already be one pixel wide.
    let width = ((src.width as u64 * edge as u64) / src.height as u64).max(1) as u32;
    resize(src, width, edge)
}

/// Whether a captured frame's content size has pixels to read. Windows
/// Graphics Capture sends 0x0 (or negative) sizes while a window is
/// minimized or being resized; such a frame is skipped.
pub fn has_pixels(width: i32, height: i32) -> bool {
    width > 0 && height > 0
}

impl Bgra {
    pub fn black(width: u32, height: u32) -> Bgra {
        let mut data = vec![0u8; width as usize * height as usize * 4];
        for px in data.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Bgra { width, height, data }
    }

    /// Rows of a mapped staging texture (`row_pitch` bytes apart, padded).
    pub fn from_rows(width: u32, height: u32, row_pitch: usize, src: &[u8]) -> Result<Bgra, String> {
        let row = width as usize * 4;
        if row_pitch < row || src.len() < row_pitch * (height as usize).saturating_sub(1) + row {
            return Err("capture: short texture readback".into());
        }
        let mut data = Vec::with_capacity(row * height as usize);
        for y in 0..height as usize {
            data.extend_from_slice(&src[y * row_pitch..y * row_pitch + row]);
        }
        Ok(Bgra { width, height, data })
    }

    /// Not one pixel of any color: nothing was drawn. Alpha does not count.
    pub fn is_black(&self) -> bool {
        self.data.chunks_exact(4).all(|px| px[..3] == [0, 0, 0])
    }

    /// 24-bit BGR rows (GUID_WICPixelFormat24bppBGR), each padded to 4 bytes,
    /// with their stride. They are packed into the frame's own memory: a
    /// second full frame of it is not needed.
    pub fn into_bgr24(mut self) -> (u32, Vec<u8>) {
        let width = self.width as usize;
        let stride = (width * 3).div_ceil(4) * 4;
        for y in 0..self.height as usize {
            // A padded row is never longer than width * 4, so going forward
            // no pixel is written over before it is read.
            for x in 0..width {
                let s = (y * width + x) * 4;
                self.data.copy_within(s..s + 3, y * stride + x * 3);
            }
            self.data[y * stride + width * 3..(y + 1) * stride].fill(0);
        }
        self.data.truncate(stride * self.height as usize);
        (stride as u32, self.data)
    }

    fn px(&self, x: u32, y: u32) -> &[u8] {
        let i = (y as usize * self.width as usize + x as usize) * 4;
        &self.data[i..i + 4]
    }
}

/// A capture's buffers keep the size they were made with. A frame whose
/// content (`[width, height]`) is larger than they are holds only the part
/// that fits: the window grew since.
pub fn cut_off(content: [i32; 2], buffers: [i32; 2]) -> bool {
    content[0] > buffers[0] || content[1] > buffers[1]
}

fn clamp_rect(r: [f64; 4], w: u32, h: u32) -> Option<[u32; 4]> {
    let x0 = r[0].floor().max(0.0) as i64;
    let y0 = r[1].floor().max(0.0) as i64;
    let x1 = ((r[0] + r[2]).ceil() as i64).min(w as i64);
    let y1 = ((r[1] + r[3]).ceil() as i64).min(h as i64);
    (x1 > x0 && y1 > y0).then_some([x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32])
}

/// The part of `src` (whose top-left pixel is at global `origin`) inside
/// `region` (global pixels).
pub fn crop(src: &Bgra, origin: [f64; 2], region: [f64; 4]) -> Result<Bgra, String> {
    let local = [region[0] - origin[0], region[1] - origin[1], region[2], region[3]];
    let [x, y, w, h] = clamp_rect(local, src.width, src.height).ok_or("capture: region outside the display")?;
    let mut data = Vec::with_capacity(w as usize * h as usize * 4);
    for row in y..y + h {
        let start = (row as usize * src.width as usize + x as usize) * 4;
        data.extend_from_slice(&src.data[start..start + w as usize * 4]);
    }
    Ok(Bgra {
        width: w,
        height: h,
        data,
    })
}

/// One captured window of the target: its pixels and where they sit
/// (global pixels, top-left), and the parts of it the plan keeps.
pub struct Layer<'a> {
    pub image: &'a Bgra,
    pub origin: [f64; 2],
    pub keep: [f64; 4],
}

/// What reading one window of the target gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowRead {
    /// Its pixels.
    Pixels(Bgra),
    /// Read, but its pixels must be dropped (it changed owner meanwhile).
    Dropped,
    /// Windows refused a capture item for it (the error).
    Refused(String),
}

/// Private mode: read each wanted window of the target with `read`, in
/// paint order: its pixels, or `None` for a window Windows refused a capture
/// item for or whose pixels were dropped (it changed owner). On Windows 10 a
/// secondary window (a menu, a list, a helper window) can refuse it with
/// 0x80070057, and one such window used to fail every frame (public #2538).
/// Such a window is asked to draw itself (`win::paint`); one that does not
/// is not left out: it is drawn black at its place in the
/// paint order (`composite_windows`), so nothing it covers shows through and
/// the frame never shows what is not on screen. The frame still
/// fails with the refusal when the refused window is `main` (the target's
/// largest window: a frame without it would show the model nearly nothing)
/// or when no window was read. Any other error from `read` (a frame that
/// could not be read, a lost device) fails the frame at once, as before.
pub fn read_windows<W: Copy + PartialEq>(
    wanted: &[W],
    main: Option<W>,
    mut read: impl FnMut(W) -> Result<WindowRead, String>,
) -> Result<Vec<(W, Option<Bgra>)>, String> {
    let mut images = Vec::new();
    let mut first_refusal = None;
    for &w in wanted {
        match read(w)? {
            WindowRead::Pixels(img) => images.push((w, Some(img))),
            WindowRead::Dropped => images.push((w, None)),
            WindowRead::Refused(e) => {
                if Some(w) == main {
                    return Err(e);
                }
                first_refusal.get_or_insert(e);
                images.push((w, None));
            }
        }
    }
    match first_refusal {
        Some(e) if images.iter().all(|(_, img)| img.is_none()) => Err(e),
        _ => Ok(images),
    }
}

/// Private mode: the frame of `region` from the target's windows `read` by
/// `read_windows`, each kept part of `parts` (window, its rect, the part of
/// it kept; global pixels, paint order, bottom first) painted from its own
/// capture. A window read as `None` (refused, or dropped) is painted black
/// over its part, in its place in the paint order, so the windows under it
/// never show there. A window not in `read` is not painted.
pub fn composite_windows<W: PartialEq>(
    region: [f64; 4],
    parts: &[(W, [f64; 4], [f64; 4])],
    read: &[(W, Option<Bgra>)],
) -> Bgra {
    let found = |w: &W| read.iter().find(|(r, _)| r == w).map(|(_, img)| img);
    let blacks: Vec<Option<Bgra>> = parts
        .iter()
        .map(|(w, rect, _)| {
            matches!(found(w), Some(None))
                .then(|| Bgra::black(rect[2].round().max(1.0) as u32, rect[3].round().max(1.0) as u32))
        })
        .collect();
    let layers: Vec<Layer> = parts
        .iter()
        .zip(&blacks)
        .filter_map(|((w, rect, part), black)| {
            let image = match found(w)? {
                Some(img) => img,
                None => black.as_ref()?,
            };
            Some(Layer {
                image,
                origin: [rect[0], rect[1]],
                keep: *part,
            })
        })
        .collect();
    composite(region, &layers)
}

/// Private mode: a black frame of `region`, with each layer's own pixels
/// painted inside its `keep` rect, bottom layer first. Pixels from anything
/// but these per-window captures never enter it.
pub fn composite(region: [f64; 4], layers: &[Layer]) -> Bgra {
    let w = region[2].round().max(1.0) as u32;
    let h = region[3].round().max(1.0) as u32;
    let mut out = Bgra::black(w, h);
    for l in layers {
        let local = [l.keep[0] - region[0], l.keep[1] - region[1], l.keep[2], l.keep[3]];
        let Some([x, y, kw, kh]) = clamp_rect(local, w, h) else {
            continue;
        };
        // Find contiguous source columns, then reuse each span across rows.
        let src_x = |ox: u32| region[0] + ox as f64 - l.origin[0];
        let mut ox = x;
        while ox < x + kw {
            let gx = src_x(ox);
            if !(0.0..l.image.width as f64).contains(&gx) {
                ox += 1;
                continue;
            }
            let sx = gx as u32;
            // Usually one run. With fractional origins the global-to-window
            // calculation can repeat or skip a column at a rounding boundary.
            let limit = (x + kw - ox).min(l.image.width - sx);
            let len = (1..limit).find(|&i| src_x(ox + i) as u32 != sx + i).unwrap_or(limit);
            let bytes = len as usize * 4;
            for oy in y..y + kh {
                let gy = region[1] + oy as f64 - l.origin[1];
                if !(0.0..l.image.height as f64).contains(&gy) {
                    continue;
                }
                let s = (gy as usize * l.image.width as usize + sx as usize) * 4;
                let d = (oy as usize * w as usize + ox as usize) * 4;
                let src = &l.image.data[s..s + bytes];
                let dst = &mut out.data[d..d + bytes];
                for (to, from) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    to[..3].copy_from_slice(&from[..3]); // keep the frame opaque
                }
            }
            ox += len;
        }
    }
    out
}

/// Scale down to at most `max_width` wide (box filter), keeping the aspect.
pub fn downscale(src: Bgra, max_width: u32) -> Bgra {
    if src.width <= max_width {
        return src;
    }
    let w = max_width;
    let h = ((src.height as u64 * w as u64) / src.width as u64).max(1) as u32;
    resize(src, w, h)
}

/// Where box `i` of `target` starts in `source` pixels, to the nearest pixel.
/// Rounded down, a box could miss the pixel at its centre, which is where a
/// click on it lands (`Mapping::to_global`): the model would not see it.
fn box_edge(i: u32, source: u32, target: u32) -> u64 {
    (i as u64 * source as u64 + (target as u64 - 1) / 2) / target as u64
}

/// Exactly half as wide and high, as a 4K screen is sent: the same average
/// as below, without working out the box of every pixel.
fn half_size(src: &Bgra, width: u32, height: u32) -> Bgra {
    let mut data = vec![0u8; width as usize * height as usize * 4];
    let stride = src.width as usize * 4;
    for (y, row) in data.chunks_exact_mut(width as usize * 4).enumerate() {
        let start = 2 * y * stride;
        let (top, bottom) = src.data[start..start + 2 * stride].split_at(stride);
        let boxes = top.chunks_exact(8).zip(bottom.chunks_exact(8));
        for ((a, b), pixel) in boxes.zip(row.chunks_exact_mut(4)) {
            for c in 0..4 {
                let sum = a[c] as u16 + a[c + 4] as u16 + b[c] as u16 + b[c + 4] as u16;
                pixel[c] = (sum / 4) as u8;
            }
        }
    }
    Bgra { width, height, data }
}

/// To `w` by `h`, neither larger than it is (box filter).
fn resize(src: Bgra, w: u32, h: u32) -> Bgra {
    if (src.width as u64, src.height as u64) == (2 * w as u64, 2 * h as u64) {
        return half_size(&src, w, h);
    }
    box_filter(src, w, h)
}

fn box_filter(src: Bgra, w: u32, h: u32) -> Bgra {
    let mut data = vec![0u8; w as usize * h as usize * 4];
    for y in 0..h {
        let y0 = box_edge(y, src.height, h);
        let y1 = box_edge(y + 1, src.height, h);
        for x in 0..w {
            let x0 = box_edge(x, src.width, w);
            let x1 = box_edge(x + 1, src.width, w);
            let mut acc = [0u64; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let p = src.px(sx as u32, sy as u32);
                    for c in 0..4 {
                        acc[c] += p[c] as u64;
                    }
                }
            }
            let n = (y1 - y0) * (x1 - x0);
            let i = (y as usize * w as usize + x as usize) * 4;
            for c in 0..4 {
                data[i + c] = (acc[c] / n) as u8;
            }
        }
    }
    Bgra {
        width: w,
        height: h,
        data,
    }
}

/// A registry hive the capture consent is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hive {
    /// HKEY_LOCAL_MACHINE: the whole PC.
    Machine,
    /// HKEY_CURRENT_USER: this user.
    User,
}

/// Which Windows setting denied screen capture. The messages name the
/// setting only, never this executable's path or the PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentDenial {
    /// An AppPrivacy Group Policy set to Force Deny.
    GroupPolicy,
    /// ConsentStore "Deny" for the whole PC (all apps or desktop apps).
    MachineConsent,
    /// ConsentStore "Deny" for this user (all apps or desktop apps).
    UserConsent,
    /// ConsentStore "Deny" for this executable.
    AppConsent,
}

impl ConsentDenial {
    pub fn capture_message(self) -> &'static str {
        match self {
            ConsentDenial::GroupPolicy => {
                "capture: Windows screen capture is turned off by Group Policy \
                 (AppPrivacy LetAppsAccessGraphicsCaptureProgrammatic = 2, Force Deny); ask the administrator \
                 of this PC to change the policy before running freefall-windows"
            }
            ConsentDenial::MachineConsent => {
                "capture: Windows screen capture is turned off for apps on this PC in Settings > Privacy & \
                 security (graphicsCaptureProgrammatic is denied for all users); allow it there \
                 (ms-settings:privacy-graphicscaptureprogrammatic) before running freefall-windows"
            }
            ConsentDenial::UserConsent => {
                "capture: screen capture is turned off for apps in Windows Settings > Privacy & security \
                 (graphicsCaptureProgrammatic is denied); allow it there \
                 (ms-settings:privacy-graphicscaptureprogrammatic) before running freefall-windows"
            }
            ConsentDenial::AppConsent => {
                "capture: Windows screen capture is turned off for this freefall-windows executable in \
                 Settings > Privacy & security (graphicsCaptureProgrammatic is denied for this desktop app); \
                 allow it there (ms-settings:privacy-graphicscaptureprogrammatic) before running freefall-windows"
            }
        }
    }
}

/// The name of a desktop app's own ConsentStore key under `NonPackaged`:
/// its executable's full path with each `\` or `/` written `#` (a UNC path
/// starts `##`, a `\\?\` prefix is dropped). None for no path.
pub fn nonpackaged_exe_key(exe: &str) -> Option<String> {
    let exe = exe.trim();
    let (unc, body) = if exe.len() >= 8 && exe.as_bytes()[..8].eq_ignore_ascii_case(br"\\?\UNC\") {
        (true, &exe[8..])
    } else if let Some(rest) = exe.strip_prefix(r"\\?\") {
        (false, rest)
    } else if let Some(rest) = exe.strip_prefix(r"\\").or_else(|| exe.strip_prefix("//")) {
        (true, rest)
    } else {
        (false, exe)
    };
    let body = body.trim_matches(['\\', '/']);
    if body.is_empty() || exe == r"\\?" || exe.eq_ignore_ascii_case(r"\\?\UNC") {
        return None;
    }
    let key = body.replace(['\\', '/'], "#");
    Some(if unc { format!("##{key}") } else { key })
}

/// Why Windows denies `capability` (`graphicsCaptureProgrammatic`) to the
/// executable `exe`, from `read_sz` (a key's string `Value`) and `read_dword`
/// (a key's DWORD value). Denied when any of these says so, whatever the
/// others say:
/// - the AppPrivacy Group Policy is 2 (Force Deny), for the PC or this user;
/// - the ConsentStore `Value` is "Deny", for the PC or this user, for all
///   apps, for desktop (non-packaged) apps, or for this executable.
///
/// A missing or unreadable value denies nothing: that is Windows' default.
pub fn consent_status(
    capability: &str,
    exe: Option<&str>,
    read_sz: impl Fn(Hive, &str) -> Option<String>,
    read_dword: impl Fn(Hive, &str, &str) -> Option<u32>,
) -> Result<(), ConsentDenial> {
    const POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows\AppPrivacy";
    let policy = match capability {
        "graphicsCaptureProgrammatic" => Some("LetAppsAccessGraphicsCaptureProgrammatic"),
        _ => None,
    };
    if let Some(name) = policy
        && [Hive::Machine, Hive::User]
            .into_iter()
            .any(|h| read_dword(h, POLICY, name) == Some(2))
    {
        return Err(ConsentDenial::GroupPolicy);
    }
    let base = format!(r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\{capability}");
    let nonpackaged = format!(r"{base}\NonPackaged");
    let denied = |hive: Hive, key: &str| read_sz(hive, key).is_some_and(|v| v.trim().eq_ignore_ascii_case("Deny"));
    for (hive, why) in [
        (Hive::Machine, ConsentDenial::MachineConsent),
        (Hive::User, ConsentDenial::UserConsent),
    ] {
        if denied(hive, &base) || denied(hive, &nonpackaged) {
            return Err(why);
        }
    }
    if let Some(app) = exe.and_then(nonpackaged_exe_key).map(|k| format!(r"{nonpackaged}\{k}"))
        && [Hive::Machine, Hive::User].into_iter().any(|h| denied(h, &app))
    {
        return Err(ConsentDenial::AppConsent);
    }
    Ok(())
}

/// True when a Windows capture error is E_ACCESSDENIED (0x80070005), which
/// Windows.Graphics.Capture also returns as "the appropriate capability has
/// not been declared".
pub fn is_access_denied_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("0x80070005")
        || lower.contains("e_accessdenied")
        || lower.contains("access is denied")
        || lower.contains("appropriate capability")
}

/// Windows made no capture item for a window of the app: which one (`windows`
/// in paint order) and what had the keyboard right after, so a report shows
/// whether it was a menu or the app itself.
pub fn window_item_error(windows: &[isize], failed: isize, front: isize, error: impl std::fmt::Display) -> String {
    let nth = windows.iter().position(|w| *w == failed).map_or(0, |i| i + 1);
    let front = match front {
        0 => "no window was in front",
        h if h == failed => "it was in front",
        _ => "another window was in front",
    };
    format!(
        "capture: window item: {error} (window {nth} of {} of the app, bottom first; {front})",
        windows.len()
    )
}

/// `err` with what to check when it is E_ACCESSDENIED (0x80070005); any
/// other error, or one already explained, is returned unchanged.
pub fn annotate_wgc_runtime_error(err: String, private: bool) -> String {
    if !is_access_denied_error(&err) || err.contains("ms-settings:privacy-graphicscaptureprogrammatic") {
        return err;
    }
    let check = "Windows refused screen capture: check Settings > Privacy & security \
                 (ms-settings:privacy-graphicscaptureprogrammatic), the AppPrivacy Group Policy, screen-capture \
                 protection in antivirus or endpoint software, and that freefall-windows runs on the signed-in \
                 desktop of this PC";
    if private {
        format!("{err}. {check} (Private mode captures only through Windows.Graphics.Capture and never falls back)")
    } else {
        format!("{err}. {check}, or use --fake to check the rest")
    }
}

/// Why Windows.Graphics.Capture cannot start, or None when it can. Every
/// answer but None fails the run closed: there is no other way to capture.
/// `session` is this process's Windows session id; `consent` is Windows'
/// privacy and policy answer for programmatic screen capture
/// (`consent_status`); `supported` is what
/// `GraphicsCaptureSession::IsSupported` returned; `private` is true in
/// Private mode. Session 0 (an SSH or
/// service logon) has no desktop and no DWM, so the call fails there with
/// "the specified service is not installed": that is not an old Windows.
pub fn capture_unavailable(
    session: Option<u32>,
    consent: Result<(), ConsentDenial>,
    supported: Result<bool, String>,
    private: bool,
) -> Option<String> {
    if session == Some(0) {
        return Some(
            "capture: this process runs in Windows session 0 (an SSH or service logon), which has no desktop \
             to capture. Run freefall-windows from a signed-in desktop session, or use --fake"
                .into(),
        );
    }
    if let Err(denial) = consent {
        return Some(denial.capture_message().into());
    }
    match supported {
        Ok(true) => None,
        Ok(false) => Some(
            "capture: Windows says screen capture (Windows.Graphics.Capture) is not available in this session. \
             It needs Windows 10 1903 or later and a desktop with a display driver: a remote, virtual or \
             locked-down session (no GPU or Basic Display Adapter only, capture blocked by policy) can turn it \
             off. Run freefall-windows from the signed-in desktop of this PC, or use --fake to check the rest"
                .into(),
        ),
        Err(e) if is_access_denied_error(&e) => Some(annotate_wgc_runtime_error(
            format!("capture: the Windows.Graphics.Capture check failed: {e}"),
            private,
        )),
        Err(e) => Some(format!(
            "capture: the Windows.Graphics.Capture check failed: {e}. Run freefall-windows from the signed-in \
             desktop of this PC, and include this line if you report it"
        )),
    }
}

/// The windows that are drawing themselves now (`win::paint`). One that hangs
/// in it keeps its own place only; the others still draw, up to a few that
/// hang at the same time.
#[derive(Debug, Default)]
pub struct Drawing(Vec<isize>);

impl Drawing {
    const MOST: usize = 4;

    pub const fn new() -> Drawing {
        Drawing(Vec::new())
    }

    pub fn begin(&mut self, hwnd: isize) -> Result<(), String> {
        if self.0.contains(&hwnd) {
            return Err("it has not finished drawing itself yet".into());
        }
        if self.0.len() >= Self::MOST {
            return Err("too many windows have not finished drawing themselves yet".into());
        }
        self.0.push(hwnd);
        Ok(())
    }

    pub fn end(&mut self, hwnd: isize) {
        self.0.retain(|h| *h != hwnd);
    }
}

/// How long before `now` a frame was drawn, both in the 100 ns ticks of
/// Windows' performance clock. Never negative: Windows can stamp a frame with
/// the refresh it is about to be shown at.
pub fn age(drawn: i64, now: i64) -> Duration {
    Duration::from_nanos((now.saturating_sub(drawn).max(0) as u64).saturating_mul(100))
}

/// How long before the grab began the oldest of its frames was drawn. Counted
/// from its beginning, which is the time the session gives the picture: the
/// password fields are read first and that can take a while. A frame drawn
/// meanwhile is not older than the grab. None when no frame is new.
pub fn oldest(drawn: impl Iterator<Item = i64>, began: Option<i64>) -> Option<Duration> {
    drawn.min().zip(began).map(|(drawn, began)| age(drawn, began))
}

/// The performance counter in 100 ns ticks, None for a counter that says
/// nothing. Wide arithmetic: `count * 10^7` leaves 64 bits after days of
/// uptime.
pub fn ticks(count: i64, per_second: i64) -> Option<i64> {
    (per_second > 0).then(|| (i128::from(count) * 10_000_000 / i128::from(per_second)) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_that_hangs_while_it_draws_holds_up_only_itself() {
        let mut d = Drawing::new();
        d.begin(1).unwrap(); // never ends
        assert!(d.begin(1).unwrap_err().contains("not finished"));
        for _ in 0..3 {
            d.begin(2).unwrap();
            d.end(2);
        }
        for h in 2..5 {
            d.begin(h).unwrap();
        }
        assert!(
            d.begin(5).unwrap_err().contains("too many"),
            "threads are not without end"
        );
        d.end(1);
        assert!(d.begin(5).is_ok());
    }

    #[test]
    fn a_frame_is_as_old_as_the_clock_says_and_never_from_the_future() {
        assert_eq!(age(1_000_000, 1_400_000), Duration::from_millis(40));
        assert_eq!(age(1_000_000, 900_000), Duration::ZERO);
        assert_eq!(age(i64::MIN, 0), Duration::from_nanos(u64::MAX));
        // The grab began at 5 s, the password fields took it 0.4 s and the
        // frame was read after that: none of it makes the frame older.
        let s = |t: f64| (t * 1e7) as i64;
        let began = Some(s(5.0));
        assert_eq!(oldest([s(4.9)].into_iter(), began), Some(Duration::from_millis(100)));
        assert_eq!(oldest([s(5.2)].into_iter(), began), Some(Duration::ZERO));
        assert_eq!(
            oldest([s(5.2), s(4.8)].into_iter(), began),
            Some(Duration::from_millis(200))
        );
        assert_eq!(oldest([].into_iter(), began), None, "nothing new since the last one");
        assert_eq!(oldest([s(4.9)].into_iter(), None), None);
        // A 10 MHz counter is already in ticks; 24 MHz is not.
        assert_eq!(ticks(123, 10_000_000), Some(123));
        assert_eq!(
            ticks(24_000_000 * 86_400 * 365, 24_000_000),
            Some(10_000_000 * 86_400 * 365)
        );
        assert_eq!(ticks(5, 0), None);
    }

    #[test]
    fn one_window_that_refuses_its_capture_is_black_and_the_others_still_make_the_frame() {
        // public #2538, Windows 10: a secondary window of the target refuses
        // its capture item with 0x80070057. The frame used to fail; now it
        // is built from the target's other windows, with the refused one
        // black in its place in the paint order.
        const REFUSED: &str = "capture: window item: The parameter is incorrect. (0x80070057)";
        let main = solid(8, 2, [10, 20, 30]);
        // The main window under a menu (2) that covers columns 2 and 3.
        let parts = [
            (1, [0.0, 0.0, 8.0, 2.0], [0.0, 0.0, 8.0, 2.0]),
            (2, [2.0, 0.0, 2.0, 2.0], [2.0, 0.0, 2.0, 2.0]),
        ];
        let refuse_2 = |hwnd| match hwnd {
            1 => Ok(WindowRead::Pixels(main.clone())),
            _ => Ok(WindowRead::Refused(REFUSED.to_string())),
        };
        let read = read_windows(&[1, 2], Some(1), refuse_2).unwrap();
        assert_eq!(read.len(), 2);
        assert_eq!((read[0].0, read[1].0, read[1].1.is_none()), (1, 2, true));
        let frame = composite_windows([0.0, 0.0, 8.0, 2.0], &parts, &read);
        let px = |x: usize, y: usize| &frame.data[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4];
        // The main window's pixels where nothing covers it ...
        for x in [0, 1, 4, 7] {
            assert_eq!(px(x, 0), &[10, 20, 30, 255], "column {x}");
        }
        // ... and black over the refused menu, never the main window under it
        // (found in review: the model and the gate saw what was not on screen).
        for (x, y) in [(2, 0), (3, 0), (2, 1), (3, 1)] {
            assert_eq!(px(x, y), &[0, 0, 0, 255], "({x}, {y})");
        }
        // A window dropped after its read (it changed owner) is black too.
        let refuse_none = |hwnd| match hwnd {
            1 => Ok(WindowRead::Pixels(main.clone())),
            _ => Ok(WindowRead::Dropped),
        };
        let read = read_windows(&[1, 2], Some(1), refuse_none).unwrap();
        let dropped = composite_windows([0.0, 0.0, 8.0, 2.0], &parts, &read);
        assert_eq!(&dropped.data[2 * 4..2 * 4 + 4], &[0, 0, 0, 255]);
        assert_eq!(&dropped.data[..4], &[10, 20, 30, 255]);

        // The main window refused: the frame fails with its error, as before.
        let refuse_1 = |hwnd| match hwnd {
            1 => Ok(WindowRead::Refused(REFUSED.to_string())),
            _ => Ok(WindowRead::Pixels(main.clone())),
        };
        assert_eq!(read_windows(&[1, 2], Some(1), refuse_1).unwrap_err(), REFUSED);
        // Every window refused: the frame fails with the real error.
        let all = read_windows(&[1, 2], None, |_| Ok(WindowRead::Refused(REFUSED.to_string())));
        assert_eq!(all.unwrap_err(), REFUSED);
        // Any other error (a frame that could not be read) fails at once.
        let broken = read_windows(&[1, 2], Some(1), |hwnd| match hwnd {
            1 => Ok(WindowRead::Pixels(main.clone())),
            _ => Err("capture: no frame".to_string()),
        });
        assert_eq!(broken.unwrap_err(), "capture: no frame");
        // A window dropped after its read (it changed owner) is not an error;
        // with nothing read, the caller says no window is on screen, as before.
        let all_dropped = read_windows(&[1, 2], Some(1), |_| Ok(WindowRead::Dropped)).unwrap();
        assert!(all_dropped.iter().all(|(_, img)| img.is_none()));
        let dropped_and_refused = read_windows(&[1, 2], Some(1), |hwnd| match hwnd {
            1 => Ok(WindowRead::Dropped),
            _ => Ok(WindowRead::Refused(REFUSED.to_string())),
        });
        assert_eq!(dropped_and_refused.unwrap_err(), REFUSED, "nothing was read");
    }

    #[test]
    fn only_a_picture_with_no_color_at_all_is_black() {
        let mut img = Bgra::black(3, 2);
        assert!(img.is_black());
        img.data[3] = 0; // alpha
        assert!(img.is_black());
        img.data[5 * 4 + 2] = 1; // red of the last pixel
        assert!(!img.is_black());
    }

    #[test]
    fn a_window_error_names_the_window_and_what_was_in_front() {
        let e = |failed, front| window_item_error(&[301, 514, 818], failed, front, "wrong (0x80070057)");
        assert_eq!(
            e(514, 514),
            "capture: window item: wrong (0x80070057) (window 2 of 3 of the app, bottom first; it was in front)"
        );
        assert!(e(301, 514).ends_with("(window 1 of 3 of the app, bottom first; another window was in front)"));
        assert!(e(818, 0).ends_with("(window 3 of 3 of the app, bottom first; no window was in front)"));
        assert!(is_access_denied_error(&window_item_error(
            &[1],
            1,
            0,
            "no (0x80070005)"
        )));
    }

    #[test]
    fn capture_reports_the_real_error_and_what_to_try() {
        assert_eq!(capture_unavailable(Some(7), Ok(()), Ok(true), false), None);
        assert_eq!(capture_unavailable(None, Ok(()), Ok(true), false), None);
        let off = capture_unavailable(Some(7), Ok(()), Ok(false), false).unwrap();
        assert!(
            off.contains("not available in this session") && off.contains("--fake"),
            "{off}"
        );
        let why = capture_unavailable(Some(7), Ok(()), Err("Class not registered (0x80040154)".into()), false).unwrap();
        assert!(
            why.contains("0x80040154") && why.contains("check failed") && !why.contains("1903"),
            "{why}"
        );
        // A session id that cannot be read does not count as session 0.
        assert!(
            capture_unavailable(None, Ok(()), Ok(false), false)
                .unwrap()
                .contains("not available")
        );
    }

    #[test]
    fn empty_capture_frames_have_no_pixels() {
        assert!(!has_pixels(0, 720));
        assert!(!has_pixels(1280, 0));
        assert!(!has_pixels(-1, -1));
        assert!(!has_pixels(0, 0));
        assert!(has_pixels(1280, 720));
        assert!(has_pixels(1, 1));
    }

    #[test]
    fn fit_caps_the_height_of_portrait_frames() {
        // Capping only the width left the longer edge over the limit.
        for ((w, h), want) in [
            ((2160, 3840), (1080, 1920)), // was 1920x3413
            ((1600, 2560), (1200, 1920)), // was sent as it is
            ((1920, 2880), (1280, 1920)), // was sent as it is
            ((1, 2160), (1, 1920)),       // width cannot shrink any further
            ((2, 4096), (1, 1920)),
            ((1001, 3000), (640, 1920)), // round only the short edge
        ] {
            let out = fit(Bgra::black(w, h), MAX_EDGE);
            assert_eq!((out.width, out.height), want, "{w}x{h}");
        }
        // Landscape frames keep the size the width cap gave them.
        for ((w, h), want) in [
            ((3840, 2160), (1920, 1080)),
            ((3440, 1440), (1920, 803)),
            ((1920, 1080), (1920, 1080)),
            ((1080, 1920), (1080, 1920)),
        ] {
            let out = fit(Bgra::black(w, h), MAX_EDGE);
            assert_eq!((out.width, out.height), want, "{w}x{h}");
        }
    }

    #[test]
    fn fit_averages_rows_even_when_the_width_cannot_shrink() {
        let mut strip = Bgra::black(1, 4);
        for (i, px) in strip.data.chunks_exact_mut(4).enumerate() {
            px[0] = 20 * i as u8;
        }
        let out = fit(strip, 2);
        assert_eq!((out.width, out.height), (1, 2));
        assert_eq!(out.data, [10, 0, 0, 255, 50, 0, 0, 255]);
    }

    #[test]
    fn fit_keeps_both_edges_within_the_cap_and_the_aspect() {
        for w in 1..=40 {
            for h in 1..=40 {
                let src = Bgra::black(w, h);
                let out = fit(src.clone(), 16);
                let got = format!("{w}x{h} -> {}x{}", out.width, out.height);
                if w.max(h) <= 16 {
                    assert_eq!(out, src, "{got}");
                    continue;
                }
                if h <= w {
                    assert_eq!(out, downscale(src, 16), "{got}");
                }
                assert_eq!(out.width.max(out.height), 16, "{got}");
                assert!(out.width.min(out.height) >= 1, "{got}");
                let skew = (out.width * h).abs_diff(out.height * w);
                assert!(skew <= w.max(h), "{got}");
            }
        }
    }

    /// Frame pixel -> global point, the way the session maps a click on
    /// the frame it sent (`Mapping` in the core).
    fn click(region: [f64; 4], out: &Bgra, px: i64, py: i64) -> (f64, f64) {
        freefall_client_core::plan::Mapping {
            region,
            frame: [out.width, out.height],
        }
        .to_global(px, py)
        .unwrap()
    }

    #[test]
    fn clicks_on_a_fitted_portrait_frame_land_on_both_axes() {
        // A 2160x3840 portrait monitor to the right of a 1920-wide one. The
        // width-only cap sent this as 1920x3413, over the long-edge limit.
        let region = [1920.0, 0.0, 2160.0, 3840.0];
        let old = downscale(Bgra::black(2160, 3840), MAX_EDGE);
        assert_eq!((old.width, old.height), (1920, 3413));
        let out = fit(Bgra::black(2160, 3840), MAX_EDGE);
        assert_eq!((out.width, out.height), (1080, 1920));
        // Each frame pixel covers 2x2 screen pixels; its centre is +1.
        assert_eq!(click(region, &out, 0, 0), (1921.0, 1.0));
        assert_eq!(click(region, &out, 540, 960), (1920.0 + 1081.0, 1921.0));
        assert_eq!(click(region, &out, 1079, 1919), (1920.0 + 2159.0, 3839.0));
        // The bottom row of the frame reaches the bottom of the monitor,
        // and a point past the frame is refused rather than clamped.
        let map = freefall_client_core::plan::Mapping {
            region,
            frame: [out.width, out.height],
        };
        assert!(map.to_global(0, 1920).is_err());
        assert!(map.to_global(1080, 0).is_err());
        // A narrow crop that does not divide evenly keeps each axis on
        // its own scale: the last pixel still lands inside the region.
        let region = [0.0, 0.0, 1001.0, 3000.0];
        let out = fit(Bgra::black(1001, 3000), MAX_EDGE);
        assert_eq!((out.width, out.height), (640, 1920));
        let (x, y) = click(region, &out, 639, 1919);
        assert!(
            (1000.0..1001.0).contains(&x) && (2998.0..3000.0).contains(&y),
            "{x},{y}"
        );
    }

    #[test]
    fn clicks_on_a_landscape_frame_map_as_before() {
        // Landscape frames are fitted exactly as the width-only cap did.
        let region = [0.0, 0.0, 3840.0, 2160.0];
        let out = fit(Bgra::black(3840, 2160), MAX_EDGE);
        assert_eq!(out, downscale(Bgra::black(3840, 2160), MAX_EDGE));
        assert_eq!((out.width, out.height), (1920, 1080));
        assert_eq!(click(region, &out, 0, 0), (1.0, 1.0));
        assert_eq!(click(region, &out, 960, 540), (1921.0, 1081.0));
        assert_eq!(click(region, &out, 1919, 1079), (3839.0, 2159.0));
        // A 1920x1080 screen is sent as it is: one frame pixel per point.
        let region = [-1920.0, 0.0, 1920.0, 1080.0];
        let out = fit(Bgra::black(1920, 1080), MAX_EDGE);
        assert_eq!((out.width, out.height), (1920, 1080));
        assert_eq!(click(region, &out, 100, 200), (-1820.0 + 0.5, 200.5));
    }

    fn solid(w: u32, h: u32, bgr: [u8; 3]) -> Bgra {
        let mut b = Bgra::black(w, h);
        for px in b.data.chunks_exact_mut(4) {
            px[..3].copy_from_slice(&bgr);
        }
        b
    }

    #[test]
    fn readback_strips_row_padding() {
        let mut rows = vec![0u8; 2 * 16];
        rows[..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        rows[16..24].copy_from_slice(&[9, 10, 11, 12, 13, 14, 15, 16]);
        let b = Bgra::from_rows(2, 2, 16, &rows).unwrap();
        assert_eq!(b.data, (1..=16).collect::<Vec<u8>>());
        assert!(Bgra::from_rows(2, 2, 4, &rows).is_err());
        assert!(Bgra::from_rows(2, 3, 16, &rows).is_err());
    }

    #[test]
    fn a_frame_is_cut_off_only_when_its_content_outgrew_the_buffers() {
        assert!(!cut_off([522, 379], [522, 379]));
        assert!(!cut_off([400, 300], [522, 379]), "a smaller window fits");
        assert!(cut_off([900, 379], [522, 379]), "wider");
        assert!(cut_off([522, 640], [522, 379]), "taller");
        assert!(cut_off([900, 300], [522, 379]), "wider and shorter is still cut off");
    }

    #[test]
    fn crop_takes_the_region_from_a_display_with_an_origin() {
        let mut d = solid(4, 2, [0, 0, 0]);
        let (x, y, width) = (3, 1, 4);
        d.data[(y * width + x) * 4] = 77; // pixel (3, 1)
        let c = crop(&d, [-4.0, 0.0], [-1.0, 1.0, 1.0, 1.0]).unwrap();
        assert_eq!((c.width, c.height, c.data[0]), (1, 1, 77));
        assert!(crop(&d, [0.0, 0.0], [10.0, 10.0, 5.0, 5.0]).is_err());
    }

    #[test]
    fn composite_holds_only_the_target_windows_on_black() {
        let red = solid(4, 4, [0, 0, 255]);
        let blue = solid(4, 4, [255, 0, 0]);
        // Region 10x6 at (100, 100). Red window at (101, 101), blue at (104, 102) on top of it.
        let layers = [
            Layer {
                image: &red,
                origin: [101.0, 101.0],
                keep: [101.0, 101.0, 4.0, 4.0],
            },
            Layer {
                image: &blue,
                origin: [104.0, 102.0],
                keep: [104.0, 102.0, 4.0, 4.0],
            },
        ];
        let out = composite([100.0, 100.0, 10.0, 6.0], &layers);
        let at = |x: usize, y: usize| out.data[(y * 10 + x) * 4..(y * 10 + x) * 4 + 3].to_vec();
        assert_eq!((out.width, out.height), (10, 6));
        assert_eq!(at(0, 0), vec![0, 0, 0], "padding is black");
        assert_eq!(at(1, 1), vec![0, 0, 255]);
        assert_eq!(at(4, 2), vec![255, 0, 0], "upper window wins");
        assert_eq!(at(9, 0), vec![0, 0, 0]);
        // A keep rect larger than the capture: the uncaptured part stays black.
        let small = solid(1, 1, [9, 9, 9]);
        let out = composite(
            [0.0, 0.0, 3.0, 1.0],
            &[Layer {
                image: &small,
                origin: [0.0, 0.0],
                keep: [0.0, 0.0, 3.0, 1.0],
            }],
        );
        assert_eq!(&out.data[..3], &[9, 9, 9]);
        assert_eq!(&out.data[4..7], &[0, 0, 0]);
    }

    #[test]
    fn composite_keeps_lower_pixels_outside_the_upper_capture() {
        let region = [-3.0, -1.0, 5.0, 3.0];
        let lower = solid(5, 3, [9, 7, 8]);
        let mut upper = solid(3, 2, [0, 7, 8]);
        for (i, pixel) in upper.data.chunks_exact_mut(4).enumerate() {
            pixel[0] = i as u8 + 1;
            pixel[3] = 0;
        }
        // The upper window's keep rect is larger than its captured pixels.
        let layers = [
            Layer {
                image: &lower,
                origin: [-3.0, -1.0],
                keep: region,
            },
            Layer {
                image: &upper,
                origin: [-2.0, -1.0],
                keep: region,
            },
        ];
        let out = composite(region, &layers);
        let expected = [9, 1, 2, 3, 9, 9, 4, 5, 6, 9, 9, 9, 9, 9, 9];
        let pixels: Vec<_> = expected.into_iter().flat_map(|blue| [blue, 7, 8, 255]).collect();
        assert_eq!(out.data, pixels);
    }

    #[test]
    fn composite_keeps_the_pixel_mapping_at_fractional_origins() {
        let mut image = solid(7, 1, [0, 0, 0]);
        for (i, pixel) in image.data.chunks_exact_mut(4).enumerate() {
            pixel[0] = i as u8 + 1;
        }
        let layer = Layer {
            image: &image,
            origin: [0.1, 0.0],
            keep: [1.1, 0.0, 5.0, 1.0],
        };
        // At x=4, (0.1 + 4) - 0.1 rounds just below 4, repeating column 3.
        let out = composite([0.1, 0.0, 7.0, 1.0], &[layer]);
        let blue: Vec<_> = out.data.chunks_exact(4).map(|p| p[0]).collect();
        assert_eq!(blue, [0, 2, 3, 4, 4, 6, 0]);
    }

    /// The per-pixel compositor `composite` replaced: one window lookup per
    /// pixel. The column runs must give the same bytes.
    fn composite_per_pixel(region: [f64; 4], layers: &[Layer]) -> Bgra {
        let w = region[2].round().max(1.0) as u32;
        let h = region[3].round().max(1.0) as u32;
        let mut out = Bgra::black(w, h);
        for l in layers {
            let local = [l.keep[0] - region[0], l.keep[1] - region[1], l.keep[2], l.keep[3]];
            let Some([x, y, kw, kh]) = clamp_rect(local, w, h) else {
                continue;
            };
            for oy in y..y + kh {
                for ox in x..x + kw {
                    let gx = region[0] + ox as f64 - l.origin[0];
                    let gy = region[1] + oy as f64 - l.origin[1];
                    if gx < 0.0 || gy < 0.0 || gx >= l.image.width as f64 || gy >= l.image.height as f64 {
                        continue;
                    }
                    let src = l.image.px(gx as u32, gy as u32);
                    let i = (oy as usize * w as usize + ox as usize) * 4;
                    out.data[i..i + 3].copy_from_slice(&src[..3]);
                }
            }
        }
        out
    }

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        /// A whole number in [-span, span] plus a fraction. Region and
        /// origins share these fractions, so global-to-window positions land
        /// just below or above whole columns as often as they do on screen.
        fn coord(&mut self, span: u64) -> f64 {
            const FRACTIONS: [f64; 8] = [0.0, 0.0, 0.1, 0.2, 0.25, 0.3, 0.7, 0.9];
            let whole = (self.next() % (2 * span + 1)) as f64 - span as f64;
            whole + FRACTIONS[(self.next() % 8) as usize]
        }
    }

    #[test]
    fn composite_matches_the_per_pixel_mapping_on_random_layouts() {
        let mut r = Rng(0x9e37_79b9_7f4a_7c15);
        for _ in 0..2_000 {
            let region = [
                r.coord(50),
                r.coord(50),
                r.coord(30).abs() + 1.0,
                r.coord(20).abs() + 1.0,
            ];
            let images: Vec<Bgra> = (0..1 + r.next() % 3)
                .map(|_| {
                    let (w, h) = (1 + r.next() % 40, 1 + r.next() % 30);
                    let data = (0..w * h * 4).map(|_| r.next() as u8).collect();
                    Bgra {
                        width: w as u32,
                        height: h as u32,
                        data,
                    }
                })
                .collect();
            let layers: Vec<Layer> = images
                .iter()
                .map(|image| Layer {
                    image,
                    origin: [r.coord(60), r.coord(60)],
                    keep: [r.coord(60), r.coord(60), r.coord(45).abs(), r.coord(45).abs()],
                })
                .collect();
            assert_eq!(
                composite(region, &layers).data,
                composite_per_pixel(region, &layers).data,
                "region {region:?}"
            );
        }
    }

    #[test]
    fn downscale_keeps_aspect_and_averages() {
        let mut b = solid(4, 2, [0, 0, 0]);
        b.data[0] = 200; // (0,0) blue 200
        let d = downscale(b.clone(), 2);
        assert_eq!((d.width, d.height), (2, 1));
        assert_eq!(d.data[0], 50, "four pixels averaged");
        assert_eq!(downscale(b.clone(), 1920), b, "small frames untouched");
    }

    #[test]
    fn bgr24_rows_are_padded_to_four_bytes() {
        // Every width of padding; each byte of the frame is its own number.
        for width in 0..=9u32 {
            for height in [0, 1, 3] {
                let data: Vec<u8> = (0..width * height * 4).map(|i| i as u8).collect();
                let img = Bgra {
                    width,
                    height,
                    data: data.clone(),
                };
                let memory = img.data.as_ptr();
                let (stride, buf) = img.into_bgr24();
                assert_eq!(stride as usize, (width as usize * 3).div_ceil(4) * 4);
                assert_eq!(buf.len(), stride as usize * height as usize);
                assert_eq!(buf.as_ptr(), memory, "packed in place");
                for (y, row) in buf.chunks(stride.max(1) as usize).enumerate() {
                    for x in 0..width as usize {
                        let s = (y * width as usize + x) * 4;
                        assert_eq!(row[x * 3..x * 3 + 3], data[s..s + 3], "{width}x{height} at {x},{y}");
                    }
                    assert!(row[width as usize * 3..].iter().all(|b| *b == 0));
                }
            }
        }
    }

    #[test]
    fn a_fitted_frame_shows_the_pixel_a_click_on_it_reaches() {
        // One bright pixel on a 2560-wide screen, where the click on frame
        // pixel 1000 lands; rounded down, its box left that pixel out.
        for (w, h, x, y) in [(2560, 1, 1000, 0), (1, 2560, 0, 1000)] {
            let mut src = Bgra::black(w, h);
            let region = [-2560.0, -1440.0, w as f64, h as f64];
            let (gx, gy) = click(region, &fit(src.clone(), MAX_EDGE), x, y);
            let sx = (gx.floor() - region[0]) as u32;
            let sy = (gy.floor() - region[1]) as u32;
            src.data[((sy * w + sx) * 4) as usize] = 240;
            assert_eq!(fit(src, MAX_EDGE).px(x as u32, y as u32)[0], 120, "{w}x{h}");
        }
    }

    #[test]
    fn exactly_half_the_size_gives_the_same_picture_faster() {
        let noise = |width: u32, height: u32| Bgra {
            width,
            height,
            data: (0..width * height * 4).map(|i| (i * 37 % 251) as u8).collect(),
        };
        let src = noise(8, 6);
        assert_eq!(half_size(&src, 4, 3), box_filter(src.clone(), 4, 3));
        assert_eq!(resize(src.clone(), 4, 3), box_filter(src, 4, 3));
        // One row or column more is not that case, and its edge still counts.
        for (w, h) in [(9, 6), (8, 7)] {
            let mut src = noise(w, h);
            src.data.fill(0);
            *src.data.iter_mut().rev().nth(3).unwrap() = 255;
            assert!(resize(src, 4, 3).px(3, 2)[0] > 0, "{w}x{h}");
        }
    }

    #[test]
    fn capture_in_session_zero_names_the_session_not_the_windows_version() {
        for consent in [Ok(()), Err(ConsentDenial::UserConsent), Err(ConsentDenial::GroupPolicy)] {
            for supported in [
                Ok(true),
                Ok(false),
                Err("the specified service is not installed".to_string()),
            ] {
                let why = capture_unavailable(Some(0), consent, supported, false).unwrap();
                assert!(why.contains("session 0"), "{why}");
                assert!(!why.contains("1903"), "{why}");
            }
        }
    }

    const DENIALS: [ConsentDenial; 4] = [
        ConsentDenial::GroupPolicy,
        ConsentDenial::MachineConsent,
        ConsentDenial::UserConsent,
        ConsentDenial::AppConsent,
    ];

    #[test]
    fn denied_capture_consent_fails_closed_even_when_capture_is_supported() {
        for denial in DENIALS {
            for session in [Some(1), None] {
                for private in [false, true] {
                    for supported in [Ok(true), Ok(false), Err("0x80070005".to_string())] {
                        let why = capture_unavailable(session, Err(denial), supported, private).unwrap();
                        assert_eq!(why, denial.capture_message());
                        assert!(
                            why.to_ascii_lowercase().contains("graphicscaptureprogrammatic"),
                            "{why}"
                        );
                    }
                }
            }
        }
        let user = ConsentDenial::UserConsent.capture_message();
        assert!(
            user.contains("Privacy & security") && user.contains("graphicsCaptureProgrammatic"),
            "{user}"
        );
    }

    const CAP: &str = "graphicsCaptureProgrammatic";
    const POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows\AppPrivacy";
    const POLICY_NAME: &str = "LetAppsAccessGraphicsCaptureProgrammatic";
    const BASE: &str =
        r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\graphicsCaptureProgrammatic";
    const EXE: &str = r"C:\Program Files\Freefall\freefall-windows.exe";

    /// A fake registry: (hive, key) to a string `Value`, (hive, key, name) to a DWORD.
    #[derive(Default, Clone)]
    struct Reg {
        sz: Vec<(Hive, String, String)>,
        dword: Vec<(Hive, String, String, u32)>,
    }

    impl Reg {
        fn sz(mut self, hive: Hive, key: &str, value: &str) -> Reg {
            self.sz.push((hive, key.into(), value.into()));
            self
        }
        fn policy(mut self, hive: Hive, value: u32) -> Reg {
            self.dword.push((hive, POLICY.into(), POLICY_NAME.into(), value));
            self
        }
        fn status(&self, exe: Option<&str>) -> Result<(), ConsentDenial> {
            consent_status(
                CAP,
                exe,
                |h, k| {
                    self.sz
                        .iter()
                        .find(|(eh, ek, _)| *eh == h && ek == k)
                        .map(|e| e.2.clone())
                },
                |h, k, n| {
                    self.dword
                        .iter()
                        .find(|(eh, ek, en, _)| *eh == h && ek == k && en == n)
                        .map(|e| e.3)
                },
            )
        }
    }

    /// Every ConsentStore level: its key, hive and what a "Deny" there gives.
    fn consent_levels() -> Vec<(Hive, String, ConsentDenial)> {
        let np = format!(r"{BASE}\NonPackaged");
        let app = format!(r"{np}\C:#Program Files#Freefall#freefall-windows.exe");
        vec![
            (Hive::Machine, BASE.to_string(), ConsentDenial::MachineConsent),
            (Hive::Machine, np.clone(), ConsentDenial::MachineConsent),
            (Hive::Machine, app.clone(), ConsentDenial::AppConsent),
            (Hive::User, BASE.to_string(), ConsentDenial::UserConsent),
            (Hive::User, np, ConsentDenial::UserConsent),
            (Hive::User, app, ConsentDenial::AppConsent),
        ]
    }

    #[test]
    fn a_missing_registry_allows_capture_as_windows_does() {
        assert_eq!(Reg::default().status(Some(EXE)), Ok(()));
        assert_eq!(Reg::default().status(None), Ok(()));
    }

    #[test]
    fn a_deny_at_any_consent_level_denies_whatever_the_other_levels_say() {
        for (i, (hive, key, why)) in consent_levels().into_iter().enumerate() {
            // Deny here, every other level missing.
            let alone = Reg::default().sz(hive, &key, "Deny");
            assert_eq!(alone.status(Some(EXE)), Err(why), "{hive:?} {key}");
            // Deny here, every other level and both policies Allow / Force Allow.
            let mut others = Reg::default().policy(Hive::Machine, 1).policy(Hive::User, 1);
            for (j, (h, k, _)) in consent_levels().into_iter().enumerate() {
                if j != i {
                    others = others.sz(h, &k, "Allow");
                }
            }
            assert_eq!(
                others.clone().sz(hive, &key, "Deny").status(Some(EXE)),
                Err(why),
                "{hive:?} {key}"
            );
            assert_eq!(
                others.clone().sz(hive, &key, " deny ").status(Some(EXE)),
                Err(why),
                "{hive:?} {key}"
            );
            // Allow, Prompt or missing here: as allowed as before.
            assert_eq!(
                others.clone().sz(hive, &key, "Allow").status(Some(EXE)),
                Ok(()),
                "{hive:?} {key}"
            );
            assert_eq!(
                others.clone().sz(hive, &key, "Prompt").status(Some(EXE)),
                Ok(()),
                "{hive:?} {key}"
            );
            assert_eq!(others.status(Some(EXE)), Ok(()), "{hive:?} {key}");
        }
    }

    #[test]
    fn group_policy_force_deny_in_either_hive_denies() {
        for hive in [Hive::Machine, Hive::User] {
            let other = if hive == Hive::Machine {
                Hive::User
            } else {
                Hive::Machine
            };
            assert_eq!(
                Reg::default().policy(hive, 2).status(Some(EXE)),
                Err(ConsentDenial::GroupPolicy)
            );
            // "User in control" (0) or Force Allow (1) in the other hive does not mask it.
            for v in [0, 1] {
                assert_eq!(
                    Reg::default().policy(other, v).policy(hive, 2).status(None),
                    Err(ConsentDenial::GroupPolicy)
                );
            }
            // 0 and 1 deny nothing by themselves, and Force Allow never overrides a Deny.
            for v in [0, 1] {
                assert_eq!(Reg::default().policy(hive, v).status(Some(EXE)), Ok(()));
                assert_eq!(
                    Reg::default()
                        .policy(hive, v)
                        .sz(Hive::User, BASE, "Deny")
                        .status(Some(EXE)),
                    Err(ConsentDenial::UserConsent)
                );
            }
        }
        // The policy is only read for screen capture.
        let other_cap = consent_status("microphone", None, |_, _| None, |_, _, _| Some(2));
        assert_eq!(other_cap, Ok(()));
    }

    #[test]
    fn the_per_exe_key_is_only_read_for_this_executable() {
        let app = |exe: &str| format!(r"{BASE}\NonPackaged\{}", nonpackaged_exe_key(exe).unwrap());
        let other = Reg::default().sz(Hive::User, &app(r"C:\Other\app.exe"), "Deny");
        assert_eq!(other.status(Some(EXE)), Ok(()));
        assert_eq!(other.status(None), Ok(()));
        let unc = r"\\server\share\freefall-windows.exe";
        let denied = Reg::default().sz(Hive::Machine, &app(unc), "Deny");
        assert_eq!(denied.status(Some(unc)), Err(ConsentDenial::AppConsent));
        assert_eq!(denied.status(Some(EXE)), Ok(()));
    }

    #[test]
    fn exe_keys_follow_windows_nonpackaged_naming() {
        let key = |p: &str| nonpackaged_exe_key(p);
        assert_eq!(
            key(r"C:\Program Files\Freefall\freefall-windows.exe").as_deref(),
            Some("C:#Program Files#Freefall#freefall-windows.exe")
        );
        assert_eq!(
            key(r"\\?\C:\Apps\freefall.exe").as_deref(),
            Some("C:#Apps#freefall.exe")
        );
        assert_eq!(
            key(r"\\?\C:\Apps\中文\freefall.exe").as_deref(),
            Some("C:#Apps#中文#freefall.exe")
        );
        assert_eq!(
            key("中文\\freefall.exe").as_deref(),
            Some("中文#freefall.exe"),
            "no panic on UTF-8"
        );
        for unc in [
            r"\\?\UNC\server\share\f.exe",
            r"\\?\unc\server\share\f.exe",
            r"\\server\share\f.exe",
        ] {
            assert_eq!(key(unc).as_deref(), Some("##server#share#f.exe"), "{unc}");
        }
        for empty in ["", "   ", r"\\?\", r"\\?", r"\\?\UNC\", r"\\?\UNC", r"\\", "//"] {
            assert_eq!(key(empty), None, "{empty:?}");
        }
    }

    #[test]
    fn denial_messages_never_name_the_executable_path_or_the_pc() {
        for denial in DENIALS {
            let why = denial.capture_message();
            for private in ["Program Files", "freefall-windows.exe", "C:", "#", "\\\\"] {
                assert!(!why.contains(private), "{why}");
            }
        }
    }

    #[test]
    fn access_denied_at_startup_or_runtime_says_what_to_check() {
        let declared = "Please check to see if the appropriate capability has been declared. (0x80070005)";
        for (err, private) in [
            (declared, false),
            ("Zugriff verweigert (0x80070005)", false),
            (declared, true),
        ] {
            let why = capture_unavailable(Some(1), Ok(()), Err(err.into()), private).unwrap();
            assert!(why.contains(err) && why.contains("check failed"), "{why}");
            assert!(why.contains("ms-settings:privacy-graphicscaptureprogrammatic"), "{why}");
            assert!(why.contains("AppPrivacy Group Policy"), "{why}");
            assert_eq!(why.contains("Private mode"), private, "{why}");
            assert_eq!(why.contains("--fake"), !private, "{why}");
            // Explained once only.
            assert_eq!(annotate_wgc_runtime_error(why.clone(), private), why);
        }
        let runtime = annotate_wgc_runtime_error("capture: window item: Access is denied. (0x80070005)".into(), true);
        assert!(
            runtime.starts_with("capture: window item: Access is denied. (0x80070005). Windows refused"),
            "{runtime}"
        );
        // Other errors, such as a refused secondary window (public #2538), are left as they are.
        for other in [
            "capture: window item: The parameter is incorrect. (0x80070057)",
            "capture: monitor item: Unspecified error (0x80004005)",
        ] {
            assert_eq!(annotate_wgc_runtime_error(other.into(), true), other);
            assert_eq!(annotate_wgc_runtime_error(other.into(), false), other);
        }
    }

    #[test]
    fn capture_reports_the_real_error_and_the_version_only_when_unsupported() {
        assert_eq!(capture_unavailable(Some(7), Ok(()), Ok(true), false), None);
        assert_eq!(capture_unavailable(None, Ok(()), Ok(true), false), None);
        assert!(
            capture_unavailable(Some(7), Ok(()), Ok(false), false)
                .unwrap()
                .contains("1903")
        );
        let why = capture_unavailable(Some(7), Ok(()), Err("0x80070424".into()), false).unwrap();
        assert!(why.contains("0x80070424") && !why.contains("1903"), "{why}");
    }
}
