//! Windows.Graphics.Capture. Full screen (the default): one capture item for
//! the chosen monitor. Private mode (opt-in): one item per top-level window of
//! the bound app instance, composited on black; no window means no frame,
//! and a failed window capture means no frame (never a fallback to the
//! monitor). A menu or dialog Windows refuses a capture item for draws itself
//! instead (paint.rs) or is black. D3D11 staging readback, then JPEG through WIC.
//!
//! Capture sessions stay open between frames, so Windows keeps its yellow
//! capture border around what is being shared for the whole run: the
//! system's own live indicator, next to the client's disclosure line.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use freefall_client_core::backend::{Capture, Frame};
use freefall_client_core::privacy::{CapturePlan, TargetBinding, WindowInfo, black_out};
use freefall_client_core::protocol::DisplayInfo;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{E_INVALIDARG, HMODULE};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use windows::core::{IInspectable, Interface};

use super::jpeg::Jpeg;
use super::paint;
use super::probe;
use super::secrets::Secrets;
use crate::displays::{self, Displays};
use crate::frame::{self, Bgra};
use crate::winlist;

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
const FIRST_FRAME_WAIT: Duration = Duration::from_secs(2);
/// One frame waiting to be read, one being read, and one free for the next
/// to arrive in: with fewer, a frame that arrives during a read is dropped.
const BUFFERS: i32 = 3;
const DISPLAY_CHANGED: &str = "capture: the display changed while its picture was taken";
const NO_FRAME: &str = "capture: Windows.Graphics.Capture sent no frame";

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("capture: {what}: {e}")
}

struct D3d {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
}

impl D3d {
    /// The graphics card, or Windows' own software renderer where there is
    /// none to use (a virtual machine): the same capture, only slower.
    fn new() -> Result<D3d, String> {
        D3d::with(D3D_DRIVER_TYPE_HARDWARE).or_else(|card| {
            D3d::with(D3D_DRIVER_TYPE_WARP).map_err(|soft| format!("{card}; with the software renderer: {soft}"))
        })
    }

    fn with(driver: D3D_DRIVER_TYPE) -> Result<D3d, String> {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        // SAFETY: out pointers are valid for the call.
        unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(err("D3D11 device"))?;
        let device = device.ok_or("capture: no D3D11 device")?;
        let context = context.ok_or("capture: no D3D11 context")?;
        // The frame pools are free-threaded: Windows uses this device from its
        // capture thread while ours copies and maps on the immediate context.
        // The immediate context is not thread-safe on its own.
        let guard: ID3D11Multithread = context.cast().map_err(err("D3D11 multithread"))?;
        // SAFETY: a valid context; the call only sets a flag.
        let _ = unsafe { guard.SetMultithreadProtected(true) };
        let dxgi: IDXGIDevice = device.cast().map_err(err("DXGI device"))?;
        // SAFETY: a valid DXGI device.
        let winrt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|i| i.cast())
            .map_err(err("WinRT device"))?;
        Ok(D3d { device, context, winrt })
    }

    fn read(&self, texture: &ID3D11Texture2D, size: SizeInt32) -> Result<Bgra, String> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: valid out pointer; the staging texture is created, copied,
        // mapped and unmapped on this thread, and read only while mapped.
        unsafe {
            texture.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.MiscFlags = 0;
            let mut staging: Option<ID3D11Texture2D> = None;
            self.device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .map_err(err("staging texture"))?;
            let staging = staging.ok_or("capture: no staging texture")?;
            self.context.CopyResource(&staging, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(err("map"))?;
            let w = (size.Width.max(1) as u32).min(desc.Width);
            let h = (size.Height.max(1) as u32).min(desc.Height);
            let pitch = mapped.RowPitch as usize;
            let row = w as usize * 4;
            // D3D11 guarantees `pitch` bytes per row except the last, which
            // may end right after its pixels: never claim more than that.
            let img = if mapped.pData.is_null() || h == 0 || row == 0 || pitch < row {
                Err("capture: short texture readback".into())
            } else {
                let len = pitch * (h as usize - 1) + row;
                let bytes = std::slice::from_raw_parts(mapped.pData as *const u8, len);
                Bgra::from_rows(w, h, pitch, bytes)
            };
            self.context.Unmap(&staging, 0);
            img
        }
    }
}

/// The newest frame Windows has sent that nobody has read yet.
type Newest = Arc<Mutex<Option<Direct3D11CaptureFrame>>>;

/// A started capture: its frame pool, its session, and where its frames land.
type Running = (Direct3D11CaptureFramePool, GraphicsCaptureSession, Newest);

/// One open capture: an item (monitor or window), its frame pool and session,
/// and the last frame (Windows only sends a frame when something changed).
struct Stream {
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    newest: Newest,
    size: SizeInt32,
    last: Option<Bgra>,
    /// The running capture has sent no frame yet.
    waiting: bool,
    /// When the frame was drawn that this read took, in the ticks of
    /// `ticks_now`. None when nothing new had come: an unchanged screen still
    /// looks like the last frame now.
    drawn: Option<i64>,
    /// The content size the capture was last started again for.
    regrown: Option<SizeInt32>,
}

impl Stream {
    fn open(d3d: &D3d, item: GraphicsCaptureItem) -> Result<Stream, String> {
        let size = item.Size().map_err(err("item size"))?;
        let (pool, session, newest) = Self::start(d3d, &item, size)?;
        Ok(Stream {
            item,
            pool,
            session,
            newest,
            size,
            last: None,
            waiting: true,
            drawn: None,
            regrown: None,
        })
    }

    fn start(d3d: &D3d, item: &GraphicsCaptureItem, size: SizeInt32) -> Result<Running, String> {
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d.winrt, FORMAT, BUFFERS, size)
            .map_err(err("frame pool"))?;
        // Windows keeps the frames nobody took and drops every new one once
        // all buffers are full, and it only sends a frame when something
        // changed. Frames left in the pool until the next read are therefore
        // the oldest since the last read, and after a few quick changes the
        // screen's final state is never seen. So each frame is taken as it
        // arrives (on Windows' own thread: the pool is free threaded) and the
        // one before it handed back: what waits here is always the newest.
        let newest = Newest::default();
        let slot = newest.clone();
        pool.FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
            move |pool, _| {
                if let Some(pool) = pool.as_ref() {
                    while let Ok(f) = pool.TryGetNextFrame() {
                        if let Some(old) = slot.lock().unwrap_or_else(PoisonError::into_inner).replace(f) {
                            let _ = old.Close();
                        }
                    }
                }
                Ok(())
            },
        ))
        .map_err(err("frame handler"))?;
        let session = pool.CreateCaptureSession(item).map_err(err("session"))?;
        session.StartCapture().map_err(err("start"))?;
        Ok((pool, session, newest))
    }

    fn take(&self) -> Option<Direct3D11CaptureFrame> {
        self.newest.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Reads the newest frame into `last`. Waits for the first frame of a
    /// capture; later, an unchanged screen reuses the previous one. Ok means
    /// `last` holds a frame of the running capture. On an error the stream
    /// is not to be used again (`WinCapture::latest` drops it).
    fn update(&mut self, d3d: &D3d) -> Result<(), String> {
        self.drawn = None;
        let mut deadline = Instant::now()
            + if self.last.is_none() {
                FIRST_FRAME_WAIT
            } else {
                Duration::ZERO
            };
        loop {
            if let Some(f) = self.take() {
                let read = Self::read(d3d, &f);
                let drawn = f.SystemRelativeTime().map(|t| t.Duration).ok();
                let _ = f.Close(); // hands the buffer back to the pool
                // A minimized window can send a frame with no pixels: the last
                // frame with pixels stands, and no buffers are made for it.
                if let Some((img, content)) = read? {
                    self.last = Some(img);
                    self.waiting = false;
                    self.drawn = drawn;
                    let cut_off = frame::cut_off([content.Width, content.Height], [self.size.Width, self.size.Height]);
                    if cut_off && self.regrown != Some(content) {
                        // The window or monitor grew past the buffers, so this
                        // frame holds only their part of it. New buffers alone
                        // would leave it that way until the window next redraws.
                        // A capture always sends a first frame: start one at the
                        // new size and wait for it. Once per size, so this cannot
                        // loop. The old capture is closed first: on Windows 10 a
                        // capture started while another of the same item is open
                        // never sends a frame (public #3385). From here the
                        // cut-off picture no longer stands: the new capture's
                        // first frame does, or this read fails (it did not start,
                        // or sent nothing in time) and the caller drops the
                        // stream, so no old picture passes for a current one.
                        self.close();
                        self.last = None;
                        self.regrown = Some(content);
                        let (pool, session, newest) = Self::start(d3d, &self.item, content)?;
                        (self.pool, self.session, self.newest, self.size) = (pool, session, newest, content);
                        self.waiting = true;
                        deadline = Instant::now() + FIRST_FRAME_WAIT;
                    }
                }
            }
            if (self.last.is_some() && !self.waiting) || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if self.last.is_none() {
            return Err(NO_FRAME.into());
        }
        Ok(())
    }

    /// A frame's pixels and its content size, or none when it has no pixels.
    /// A window smaller than the buffers is read as its content part; a
    /// larger one is cut off at them.
    fn read(d3d: &D3d, f: &Direct3D11CaptureFrame) -> Result<Option<(Bgra, SizeInt32)>, String> {
        let content = f.ContentSize().map_err(err("content size"))?;
        if !frame::has_pixels(content.Width, content.Height) {
            // A minimized or mid-resize window sends an empty frame: skip it
            // (new buffers at that size would fail with E_INVALIDARG).
            return Ok(None);
        }
        let surface = f.Surface().map_err(err("surface"))?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast().map_err(err("surface access"))?;
        // SAFETY: the surface wraps a D3D11 texture on our device.
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(err("texture"))?;
        Ok(Some((d3d.read(&texture, content)?, content)))
    }

    /// Ends the capture (and its border) and hands back the frame still waiting.
    fn close(&self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
        if let Some(f) = self.take() {
            let _ = f.Close();
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.close();
    }
}

pub struct WinCapture {
    d3d: D3d,
    jpeg: Jpeg,
    displays: Displays,
    /// Open streams: monitors keyed by -(display id), windows by HWND.
    streams: HashMap<isize, Stream>,
    /// Private mode: the bound app instance. None: full screen only.
    target: Option<TargetBinding>,
    /// Where password fields are, looked up before and after every grab.
    secrets: Secrets,
}

impl WinCapture {
    pub fn new(target: Option<TargetBinding>) -> Result<WinCapture, String> {
        let mut session = 0u32;
        // SAFETY: a plain out-parameter call on this process's own id.
        let session = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) }
            .ok()
            .map(|_| session);
        let supported =
            GraphicsCaptureSession::IsSupported().map_err(|e| format!("{} ({:#010x})", e.message(), e.code().0));
        // Windows' privacy consent and AppPrivacy Group Policy for programmatic screen capture.
        let consent = super::consent_status("graphicsCaptureProgrammatic");
        if let Some(why) = frame::capture_unavailable(session, consent, supported, target.is_some()) {
            return Err(why);
        }
        let mut displays = Displays::default();
        displays.update(super::displays::found(), &super::displays::screen);
        if displays.connected().next().is_none() {
            return Err("capture: no monitor".into());
        }
        Ok(WinCapture {
            d3d: D3d::new()?,
            jpeg: Jpeg::new()?,
            displays,
            streams: HashMap::new(),
            target,
            secrets: Secrets::new(),
        })
    }

    fn interop() -> Result<IGraphicsCaptureItemInterop, String> {
        windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(err("interop"))
    }

    /// Re-enumerate monitors and drop streams whose layout moved (#748).
    /// The session calls this at the top of every capture cycle, so
    /// bounds, the display list and the frame crop can never disagree
    /// with live window/input coordinates. Cheap (EnumDisplayMonitors
    /// only); a failed enumeration keeps the last known layout.
    fn refresh_layout(&mut self) {
        for id in self.displays.update(super::displays::found(), &super::displays::screen) {
            self.streams.remove(&-(id as isize));
        }
    }

    /// The newest picture of a monitor and where it is, as the last
    /// `refresh_layout` saw it: the plan was made from the same layout.
    fn monitor_stream(&mut self, display: u32) -> Result<(&Bgra, [i32; 4]), String> {
        let (handle, rect) = self
            .displays
            .get(display)
            .map(|m| (m.handle, m.rect))
            .ok_or("capture: unknown display")?;
        let private = self.target.is_some();
        let key = -(display as isize);
        if !self.streams.contains_key(&key) {
            // SAFETY: a monitor handle from EnumDisplayMonitors.
            let interop = Self::interop().map_err(|e| annotate_runtime_error(e, private))?;
            let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(HMONITOR(handle as *mut _)) }
                .map_err(err("monitor item"))
                .map_err(|e| annotate_runtime_error(e, private))?;
            let stream = Stream::open(&self.d3d, item).map_err(|e| annotate_runtime_error(e, private))?;
            self.streams.insert(key, stream);
        }
        let img = self.latest(key).map_err(|e| annotate_runtime_error(e, private))?;
        Ok((img, rect))
    }

    /// The newest frame of the open stream `key`. A stream whose read failed
    /// (a restart that did not start or sent no frame, a failed readback) is
    /// closed and dropped, never kept with no running capture: the error goes
    /// to the caller, and the next frame opens a fresh capture.
    fn latest(&mut self, key: isize) -> Result<&Bgra, String> {
        let d3d = &self.d3d;
        let stream = self.streams.get_mut(&key).ok_or(NO_FRAME)?;
        if let Err(e) = stream.update(d3d) {
            self.streams.remove(&key);
            return Err(e);
        }
        self.streams
            .get(&key)
            .and_then(|s| s.last.as_ref())
            .ok_or_else(|| NO_FRAME.into())
    }

    /// How long before `began`, the start of this grab, the oldest of the
    /// frames it took from these streams was drawn.
    fn age(&self, keys: &[isize], began: Option<i64>) -> Option<Duration> {
        frame::oldest(keys.iter().filter_map(|k| self.streams.get(k)?.drawn), began)
    }

    fn encode(&self, img: Bgra, owner: Option<TargetBinding>, age: Option<Duration>) -> Result<Frame, String> {
        let img = frame::fit(img, frame::MAX_EDGE);
        Ok(Frame {
            width: img.width,
            height: img.height,
            jpeg: self.jpeg.encode(img)?,
            owner,
            age,
        })
    }
}

/// The clock of `SystemRelativeTime` now, in its ticks of 100 ns.
fn ticks_now() -> Option<i64> {
    let (mut count, mut per_second) = (0i64, 0i64);
    // SAFETY: plain out-parameter calls.
    unsafe {
        QueryPerformanceCounter(&mut count).ok()?;
        QueryPerformanceFrequency(&mut per_second).ok()?;
    }
    frame::ticks(count, per_second)
}

fn annotate_runtime_error(err: String, private: bool) -> String {
    if frame::is_access_denied_error(&err)
        && let Err(denial) = super::consent_status("graphicsCaptureProgrammatic")
    {
        return denial.capture_message().into();
    }
    frame::annotate_wgc_runtime_error(err, private)
}

fn intersect(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let x1 = a[0].max(b[0]);
    let y1 = a[1].max(b[1]);
    let x2 = (a[0] + a[2]).min(b[0] + b[2]);
    let y2 = (a[1] + a[3]).min(b[1] + b[3]);
    (x2 > x1 && y2 > y1).then_some([x1, y1, x2 - x1, y2 - y1])
}

impl Capture for WinCapture {
    fn refresh(&mut self) {
        self.refresh_layout();
    }

    fn screen_away(&self) -> Option<&'static str> {
        super::desk::away()
    }

    fn displays(&self) -> Vec<DisplayInfo> {
        // Per-monitor DPI aware: points are physical pixels on Windows.
        self.displays
            .connected()
            .map(|(id, m)| DisplayInfo {
                id,
                width_pt: (m.rect[2] - m.rect[0]) as f64,
                height_pt: (m.rect[3] - m.rect[1]) as f64,
                scale: 1.0,
                origin: [m.rect[0] as f64, m.rect[1] as f64],
            })
            .collect()
    }

    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        // Layout is refreshed by the session (refresh()) before this read
        // each capture cycle; never the startup layout (#748).
        self.displays.get(display).map(|m| displays::bounds(m.rect))
    }

    fn windows(&self) -> Vec<WindowInfo> {
        let mut windows = probe::windows();
        if let Some(target) = self.target {
            // What the plan is made from is what a frame is made from: the
            // desktop and the taskbars of File Explorer are not shared.
            let shared = winlist::shared_windows(winlist::paint_order(&windows, target), |hwnd| {
                probe::class_name(probe::hwnd(hwnd))
            });
            windows.retain(|(h, w)| w.owner != target || !w.on_screen || shared.iter().any(|(s, _)| s == h));
        }
        windows.into_iter().map(|(_, w)| w).collect()
    }

    fn notes(&mut self) -> Vec<String> {
        self.secrets.notes()
    }

    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        // `Frame::age` counts from here, not from the end of the reads below.
        let began = ticks_now();
        let Some(keep) = &plan.keep else {
            // Full screen: the monitor, cropped to the plan's region.
            let before_it = self.secrets.read(None, false)?;
            let before = self.displays.get(display).cloned();
            let (img, rect) = self.monitor_stream(display)?;
            let mut img = frame::crop(img, [rect[0] as f64, rect[1] as f64], plan.region)?;
            // The screens can change while a picture is on its way (one is
            // unplugged, turned or scaled). The plan was for the old layout:
            // this picture is not sent, and the next one is planned anew.
            self.refresh_layout();
            if before.as_ref() != self.displays.get(display) {
                return Err(DISPLAY_CHANGED.into());
            }
            let after_it = self.secrets.read(None, true)?;
            let mut secret = self.secrets.both(before_it, after_it);
            secret.extend(plan.hidden_after_grab(|| probe::password_manager_windows_for(plan.target_pid)));
            black_out(&mut img.data, img.width, img.height, 4, plan.region, &secret);
            let age = self.age(&[-(display as isize)], began);
            return self.encode(img, None, age);
        };
        // Private mode: only the bound instance's own windows, each from its
        // own capture item. Anything missing fails closed.
        let target = self.target.ok_or("capture: Private mode without a bound target")?;
        // Password fields, before the pixels and again after them: a page can
        // scroll in between, and both places are covered.
        let before_it = self.secrets.read(Some(target.pid), false)?;
        let windows = probe::windows();
        // File Explorer: its folder windows, not the desktop and taskbars it
        // also owns (public #3285), as UI Automation reads it.
        let order = winlist::shared_windows(winlist::paint_order(&windows, target), |hwnd| {
            probe::class_name(probe::hwnd(hwnd))
        });
        let mut wanted: Vec<(isize, [f64; 4], [f64; 4])> = Vec::new();
        for (hwnd, rect) in order {
            // The app the window belongs to (a Store app frame: the app, not the frame host).
            let (pid, _) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid || probe::start_time(pid) != Some(target.start_time) {
                return Err("capture: a window changed owner".into());
            }
            for k in keep {
                if let Some(part) = intersect(rect, *k) {
                    wanted.push((hwnd, rect, part));
                }
            }
        }
        if wanted.is_empty() {
            return Err("capture: no window of the target app on screen".into());
        }
        // Close streams of windows that are gone; the monitor streams stay.
        let live: Vec<isize> = wanted.iter().map(|(h, _, _)| *h).collect();
        self.streams.retain(|k, _| *k < 0 || live.contains(k));
        // A secondary window Windows refuses a capture item for (0x80070057
        // on Windows 10) draws itself or is black, and never fails the whole
        // frame (public #2538): frame::read_windows. Each window is read once per frame, in paint
        // order; the largest is the main one.
        let mut hwnds: Vec<isize> = Vec::new();
        for (h, _, _) in &wanted {
            if !hwnds.contains(h) {
                hwnds.push(*h);
            }
        }
        let main = wanted
            .iter()
            .max_by(|a, b| (a.1[2] * a.1[3]).total_cmp(&(b.1[2] * b.1[3])))
            .map(|w| w.0);
        let private = self.target.is_some();
        let read = frame::read_windows(&hwnds, main, |hwnd| {
            let img = if self.streams.contains_key(&hwnd) {
                self.latest(hwnd).cloned()
            } else {
                let interop = Self::interop().map_err(|e| annotate_runtime_error(e, private))?;
                // SAFETY: a top-level window handle of the bound target, checked above.
                let item: Result<GraphicsCaptureItem, _> = unsafe { interop.CreateForWindow(probe::hwnd(hwnd)) };
                match item {
                    Ok(item) => Stream::open(&self.d3d, item).and_then(|stream| {
                        self.streams.insert(hwnd, stream);
                        self.latest(hwnd).cloned()
                    }),
                    // Asked again on the next frame (a menu may be gone by then).
                    Err(e) => {
                        // SAFETY: a plain query; null when no window is in front.
                        let front = unsafe { GetForegroundWindow() }.0 as isize;
                        let why = annotate_runtime_error(frame::window_item_error(&hwnds, hwnd, front, &e), private);
                        // Windows refuses a menu, a list or a dialog this way:
                        // that one window draws itself.
                        if e.code() != E_INVALIDARG || Some(hwnd) == main {
                            return Ok(frame::WindowRead::Refused(why));
                        }
                        let rect = wanted.iter().find(|(h, _, _)| *h == hwnd).map(|(_, rect, _)| *rect);
                        match rect.ok_or("it is gone".into()).and_then(|r| paint::window(hwnd, r)) {
                            Ok(img) => Ok(img),
                            Err(e) => return Ok(frame::WindowRead::Refused(format!("{why}; {e}"))),
                        }
                    }
                }
            }
            .map_err(|e| annotate_runtime_error(e, private))?;
            // Checked again after the read: a Store frame can be handed to
            // another app between the check above and the capture. Its pixels
            // are dropped, never composited.
            let (pid, _) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid || probe::start_time(pid) != Some(target.start_time) {
                self.streams.remove(&hwnd);
                return Ok(frame::WindowRead::Dropped);
            }
            Ok(frame::WindowRead::Pixels(img))
        })?;
        if read.iter().all(|(_, img)| img.is_none()) {
            return Err("capture: no window of the target app on screen".into());
        }
        // A refused window is painted black in its place in the paint order,
        // so the windows under it never show where it really sits.
        let mut img = frame::composite_windows(plan.region, &wanted, &read);
        let after_it = self.secrets.read(Some(target.pid), true)?;
        let mut secret = self.secrets.both(before_it, after_it);
        secret.extend(plan.hidden_after_grab(|| probe::password_manager_windows_for(plan.target_pid)));
        black_out(&mut img.data, img.width, img.height, 4, plan.region, &secret);
        let age = self.age(&hwnds, began);
        self.encode(img, Some(target), age)
    }

    fn password_manager_windows(&self) -> Vec<[f64; 4]> {
        probe::password_manager_windows()
    }

    fn password_manager_windows_for(&self, target_pid: Option<u32>) -> Vec<[f64; 4]> {
        probe::password_manager_windows_for(target_pid)
    }
}
