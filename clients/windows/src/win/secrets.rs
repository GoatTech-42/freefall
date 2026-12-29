//! Reads where password fields are, for the frames: UI Automation's
//! `IsPassword` elements by their bounds only (no name and no value is ever
//! asked for), and classic edit boxes with `ES_PASSWORD`, which Windows
//! itself knows. What is asked when is decided in [`crate::secrets`].

use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::Accessibility::{
    IUIAutomation, IUIAutomationCacheRequest, IUIAutomationCondition, IUIAutomationElement, TreeScope_Subtree,
    UIA_BoundingRectanglePropertyId, UIA_IsPasswordPropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GA_ROOT, GetAncestor, GetForegroundWindow, GetWindowRect, IsWindowVisible,
};
use windows::core::BOOL;

use super::{ax, input, probe};
use crate::secrets::{self, Fields};
use crate::winlist;

struct Client {
    uia: IUIAutomation,
    is_password: IUIAutomationCondition,
    /// Bounds and `IsPassword`, nothing else.
    cache: IUIAutomationCacheRequest,
}

impl Client {
    /// None: no UI Automation here, so only classic edit boxes are found.
    fn new() -> Option<Client> {
        // The background settings: asking never moves the focus.
        let uia = ax::automation(true).ok()?;
        // SAFETY: plain calls on our own objects; the VARIANT is a boolean.
        unsafe {
            let is_password = uia
                .CreatePropertyCondition(UIA_IsPasswordPropertyId, &input::variant_true())
                .ok()?;
            let cache = uia.CreateCacheRequest().ok()?;
            cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
            cache.AddProperty(UIA_IsPasswordPropertyId).ok()?;
            Some(Client {
                uia,
                is_password,
                cache,
            })
        }
    }

    /// The bounds of the password fields in a window (`root`, a Store app's
    /// CoreWindow, else the window itself).
    fn fields(&self, root: isize) -> windows::core::Result<Vec<[f64; 4]>> {
        // SAFETY: read-only questions about a live window; a stale one fails.
        unsafe {
            let root = self.uia.ElementFromHandle(probe::hwnd(root))?;
            let found = match root.FindAllBuildCache(TreeScope_Subtree, &self.is_password, &self.cache) {
                Ok(found) => found,
                // Nothing found can be an empty answer, which windows-rs
                // hands over as an error that says success.
                Err(e) if e.code().is_ok() => return Ok(Vec::new()),
                Err(e) => return Err(e),
            };
            Ok((0..found.Length()?)
                .filter_map(|i| found.GetElement(i).ok())
                .map(|e| cached_bounds(&e))
                .collect())
        }
    }

    /// The bounds of the element with the keyboard, when it is a password field.
    fn focused(&self) -> windows::core::Result<Option<[f64; 4]>> {
        // SAFETY: as above.
        unsafe {
            let e = match self.uia.GetFocusedElementBuildCache(&self.cache) {
                Ok(e) => e,
                Err(e) if e.code().is_ok() => return Ok(None),
                Err(e) => return Err(e),
            };
            Ok(e.CachedIsPassword()?.as_bool().then(|| cached_bounds(&e)))
        }
    }
}

fn cached_bounds(e: &IUIAutomationElement) -> [f64; 4] {
    // SAFETY: a cached read on an element from this thread's client.
    points(unsafe { e.CachedBoundingRectangle() }.unwrap_or_default())
}

fn points(r: RECT) -> [f64; 4] {
    [r.left, r.top, r.right - r.left, r.bottom - r.top].map(f64::from)
}

unsafe extern "system" fn collect(h: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the &mut Vec<HWND> passed to EnumChildWindows below.
    unsafe { &mut *(lparam.0 as *mut Vec<HWND>) }.push(h);
    BOOL(1)
}

/// Classic password boxes in a window, by their style: Windows answers this
/// for an app that is busy too.
fn password_boxes(top: isize) -> Vec<[f64; 4]> {
    let mut inside: Vec<HWND> = Vec::new();
    // SAFETY: the callback only pushes into `inside`, which outlives the
    // call; the rest are plain queries, and a stale handle fails harmlessly.
    unsafe {
        let _ = EnumChildWindows(
            Some(probe::hwnd(top)),
            Some(collect),
            LPARAM(&mut inside as *mut Vec<HWND> as isize),
        );
        inside
            .into_iter()
            .filter(|h| input::is_password_style(*h) && IsWindowVisible(*h).as_bool())
            .filter_map(|h| {
                let mut r = RECT::default();
                GetWindowRect(h, &mut r).ok().map(|()| points(r))
            })
            .collect()
    }
}

pub struct Secrets {
    client: Option<Client>,
    fields: Fields,
    clock: Instant,
}

impl Secrets {
    pub fn new() -> Secrets {
        Secrets {
            client: Client::new(),
            fields: Fields::default(),
            clock: Instant::now(),
        }
    }

    /// The parts of password fields that show now, in global points. With
    /// `target_pid` (Private mode) only that app's windows are asked. Takes
    /// as long as UI Automation's time limit at most once per window that
    /// does not answer; such a window is then left alone for a while.
    pub fn read(&mut self, target_pid: Option<u32>) -> Vec<[f64; 4]> {
        let raws = probe::raw_windows();
        let shown = secrets::windows(&raws, target_pid);
        self.fields.keep(&shown.iter().map(|w| w.hwnd).collect::<Vec<_>>());
        // SAFETY: plain queries; null when nothing is in front.
        let front = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) }.0 as isize;
        let began = self.clock.elapsed().as_secs_f64();
        if let Some(client) = &self.client {
            for w in &shown {
                let now = self.clock.elapsed().as_secs_f64();
                let first = w.hwnd == front || target_pid.is_some();
                if !self.fields.due(w.hwnd, first, now, now - began) {
                    continue;
                }
                let (_, root) = winlist::owner(w);
                let answer = client.fields(root).and_then(|mut rects| {
                    if w.hwnd == front
                        && let Some(bounds) = client.focused()?
                    {
                        rects.push(secrets::focused_field(bounds, w.rect()));
                    }
                    Ok(rects)
                });
                let done = self.clock.elapsed().as_secs_f64();
                match answer {
                    Ok(rects) => self.fields.answered(w.hwnd, first, w.rect(), &rects, done, done - now),
                    Err(e) if ax::timed_out(&e) => self.fields.silent(w.hwnd, done),
                    // Closed meanwhile, or it runs as administrator and may
                    // not be asked: its last answer stands.
                    Err(_) => {}
                }
            }
        }
        secrets::covered(&raws, target_pid, &|w| {
            let mut rects = self.fields.of(w.hwnd, w.rect());
            rects.extend(password_boxes(w.hwnd));
            rects
        })
    }
}

impl Default for Secrets {
    fn default() -> Self {
        Self::new()
    }
}
